use serde_json::Value;
use shamwari_core::{Destination, GroundRefusal, Scope, classify_and_admit_ground, personal};

#[test]
fn matches_the_existing_python_and_gateway_contract_fixture() {
    // Verbatim umbrella core/scope_cases.json; keep in sync with that contract.
    let fixture: Value = serde_json::from_str(include_str!("fixtures/scope_cases.json")).unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let query = case["text"].as_str().unwrap();
        let expected = case["needs_own_information"].as_bool().unwrap();
        assert_eq!(personal::needs_own_information(query), expected, "{query}");
    }
}

#[test]
fn core_refuses_embeddings_even_when_gateway_denies_the_need() {
    let query = "m\u{200b}y salary";
    let result = classify_and_admit_ground(
        query,
        Scope::Community,
        Destination::Cloud,
        None,
        true,
        false,
    );
    assert_eq!(result, Err(GroundRefusal::EdgeEmbeddingForbidden));
    let result = classify_and_admit_ground(
        query,
        Scope::Community,
        Destination::Cloud,
        None,
        false,
        false,
    )
    .unwrap();
    assert!(result.needs_own_information);
}

#[test]
fn gateway_may_restrict_but_not_override_core() {
    let query = "What is the VAT rate?";
    let result = classify_and_admit_ground(
        query,
        Scope::Community,
        Destination::Cloud,
        None,
        true,
        true,
    );
    assert_eq!(result, Err(GroundRefusal::EdgeEmbeddingForbidden));
    let result = classify_and_admit_ground(
        query,
        Scope::Community,
        Destination::Cloud,
        None,
        false,
        true,
    )
    .unwrap();
    assert!(result.needs_own_information);

    assert_eq!(
        classify_and_admit_ground(
            query,
            Scope::Personal,
            Destination::Cloud,
            None,
            false,
            false
        ),
        Err(GroundRefusal::RequiresLocalInference)
    );
    assert_eq!(
        classify_and_admit_ground(
            query,
            Scope::Community,
            Destination::Mind,
            None,
            true,
            false
        ),
        Err(GroundRefusal::EdgeEmbeddingForbidden)
    );
}

#[test]
fn handles_python_unicode_word_boundaries_and_normalization() {
    for query in [
        "I\u{1c}earn $400",
        "I’m a landlord",
        "mｙ salary",
        "ndakabhadharaé",
        "i have ٣ properties",
    ] {
        assert!(personal::needs_own_information(query), "{query}");
    }
    for query in [
        "myth",
        "my_thing",
        "élmy",
        "xmy²",
        "can I vote?",
        "not minefield",
    ] {
        assert!(!personal::needs_own_information(query), "{query}");
    }
}
