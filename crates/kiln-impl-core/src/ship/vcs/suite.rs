//! Native Git wire separation and observation tests.

#[test]
fn native_wire_is_distinct_and_observations_do_not_claim_acceptance() {
    assert_ne!(
        super::NATIVE_GIT_SCHEMA,
        crate::ship::release::PUBLICATION_SCHEMA
    );
    assert_ne!(
        super::NATIVE_GIT_RECEIPT_SCHEMA,
        crate::ship::release::INTEGRATION_SCHEMA
    );
    let observation = super::NativeGitObservation::Unknown {
        operation: crate::types::ContentId::from_blake3_hex("a".repeat(64))
            .unwrap_or_else(|_| unreachable!()),
        reason: "connection lost".into(),
    };
    let bytes = serde_json::to_vec(&observation).unwrap_or_else(|_| unreachable!());
    assert!(alloc::string::String::from_utf8_lossy(&bytes).contains("unknown"));
}
