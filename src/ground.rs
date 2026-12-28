//! Ground wire contract (transport-independent).
//!
//! Only an admitted request exposes a data API payload. After the data API
//! applies its own scope and owner filters, Core checks every returned chunk
//! again before any data can reach the caller.

use crate::{Destination, GroundDecision, GroundRefusal, Scope, classify_and_admit_ground};
use serde_json::{Value, json};

#[derive(Debug, PartialEq)]
pub struct WireError {
    pub status: u16,
    pub detail: Value,
}

impl WireError {
    fn invalid(field: &str) -> Self {
        Self {
            status: 422,
            detail: json!({"error":"invalid_ground_query", "field":field}),
        }
    }

    fn unavailable() -> Self {
        Self {
            status: 503,
            detail: json!({"error":"data_api_unavailable"}),
        }
    }
}

fn scope(value: &Value) -> Option<Scope> {
    match value.as_str()? {
        "personal" => Some(Scope::Personal),
        "community" => Some(Scope::Community),
        "platform" => Some(Scope::Platform),
        _ => None,
    }
}

fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Personal => "personal",
        Scope::Community => "community",
        Scope::Platform => "platform",
    }
}

#[derive(Debug)]
pub struct GroundRequest {
    request: Value,
    decision: GroundDecision,
}

impl GroundRequest {
    /// Validate the existing Core Ground wire shape and apply its own policy.
    /// JSON types are strict; no coercion of strings into flags or numbers.
    pub fn admit(body: Value) -> Result<Self, WireError> {
        let object = body.as_object().ok_or_else(|| WireError::invalid("body"))?;
        let query = object
            .get("query")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.chars().count() <= 2000)
            .ok_or_else(|| WireError::invalid("query"))?;
        let owner = object
            .get("owner_entity_id")
            .and_then(Value::as_str)
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.bytes().all(|c| {
                        c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b':' | b'-')
                    })
            })
            .ok_or_else(|| WireError::invalid("owner_entity_id"))?;
        let requested = match object.get("scope") {
            None => Scope::Platform,
            Some(v) => scope(v).ok_or_else(|| WireError::invalid("scope"))?,
        };
        let destination = match object.get("destination") {
            None => Destination::Cloud,
            Some(v) => match v.as_str() {
                Some("mind") => Destination::Mind,
                Some("cloud") => Destination::Cloud,
                _ => return Err(WireError::invalid("destination")),
            },
        };
        let embedding = match object.get("embedding") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let valid = v.as_array().is_some_and(|items| {
                    items.len() == 1024
                        && items.iter().all(|x| x.as_f64().is_some_and(f64::is_finite))
                });
                if !valid {
                    return Err(WireError::invalid("embedding"));
                }
                Some(v)
            }
        };
        let language = match object.get("language") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_str()
                    .filter(|s| s.chars().count() <= 20)
                    .ok_or_else(|| WireError::invalid("language"))?,
            ),
        };
        let top_k = match object.get("top_k") {
            None => 6,
            Some(v) => v
                .as_u64()
                .filter(|n| (1..=20).contains(n))
                .ok_or_else(|| WireError::invalid("top_k"))?,
        };
        let granted = match object.get("granted_scopes") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_array()
                    .and_then(|arr| arr.iter().map(scope).collect::<Option<Vec<_>>>())
                    .ok_or_else(|| WireError::invalid("granted_scopes"))?,
            ),
        };
        let gateway_needs_own = match object.get("needs_own_information") {
            None => false,
            Some(v) => v
                .as_bool()
                .ok_or_else(|| WireError::invalid("needs_own_information"))?,
        };

        let decision = classify_and_admit_ground(query, requested, destination,
            granted.as_deref(), embedding.is_some(), gateway_needs_own)
            .map_err(|refusal| {
                let mut detail = json!({"error":refusal.code()});
                match refusal {
                    GroundRefusal::RequiresLocalInference => {
                        detail["scope"] = json!(scope_name(requested));
                        detail["message"] = json!("Personal-layer data cannot be sent to an external provider. Route this request to Shamwari Mind on-device, or ask the user to rephrase without reference to their own pod data.");
                    }
                    GroundRefusal::ScopeNotGranted => {
                        detail["scope"] = json!(scope_name(requested));
                        detail["granted_scopes"] = json!(granted.as_deref().unwrap_or_default().iter().copied().map(scope_name).collect::<Vec<_>>());
                    }
                    GroundRefusal::EdgeEmbeddingForbidden => {
                        detail["message"] = json!(if destination == Destination::Mind {
                            "A mind-destination query must not be embedded by the caller. Embedding is inference; the device supplies its own vector."
                        } else {
                            "A question that needs the person's own information must not be embedded by the caller. Embedding is inference."
                        });
                    }
                }
                WireError { status: refusal.status(), detail }
            })?;

        // Never relay caller-supplied unknown fields, grants, or classifier flags.
        let mut request = json!({
            "query":query,
            "owner_entity_id":owner,
            "scope":scope_name(decision.scope),
            "destination":match destination { Destination::Cloud => "cloud", Destination::Mind => "mind" },
            "language":language,
            "top_k":top_k,
        });
        if let Some(embedding) = embedding {
            request["embedding"] = embedding.clone();
        }
        Ok(Self { request, decision })
    }

    /// Only an admitted request can expose an upstream data API payload.
    pub fn data_request(&self) -> &Value {
        &self.request
    }

    /// The third scope check: fail closed for malformed, missing, or
    /// mismatched scope at the envelope or on any chunk.
    pub fn finish(&self, out: Value) -> Result<Value, WireError> {
        let expected = scope_name(self.decision.scope);
        let chunks = out
            .get("chunks")
            .and_then(Value::as_array)
            .filter(|chunks| {
                chunks
                    .iter()
                    .all(|chunk| chunk.get("scope").and_then(Value::as_str) == Some(expected))
            })
            .ok_or_else(WireError::unavailable)?;
        if out.get("scope").and_then(Value::as_str) != Some(expected) {
            return Err(WireError::unavailable());
        }
        Ok(json!({
            "scope":expected,
            "hit":!chunks.is_empty(),
            "chunks":chunks,
            "needs_own_information":self.decision.needs_own_information,
        }))
    }
}
