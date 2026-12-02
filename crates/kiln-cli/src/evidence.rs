//! In-memory demo run and deterministic BLAKE3 receipt generation.

pub(crate) fn demo() -> Result<String, String> {
    let command = kiln_core::domain::CommandEnvelope {
        contract_version: kiln_core::types::CONTRACT_VERSION_V1,
        command_id: kiln_core::types::CommandId::new("demo-start")
            .map_err(|error| error.message)?,
        expected_revision: 0,
        command: kiln_core::domain::Command::StartRun {
            run_id: kiln_core::types::RunId::new("demo-run").map_err(|error| error.message)?,
            attempt_id: kiln_core::types::AttemptId::new("demo-attempt")
                .map_err(|error| error.message)?,
            provider_profile: kiln_core::types::ProviderProfileId::new("standalone-build-v1")
                .map_err(|error| error.message)?,
            effect_id: kiln_core::types::EffectId::new("demo-effect")
                .map_err(|error| error.message)?,
        },
    };
    let mut journal = kiln_standalone::MemoryJournal::recover(kiln_standalone::JournalSnapshot {
        state: kiln_core::domain::State {
            revision: 0,
            runs: std::collections::BTreeMap::new(),
            attempts: std::collections::BTreeMap::new(),
            holds: std::collections::BTreeSet::new(),
            seen_commands: std::collections::BTreeSet::new(),
        },
        events: Vec::new(),
        outbox: Vec::new(),
    });
    journal
        .transact(&command, kiln_standalone::CommitMode::Commit)
        .map_err(|error| error.message)?;
    serde_json::to_string(&journal.snapshot().state).map_err(|error| error.to_string())
}

pub(crate) fn build(mut value: serde_json::Value) -> Result<(serde_json::Value, String), String> {
    let object = value
        .as_object_mut()
        .ok_or_else(|| "evidence input must be a JSON object".to_string())?;
    object.remove("receipt_hash");
    let canonical = serde_json::to_vec(&value)
        .map_err(|error| format!("evidence canonical encoding failed: {error}"))?;
    let receipt_hash = kiln_codec::identity_from_bytes(&canonical)
        .map_err(|error| format!("evidence BLAKE3 identity failed: {error}"))?;
    let receipt_hash_text = receipt_hash.as_str().to_string();
    let object = value
        .as_object_mut()
        .ok_or_else(|| "evidence input must remain a JSON object".to_string())?;
    object.insert(
        "receipt_hash".to_string(),
        serde_json::Value::String(receipt_hash_text.clone()),
    );
    Ok((value, receipt_hash_text))
}

pub(crate) fn generate(
    input: &std::path::Path,
    output: &std::path::Path,
) -> Result<String, String> {
    let source =
        std::fs::read(input).map_err(|error| format!("evidence input read failed: {error}"))?;
    let value: serde_json::Value = serde_json::from_slice(&source)
        .map_err(|error| format!("evidence JSON parse failed: {error}"))?;
    let (evidence, receipt_hash) = build(value)?;
    let rendered = serde_json::to_vec_pretty(&evidence)
        .map_err(|error| format!("evidence output encoding failed: {error}"))?;
    std::fs::write(output, rendered)
        .map_err(|error| format!("evidence output write failed: {error}"))?;
    Ok(receipt_hash)
}

#[cfg(test)]
mod tests {
    #[test]
    fn identity_is_deterministic() {
        let value = serde_json::json!({"schema": "kiln.local-validation.v1", "valid": true});
        assert_eq!(super::build(value.clone()), super::build(value));
    }

    #[test]
    fn rejects_missing_input() {
        let result = super::generate(
            std::path::Path::new("fixtures/missing-evidence.json"),
            std::path::Path::new("target/missing-evidence-output.json"),
        );
        assert!(result.is_err());
    }
}
