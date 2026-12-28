//! Independent Core policy port. No database credentials, HTTP transport, or
//! shared gateway implementation: Core will apply these checks before passing
//! a request to the internal data API. The Python service remains live until
//! full route and classifier parity is verified.

pub mod execution;
pub mod ground;
pub mod personal;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Personal,
    Community,
    Platform,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Cloud,
    Mind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroundRefusal {
    RequiresLocalInference,
    ScopeNotGranted,
    EdgeEmbeddingForbidden,
}

impl GroundRefusal {
    pub const fn status(self) -> u16 {
        match self {
            Self::ScopeNotGranted => 403,
            Self::RequiresLocalInference | Self::EdgeEmbeddingForbidden => 409,
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::RequiresLocalInference => "scope_requires_local_inference",
            Self::ScopeNotGranted => "scope_not_granted",
            Self::EdgeEmbeddingForbidden => "edge_embedding_forbidden",
        }
    }
}

/// Ground admission, in the same order as Core's existing Python handler.
/// The classifier result must be produced independently in Core; a gateway
/// claim can only further restrict the request. The transport must validate
/// its scope, destination, grants and embedding shape before calling this.
pub fn admit_ground(
    requested: Scope,
    destination: Destination,
    granted: Option<&[Scope]>,
    has_embedding: bool,
    gateway_needs_own: bool,
    core_needs_own: bool,
) -> Result<Scope, GroundRefusal> {
    if destination == Destination::Cloud && requested == Scope::Personal {
        return Err(GroundRefusal::RequiresLocalInference);
    }
    if granted.is_some_and(|grants| !grants.contains(&requested)) {
        return Err(GroundRefusal::ScopeNotGranted);
    }
    if has_embedding && (destination == Destination::Mind || gateway_needs_own || core_needs_own) {
        return Err(GroundRefusal::EdgeEmbeddingForbidden);
    }
    Ok(requested)
}

/// Ground's authoritative decision; a gateway may only add a restriction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroundDecision {
    pub scope: Scope,
    pub needs_own_information: bool,
}

