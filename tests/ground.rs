use serde_json::{Value, json};
use shamwari_core::ground::GroundRequest;

fn body(extra: Value) -> Value {
    let mut result = json!({"query":"What is maize?", "owner_entity_id":"owner-1"});
    result
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    result
}

#[test]
fn validated_ground_request_whitelists_only_the_data_api_contract() {
    let request = GroundRequest::admit(body(json!({
        "granted_scopes":["platform"], "needs_own_information":false, "extra":"not forwarded"
    })))
    .unwrap();
    assert_eq!(
        request.data_request(),
        &json!({
            "query":"What is maize?", "owner_entity_id":"owner-1", "scope":"platform",
            "destination":"cloud", "language":null, "top_k":6
        })
    );
}

#[test]
fn invalid_shapes_cannot_reach_the_data_api() {
    for extra in [
        json!({"query":""}),
        json!({"query":"é".repeat(2001)}),
        json!({"owner_entity_id":"foo/bar"}),
        json!({"scope":"everyone"}),
        json!({"destination":"server"}),
        json!({"embedding":vec![0.0; 10]}),
        json!({"embedding":vec!["bad"; 1024]}),
        json!({"granted_scopes":["everyone"]}),
        json!({"needs_own_information":"false"}),
        json!({"language":"language-name-way-too-long"}),
        json!({"top_k":21}),
    ] {
        let error = GroundRequest::admit(body(extra)).unwrap_err();
        assert_eq!(error.status, 422);
    }
}

#[test]
fn scope_and_embedding_refusals_precede_data_access() {
    for (extra, status, error) in [
        (
            json!({"scope":"personal"}),
            409,
            "scope_requires_local_inference",
        ),
        (
            json!({"granted_scopes":["community"]}),
            403,
            "scope_not_granted",
        ),
        (
            json!({"destination":"mind", "embedding":vec![0.0; 1024]}),
            409,
            "edge_embedding_forbidden",
        ),
        (
            json!({"query":"my salary", "embedding":vec![0.0; 1024], "needs_own_information":false}),
            409,
            "edge_embedding_forbidden",
        ),
    ] {
        let refusal = GroundRequest::admit(body(extra)).unwrap_err();
        assert_eq!(refusal.status, status);
        assert_eq!(refusal.detail["error"], error);
    }
}

#[test]
fn core_checks_every_chunk_and_outer_scope_before_returning_any_data() {
    let request = GroundRequest::admit(body(json!({}))).unwrap();
    for out in [
        json!({"scope":"community", "chunks":[]}),
        json!({"scope":"platform", "chunks":[{"scope":"platform"},{"scope":"personal"}]}),
        json!({"scope":"platform", "chunks":["personal"]}),
        json!({"scope":"platform", "chunks":[{"data":"no scope"}]}),
        json!({"scope":"platform", "chunks":null}),
        json!({"scope":"platform"}),
        json!([]),
    ] {
        let refusal = request.finish(out).unwrap_err();
        assert_eq!(refusal.status, 503);
        assert_eq!(refusal.detail["error"], "data_api_unavailable");
    }
}

#[test]
fn response_uses_authoritative_need_and_hit_not_upstream_claims() {
    let request = GroundRequest::admit(body(
        json!({"query":"my tax","needs_own_information":false}),
    ))
    .unwrap();
    let chunk = json!({"scope":"platform","content":"Public tax guide"});
    let out = request
        .finish(
            json!({"scope":"platform","chunks":[chunk],"hit":false,"needs_own_information":false}),
        )
        .unwrap();
    assert_eq!(
        out,
        json!({"scope":"platform","chunks":[chunk],"hit":true,"needs_own_information":true})
    );
    let empty = request
        .finish(json!({"scope":"platform","chunks":[],"hit":true}))
        .unwrap();
    assert_eq!(
        empty,
        json!({"scope":"platform","chunks":[],"hit":false,"needs_own_information":true})
    );
}
