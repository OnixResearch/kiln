// r[impl cairn.nominal_evidence_identities.receipt_chains]
// r[verify cairn.nominal_evidence_identities.receipt_chains.validation]

mod authoritative;
mod common;
mod constants;
mod fixture;
mod hash;
mod nondeterminism;
mod plan;
mod replay;
mod schema;
mod types;
mod verification;

pub use authoritative::{
    authoritative_command_hash, authoritative_selection_hash,
    evaluate_authoritative_agent_completion, AgentArtifactReference,
    AgentAuthoritativeCompletionReport, AgentCompletionDiagnostic, AgentDiagnosticEvidence,
    AgentExecutionResult, AgentNonPassingCheck, AgentRequiredCheck, AgentSourceSpan,
    AgentVerificationContract,
};
pub use constants::{AGENT_RUN_RECEIPT_SCHEMA_VERSION, NO_MUTATION_PLAN_HASH};
pub use fixture::positive_agent_run_fixture;
pub use hash::{agent_run_preserves_receipt_hash, agent_run_receipt_hash};
pub use types::{AgentRunGateIssue, AgentRunGateReport};

use common::issue;
use hash::receipt_hash_issues;
use nondeterminism::nondeterminism_issues;
use plan::plan_linkage_issues;
use replay::replay_evidence_issues;
use schema::required_field_issues;
use verification::verification_issues;

// r[impl cli_maintainability.agent_receipt_core_modules.focused_modules]
// r[impl cli_maintainability.agent_receipt_core_modules.focused_modules.visible_boundaries]
// r[impl cli_maintainability.agent_receipt_core_modules.focused_modules.narrow_bridges]
// r[impl cli_maintainability.agent_receipt_core_modules.behavior_preserved]
// r[impl cli_maintainability.agent_receipt_core_modules.behavior_preserved.repository_checks]

// r[impl cairn.supersede.agent_run_receipts.completion_gate]
pub fn evaluate_agent_run_completion(receipt: &serde_json::Value) -> AgentRunGateReport {
    let issues = agent_run_receipt_issues(receipt);
    let is_valid = issues.is_empty();
    let verdict = if is_valid { "PASS" } else { "FAIL" }.to_string();
    AgentRunGateReport {
        classification: "legacy_unscoped".to_string(),
        verdict,
        valid: is_valid,
        issues,
        receipt_hash: agent_run_receipt_hash(receipt),
    }
}

