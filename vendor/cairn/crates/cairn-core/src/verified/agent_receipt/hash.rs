// r[impl cairn.supersede.agent_run_receipts.schema]
// r[impl cairn.supersede.agent_run_receipts.schema.bounded_content]
pub fn agent_run_receipt_hash(receipt: &serde_json::Value) -> String {
    let canonical = receipt_without_self_referential_hashes(receipt);
    crate::verified::evidence::canonical_json_hash(&canonical)
}

// r[impl cairn.determinism.preserves_receipt_consumer.agent_run_internal_hash]
pub fn agent_run_preserves_receipt_hash(receipt: &serde_json::Value) -> Result<String, String> {
    let canonical = receipt_without_self_referential_hashes(receipt);
    crate::verified::evidence::canonical_preserves_hash(&canonical)
}

fn receipt_without_self_referential_hashes(receipt: &serde_json::Value) -> serde_json::Value {
    let mut canonical = receipt.clone();
    if let Some(object) = canonical.as_object_mut() {
        object.remove("receipt_hash");
        object.remove("preserves_receipt_hash");
        object.remove("preserves_content_hash");
    }
    canonical
}

pub(super) fn receipt_hash_issues(
    receipt: &serde_json::Value,
    object: &serde_json::Map<String, serde_json::Value>,
) -> Vec<super::types::AgentRunGateIssue> {
    let Some(raw_hash) = object.get("receipt_hash") else {
        return Vec::new();
    };
    let Some(stated_hash) = raw_hash.as_str() else {
        return vec![super::common::issue(
            "receipt.invalid_hash_type",
            "receipt_hash must be a BLAKE3 hex string when present",
        )];
    };
    let expected_hash = agent_run_receipt_hash(receipt);
    let stated = crate::verified::nominal_identity::Blake3Digest::<
        crate::verified::nominal_identity::ReceiptDigestRole,
    >::parse_compatible(
        stated_hash,
        crate::verified::nominal_identity::RAW_BLAKE3_PROFILE,
        "agent_receipt.receipt_hash",
    );
    let expected = crate::verified::nominal_identity::Blake3Digest::<
        crate::verified::nominal_identity::ReceiptDigestRole,
    >::parse(
        &expected_hash,
        crate::verified::nominal_identity::RAW_BLAKE3_PROFILE,
        "agent_receipt.expected_receipt_hash",
    );
    let matches = matches!(
        (stated, expected),
        (Ok(stated), Ok(expected)) if stated.as_hex() == expected.as_hex()
    );
    if matches {
        Vec::new()
    } else {
        vec![super::common::issue(
            "receipt.hash_mismatch",
            "receipt_hash must equal the BLAKE3 hash of canonical receipt content with receipt_hash excluded",
        )]
    }
}