/// Apply Core's independent classifier before admitting any embedding.
pub fn classify_and_admit_ground(
    query: &str,
    requested: Scope,
    destination: Destination,
    granted: Option<&[Scope]>,
    has_embedding: bool,
    gateway_needs_own: bool,
) -> Result<GroundDecision, GroundRefusal> {
    let core_needs_own = personal::needs_own_information(query);
    let scope = admit_ground(
        requested,
        destination,
        granted,
        has_embedding,
        gateway_needs_own,
        core_needs_own,
    )?;
    Ok(GroundDecision {
        scope,
        needs_own_information: core_needs_own || gateway_needs_own,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseClass {
    OpenWeight,
    Restricted,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SinkRefusal {
    DatabaseNotWritable,
    CollectionNotWritable,
    MissingLicense,
    MissingScope,
    MissingEligibility,
    PersonalTraining,
    RestrictedTraining,
    MissingConsent,
}

/// Scope-limited sink destinations; the transport must validate the entire
/// batch before forwarding any document. No generic database write proxy.
pub fn check_collection(database: &str, collection: &str) -> Result<(), SinkRefusal> {
    let allowed: &[&str] = match database {
        "shamwari" => &["conversations", "messages", "groundMisses"],
        "platform" => &["usageEvents", "auditLog", "serviceHealth"],
        _ => return Err(SinkRefusal::DatabaseNotWritable),
    };
    if allowed.contains(&collection) {
        Ok(())
    } else {
        Err(SinkRefusal::CollectionNotWritable)
    }
}

/// For conversation and message records only. Missing or mistyped metadata
/// must be passed as None, never default to permissive provenance.
pub fn check_provenance(
    license: Option<LicenseClass>,
    scope: Option<Scope>,
    eligible: Option<bool>,
    consent: Option<bool>,
) -> Result<(), SinkRefusal> {
    let license = license.ok_or(SinkRefusal::MissingLicense)?;
    let scope = scope.ok_or(SinkRefusal::MissingScope)?;
    let eligible = eligible.ok_or(SinkRefusal::MissingEligibility)?;
    if eligible && scope == Scope::Personal {
        return Err(SinkRefusal::PersonalTraining);
    }
    if eligible && license == LicenseClass::Restricted {
        return Err(SinkRefusal::RestrictedTraining);
    }
    if eligible && consent != Some(true) {
        return Err(SinkRefusal::MissingConsent);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_ground_combination_refuses_before_an_external_call() {
        for scope in [Scope::Personal, Scope::Community, Scope::Platform] {
            for destination in [Destination::Cloud, Destination::Mind] {
                for embedding in [false, true] {
                    for gateway in [false, true] {
                        for core in [false, true] {
                            let result =
                                admit_ground(scope, destination, None, embedding, gateway, core);
                            let expected =
                                if scope == Scope::Personal && destination == Destination::Cloud {
                                    Err(GroundRefusal::RequiresLocalInference)
                                } else if embedding
                                    && (destination == Destination::Mind || gateway || core)
                                {
                                    Err(GroundRefusal::EdgeEmbeddingForbidden)
                                } else {
                                    Ok(scope)
                                };
                            assert_eq!(result, expected);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn scope_grants_only_narrow_and_do_not_override_cloud_refusal() {
        let granted = [Scope::Community];
        assert_eq!(
            admit_ground(
                Scope::Platform,
                Destination::Cloud,
                Some(&granted),
                false,
                false,
                false
            ),
            Err(GroundRefusal::ScopeNotGranted)
        );
        assert_eq!(
            admit_ground(
                Scope::Personal,
                Destination::Cloud,
                Some(&[Scope::Personal]),
                false,
                false,
                false
            ),
            Err(GroundRefusal::RequiresLocalInference)
        );
        assert_eq!(
            admit_ground(
                Scope::Personal,
                Destination::Mind,
                Some(&[]),
                false,
                false,
                false
            ),
            Err(GroundRefusal::ScopeNotGranted)
        );
        assert_eq!(
            admit_ground(
                Scope::Personal,
                Destination::Mind,
                Some(&[Scope::Personal]),
                false,
                false,
                false
            ),
            Ok(Scope::Personal)
        );
        assert_eq!(GroundRefusal::ScopeNotGranted.status(), 403);
        assert_eq!(
            GroundRefusal::EdgeEmbeddingForbidden.code(),
            "edge_embedding_forbidden"
        );
    }

    #[test]
    fn sink_is_an_allowlist_not_a_write_proxy() {
        assert_eq!(check_collection("shamwari", "conversations"), Ok(()));
        assert_eq!(check_collection("platform", "serviceHealth"), Ok(()));
        assert_eq!(
            check_collection("platform", "messages"),
            Err(SinkRefusal::CollectionNotWritable)
        );
        assert_eq!(
            check_collection("other", "messages"),
            Err(SinkRefusal::DatabaseNotWritable)
        );
    }

    #[test]
    fn only_explicitly_consented_open_weight_nonpersonal_output_trains() {
        for scope in [Scope::Personal, Scope::Community, Scope::Platform] {
            for license in [LicenseClass::OpenWeight, LicenseClass::Restricted] {
                for eligible in [false, true] {
                    for consent in [None, Some(false), Some(true)] {
                        let result =
                            check_provenance(Some(license), Some(scope), Some(eligible), consent);
                        assert_eq!(
                            result.is_ok(),
                            !eligible
                                || (scope != Scope::Personal
                                    && license == LicenseClass::OpenWeight
                                    && consent == Some(true))
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn missing_provenance_fails_closed_even_for_nontraining_rows() {
        assert_eq!(
            check_provenance(None, Some(Scope::Community), Some(false), None),
            Err(SinkRefusal::MissingLicense)
        );
        assert_eq!(
            check_provenance(Some(LicenseClass::OpenWeight), None, Some(false), None),
            Err(SinkRefusal::MissingScope)
        );
        assert_eq!(
            check_provenance(
                Some(LicenseClass::OpenWeight),
                Some(Scope::Platform),
                None,
                None
            ),
            Err(SinkRefusal::MissingEligibility)
        );
    }
}
