//! Local Egglog bounded equality saturation checks for the verifier view.

const DIGEST_PREFIX_CHARS: usize = 16;

const fn saturation_bounds() -> kiln_adapter_egglog::SaturationBounds {
    kiln_adapter_egglog::SaturationBounds {
        max_rounds: kiln_adapter_egglog::DEFAULT_MAX_ROUNDS,
        max_enodes: kiln_adapter_egglog::DEFAULT_MAX_ENODES,
        max_eclasses: kiln_adapter_egglog::DEFAULT_MAX_ECLASSES,
    }
}

/// Pure local verification summary for the Egglog Verifier view (`e` key).
#[must_use]
pub(crate) fn local_self_check() -> String {
    let wf = kiln_adapter_egglog::check_workflow_equivalence(
        &serde_json::json!({
            "nodes": { "gate": { "kind": "test", "depends_on": ["fmt", "lint"] } }
        }),
        &serde_json::json!({
            "nodes": { "gate": { "depends_on": ["lint", "fmt", "fmt"], "kind": "test" } }
        }),
        saturation_bounds(),
    );
    let merge = kiln_adapter_egglog::check_json_semantic_merge(
        &serde_json::json!({ "a": 1, "b": 2 }),
        &serde_json::json!({ "a": 10, "b": 2 }),
        &serde_json::json!({ "a": 1, "b": 20 }),
        &serde_json::json!({ "a": 10, "b": 20 }),
        saturation_bounds(),
    );
    format!(
        "Workflow Equivalence : {:?} (rounds={}, eclasses={}, enodes={}, digest={}..)\n\
         4-Version Merge      : {:?} (rounds={}, eclasses={}, enodes={}, digest={}..)",
        wf.verdict,
        wf.rounds,
        wf.eclasses,
        wf.enodes,
        wf.proof_digest
            .as_str()
            .get(..DIGEST_PREFIX_CHARS)
            .unwrap_or(""),
        merge.verdict,
        merge.rounds,
        merge.eclasses,
        merge.enodes,
        merge
            .proof_digest
            .as_str()
            .get(..DIGEST_PREFIX_CHARS)
            .unwrap_or(""),
    )
}

fn check_workflow_file(path: &std::path::Path) -> String {
    let parsed = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    let Some(value) = parsed else {
        return "Failed to read/parse .kiln/egglog-workflow-check.json.".to_owned();
    };
    let (Some(old), Some(new)) = (value.get("old"), value.get("new")) else {
        return "Repo .kiln/egglog-workflow-check.json missing `old` or `new` keys.".to_owned();
    };
    let receipt = kiln_adapter_egglog::check_workflow_equivalence(old, new, saturation_bounds());
    format!(
        "Repo .kiln/egglog-workflow-check.json:\n  Verdict: {:?} (rounds={}, eclasses={}, enodes={}, digest={}..)",
        receipt.verdict,
        receipt.rounds,
        receipt.eclasses,
        receipt.enodes,
        receipt
            .proof_digest
            .as_str()
            .get(..DIGEST_PREFIX_CHARS)
            .unwrap_or("")
    )
}

fn check_merge_file(path: &std::path::Path) -> String {
    let parsed = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    let Some(value) = parsed else {
        return "Failed to read/parse .kiln/egglog-merge-quartet.json.".to_owned();
    };
    let (Some(base), Some(variant_a), Some(variant_b), Some(candidate)) = (
        value.get("base"),
        value.get("variant_a"),
        value.get("variant_b"),
        value.get("candidate"),
    ) else {
        return "Repo .kiln/egglog-merge-quartet.json missing quartet keys.".to_owned();
    };
    let receipt = kiln_adapter_egglog::check_json_semantic_merge(
        base,
        variant_a,
        variant_b,
        candidate,
        saturation_bounds(),
    );
    format!(
        "Repo .kiln/egglog-merge-quartet.json:\n  Verdict: {:?} (rounds={}, eclasses={}, enodes={}, digest={}..)",
        receipt.verdict,
        receipt.rounds,
        receipt.eclasses,
        receipt.enodes,
        receipt
            .proof_digest
            .as_str()
            .get(..DIGEST_PREFIX_CHARS)
            .unwrap_or("")
    )
}

/// Check `.kiln/egglog-workflow-check.json` or `.kiln/egglog-merge-quartet.json`
/// in `root` if present (`E` key).
#[must_use]
pub(crate) fn repo_check(root: &std::path::Path) -> String {
    let wf_path = root.join(".kiln/egglog-workflow-check.json");
    if wf_path.is_file() {
        return check_workflow_file(&wf_path);
    }
    let merge_path = root.join(".kiln/egglog-merge-quartet.json");
    if merge_path.is_file() {
        return check_merge_file(&merge_path);
    }
    "No .kiln/egglog-workflow-check.json or .kiln/egglog-merge-quartet.json in current directory."
        .to_owned()
}
