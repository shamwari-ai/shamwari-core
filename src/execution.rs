//! Server-side task transition policy, aligned with Shamwari #451/#452.
//! The transport must authenticate actors, resolve persisted output references,
//! and atomically persist the replacement state and event before acknowledging.
//! This module does not itself queue, run, authenticate or persist a job.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Queued,
    Running,
    NeedsInput,
    ReadyForReview,
    Completed,
    Failed,
    Stopped,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Execution {
    revision: u64,
    attempt: u64,
    status: Status,
    stop_requested: bool,
    output_ref: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event<'a> {
    Started,
    NeedsInput,
    ReadyForReview { output_ref: &'a str },
    Completed { output_ref: &'a str },
    Failed,
    StopRequested,
    StopConfirmed,
    Retry,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    StaleRevision,
    StaleAttempt,
    InvalidTransition,
    MissingOutput,
    CounterExhausted,
}

impl Execution {
    /// An acceptance candidate. It only becomes an acknowledgement after the
    /// authoritative store commits it together with the queue/outbox entry.
    pub const fn accepted() -> Self {
        Self {
            revision: 1,
            attempt: 1,
            status: Status::Queued,
            stop_requested: false,
            output_ref: None,
        }
    }

    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub const fn attempt(&self) -> u64 {
        self.attempt
    }

    pub const fn status(&self) -> Status {
        self.status
    }

    pub const fn stop_requested(&self) -> bool {
        self.stop_requested
    }

    pub fn output_ref(&self) -> Option<&str> {
        self.output_ref.as_deref()
    }

    /// Compute the next state without mutating the current record. A storage
    /// adapter MUST compare-and-swap the revision and append the accepted
    /// event in one transaction. Attempt fencing rejects old worker results.
    pub fn apply(
        &self,
        expected_revision: u64,
        attempt: u64,
        event: Event<'_>,
    ) -> Result<Self, Refusal> {
        use Event::*;
        use Status as S;

        if attempt != self.attempt {
            return Err(Refusal::StaleAttempt);
        }
        if expected_revision != self.revision {
            return Err(Refusal::StaleRevision);
        }
        let mut next = self.clone();
        if self.stop_requested {
            match event {
                StopConfirmed => {
                    next.status = S::Stopped;
                    next.stop_requested = false;
                }
                // Duplicate requests return the existing pending state.
                StopRequested => return Ok(next),
                _ => return Err(Refusal::InvalidTransition),
            }
        } else {
            match (self.status, event) {
                (S::Queued, Started) => next.status = S::Running,
                (S::Running, NeedsInput) => next.status = S::NeedsInput,
                (S::Running, ReadyForReview { output_ref }) => {
                    next.set_output(output_ref)?;
                    next.status = S::ReadyForReview;
                }
                (S::Running | S::ReadyForReview, Completed { output_ref }) => {
                    next.set_output(output_ref)?;
                    next.status = S::Completed;
                }
                (S::Queued | S::Running, Failed) => next.status = S::Failed,
                (S::Queued | S::Running | S::NeedsInput | S::ReadyForReview, StopRequested) => {
                    next.stop_requested = true
                }
                (S::NeedsInput | S::ReadyForReview | S::Failed | S::Stopped, Retry) => {
                    next.attempt = self
                        .attempt
                        .checked_add(1)
                        .ok_or(Refusal::CounterExhausted)?;
                    next.status = S::Queued;
                    next.output_ref = None;
                }
                _ => return Err(Refusal::InvalidTransition),
            }
        }
        next.revision = self
            .revision
            .checked_add(1)
            .ok_or(Refusal::CounterExhausted)?;
        Ok(next)
    }

    fn set_output(&mut self, reference: &str) -> Result<(), Refusal> {
        if reference.trim().is_empty() {
            return Err(Refusal::MissingOutput);
        }
        self.output_ref = Some(reference.to_owned());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(job: &Execution, event: Event<'_>) -> Result<Execution, Refusal> {
        job.apply(job.revision(), job.attempt(), event)
    }

    #[test]
    fn ack_does_not_report_running_and_completion_requires_output() {
        let queued = Execution::accepted();
        assert_eq!(queued.status(), Status::Queued);
        assert_eq!(
            apply(
                &queued,
                Event::Completed {
                    output_ref: "message-1"
                }
            ),
            Err(Refusal::InvalidTransition)
        );
        let running = apply(&queued, Event::Started).unwrap();
        assert_eq!(running.revision(), 2);
        assert_eq!(
            apply(&running, Event::Completed { output_ref: " " }),
            Err(Refusal::MissingOutput)
        );
        let finished = apply(
            &running,
            Event::Completed {
                output_ref: "message-1",
            },
        )
        .unwrap();
        assert_eq!(finished.status(), Status::Completed);
        assert_eq!(finished.output_ref(), Some("message-1"));
        assert_eq!(
            apply(&finished, Event::Retry),
            Err(Refusal::InvalidTransition)
        );
    }

    #[test]
    fn cancellation_is_pending_until_confirmed_and_fences_late_completion() {
        let running = apply(&Execution::accepted(), Event::Started).unwrap();
        assert_eq!(
            apply(&running, Event::StopConfirmed),
            Err(Refusal::InvalidTransition)
        );
        let stopping = apply(&running, Event::StopRequested).unwrap();
        assert_eq!(stopping.status(), Status::Running);
        assert!(stopping.stop_requested());
        assert_eq!(apply(&stopping, Event::StopRequested), Ok(stopping.clone()));
        assert_eq!(
            apply(&stopping, Event::Completed { output_ref: "old" }),
            Err(Refusal::InvalidTransition)
        );
        let stopped = apply(&stopping, Event::StopConfirmed).unwrap();
        assert_eq!(stopped.status(), Status::Stopped);
        assert!(!stopped.stop_requested());
    }

    #[test]
    fn review_and_retry_are_distinct_and_old_worker_events_are_refused() {
        let running = apply(&Execution::accepted(), Event::Started).unwrap();
        let review = apply(
            &running,
            Event::ReadyForReview {
                output_ref: "checkpoint",
            },
        )
        .unwrap();
        assert_eq!(review.status(), Status::ReadyForReview);
        assert_eq!(review.output_ref(), Some("checkpoint"));
        let retried = apply(&review, Event::Retry).unwrap();
        assert_eq!(retried.status(), Status::Queued);
        assert_eq!(retried.attempt(), 2);
        assert_eq!(retried.output_ref(), None);
        assert_eq!(
            retried.apply(retried.revision(), 1, Event::Started),
            Err(Refusal::StaleAttempt)
        );
        assert_eq!(
            retried.apply(review.revision(), 2, Event::Started),
            Err(Refusal::StaleRevision)
        );
    }
}