pub fn agent_run_receipt_issues(receipt: &serde_json::Value) -> Vec<AgentRunGateIssue> {
    let mut issues = Vec::with_capacity(8);
    let Some(object) = receipt.as_object() else {
        return vec![issue(
            "receipt.not_object",
            "agent-run receipt must be a JSON object",
        )];
    };
    issues.extend(required_field_issues(object));
    issues.extend(receipt_hash_issues(receipt, object));
    issues.extend(plan_linkage_issues(object));
    issues.extend(verification_issues(object));
    issues.extend(nondeterminism_issues(object));
    issues.extend(replay_evidence_issues(object));
    issues
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn canonical_agent_run_receipt_hash_is_byte_stable() {
        let first = positive_agent_run_fixture();
        let second = positive_agent_run_fixture();
        assert_eq!(first, second);
        assert_eq!(
            agent_run_receipt_hash(&first),
            agent_run_receipt_hash(&second)
        );
        let hash = first
            .get("receipt_hash")
            .and_then(serde_json::Value::as_str)
            .unwrap();
        assert!(super::common::is_digest::<
            crate::verified::nominal_identity::ReceiptDigestRole,
        >(hash));
    }

    #[test]
    // r[verify cairn.determinism.preserves_receipt_consumer.golden_fixture]
    fn agent_run_preserves_hash_matches_positive_fixture_golden() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../fixtures/agent-receipts/positive.json"
        ))
        .expect("checked-in positive agent-run fixture parses");
        let hash = agent_run_preserves_receipt_hash(&fixture)
            .expect("checked-in positive fixture Preserves hash");
        assert_eq!(
            hash,
            "a256d9393a482d5b9ddd0d42a1afaabc550516d309ede1eb4436093c32d522f4"
        );
    }

    #[test]
    // r[verify cairn.determinism.preserves_receipt_consumer.stable_hashing]
    fn agent_run_preserves_hash_ignores_object_key_order() {
        let left = serde_json::json!({
            "schema_version": AGENT_RUN_RECEIPT_SCHEMA_VERSION,
            "task_id": "fixture-agent-run-success",
            "agent_identity": {"wrapper": "cairn-fixture", "model": "captured-model"},
            "receipt_hash": "ignored",
        });
        let right = serde_json::json!({
            "receipt_hash": "ignored",
            "agent_identity": {"model": "captured-model", "wrapper": "cairn-fixture"},
            "task_id": "fixture-agent-run-success",
            "schema_version": AGENT_RUN_RECEIPT_SCHEMA_VERSION,
        });

        assert_eq!(
            agent_run_preserves_receipt_hash(&left).expect("left Preserves hash"),
            agent_run_preserves_receipt_hash(&right).expect("right Preserves hash")
        );
    }

    #[test]
    // r[verify cairn.determinism.preserves_receipt_consumer.stable_hashing]
    // r[verify cairn.determinism.preserves_receipt_consumer.validation]
    fn agent_run_preserves_hash_changes_when_fixture_content_changes() {
        let mut changed = positive_agent_run_fixture();
        changed["task_id"] = serde_json::Value::String("different-task".to_string());

        assert_ne!(
            agent_run_preserves_receipt_hash(&positive_agent_run_fixture())
                .expect("positive fixture Preserves hash"),
            agent_run_preserves_receipt_hash(&changed).expect("changed fixture Preserves hash")
        );
    }

    #[test]
    // r[verify cairn.supersede.agent_run_receipts.schema_migration.legacy]
    // r[verify cairn.supersede.agent_run_receipts.replay.negative]
    // r[verify cli_maintainability.agent_receipt_core_modules.behavior_preserved.focused_checks]
    // r[verify cairn.supersede.agent_run_receipts.completion_authority.model_text]
    // r[verify cairn.supersede.agent_run_receipts.completion_authority.observations]
    fn legacy_success_fixture_is_inspectable_but_not_completion_authority() {
        let report = evaluate_agent_run_completion(&positive_agent_run_fixture());
        assert!(!report.valid);
        assert_eq!(report.classification, "legacy_unscoped");
        assert_eq!(report.verdict, "FAIL");
        assert_eq!(report.issues[0].code, "verification.missing_contract");
    }

    #[test]
    fn completion_gate_fails_missing_side_effect_plan() {
        let mut receipt = positive_agent_run_fixture();
        receipt["plan_hash"] = serde_json::Value::String(String::new());
        let hash = agent_run_receipt_hash(&receipt);
        receipt["receipt_hash"] = serde_json::Value::String(hash);
        let report = evaluate_agent_run_completion(&receipt);
        assert!(!report.valid);
        assert!(report
            .issues
            .iter()
            .any(|issue| issue.code == "plan.missing_hash"));
    }

    #[test]
    fn completion_gate_fails_uncaptured_nondeterminism() {
        let mut receipt = positive_agent_run_fixture();
        receipt["nondeterminism_manifest"] = serde_json::json!({
            "captured": [],
            "forbidden_uncaptured": [{"class": "network"}]
        });
        let hash = agent_run_receipt_hash(&receipt);
        receipt["receipt_hash"] = serde_json::Value::String(hash);
        let report = evaluate_agent_run_completion(&receipt);
        assert!(!report.valid);
        assert!(report
            .issues
            .iter()
            .any(|issue| issue.code == "nondeterminism.uncaptured"));
    }

    #[test]
    fn completion_gate_fails_mutation_outside_no_mutation_plan() {
        let mut receipt = positive_agent_run_fixture();
        receipt["plan_hash"] = serde_json::Value::String(NO_MUTATION_PLAN_HASH.to_string());
        let hash = agent_run_receipt_hash(&receipt);
        receipt["receipt_hash"] = serde_json::Value::String(hash);
        let report = evaluate_agent_run_completion(&receipt);
        assert!(!report.valid);
        assert!(report
            .issues
            .iter()
            .any(|issue| issue.code == "plan.no_mutation_plan_with_side_effects"));
    }

    #[test]
    fn rejects_non_string_receipt_hash_and_non_object_replay_evidence_fail_closed() {
        let mut null_hash = positive_agent_run_fixture();
        null_hash["receipt_hash"] = serde_json::Value::Null;
        let report = evaluate_agent_run_completion(&null_hash);
        assert!(!report.valid);
        assert!(report
            .issues
            .iter()
            .any(|issue| issue.code == "receipt.invalid_hash_type"));

        let mut num_hash = positive_agent_run_fixture();
        num_hash["receipt_hash"] = serde_json::json!(42);
        let num_report = evaluate_agent_run_completion(&num_hash);
        assert!(!num_report.valid);
        assert!(num_report
            .issues
            .iter()
            .any(|issue| issue.code == "receipt.invalid_hash_type"));

        let mut null_replay = positive_agent_run_fixture();
        null_replay["replay_evidence"] = serde_json::Value::Null;
        let hash = agent_run_receipt_hash(&null_replay);
        null_replay["receipt_hash"] = serde_json::Value::String(hash);
        let replay_report = evaluate_agent_run_completion(&null_replay);
        assert!(!replay_report.valid);
        assert!(replay_report
            .issues
            .iter()
            .any(|issue| issue.code == "replay_evidence.invalid_type"));

        let mut str_replay = positive_agent_run_fixture();
        str_replay["replay_evidence"] = serde_json::json!("ok");
        let hash = agent_run_receipt_hash(&str_replay);
        str_replay["receipt_hash"] = serde_json::Value::String(hash);
        let str_report = evaluate_agent_run_completion(&str_replay);
        assert!(!str_report.valid);
        assert!(str_report
            .issues
            .iter()
            .any(|issue| issue.code == "replay_evidence.invalid_type"));
    }
}
