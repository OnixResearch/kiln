//! Native exact-revision review and bounded read-only inspection examples.

pub(crate) mod browse;
pub(crate) mod changes;
pub(crate) mod examples;
pub(crate) mod facts;
pub(crate) mod store;

pub(crate) const PEER_PRINCIPAL: &str = "viewer:reviewer";
pub(crate) const TARGET_REF: &str = "refs/heads/example-review-target";
pub(crate) const RELEASE_REF: &str = "refs/heads/example-release-target";

pub(crate) struct Bundle {
    pub(crate) workspace: kiln_web_service::code_review::Workspace,
    pub(crate) sources: kiln_web_service::sources::Browser,
    pub(crate) receipts: kiln_web_service::reviews::Browser,
    pub(crate) cobs: kiln_web_service::cobs::Browser,
    pub(crate) examples: Vec<crate::app::cases::Example>,
}

pub(crate) struct ChangeRecords {
    pub(crate) open: serde_json::Value,
    pub(crate) wip: serde_json::Value,
    pub(crate) child: serde_json::Value,
    pub(crate) merged: serde_json::Value,
    pub(crate) abandoned: serde_json::Value,
    pub(crate) agent: serde_json::Value,
    pub(crate) queued: serde_json::Value,
}

pub(crate) fn text<'a>(value: &'a serde_json::Value, path: &str) -> crate::app::Result<&'a str> {
    Ok(value
        .pointer(path)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("Example response lacks {path}"))?)
}

// r[impl kiln.web.exploration.scenario.coverage] r[impl kiln.web.exploration.scenario.local]
pub(crate) fn seed(
    root: &std::path::Path,
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::app::Result<Bundle> {
    let ci = facts::read(engine)?;
    let (workspace, records) = changes::seed_workspace(root, &ci)?;
    let mut all_examples = examples::for_changes(&records)?;
    let (sources, source_examples) = browse::seed_sources(root)?;
    all_examples.extend(source_examples);
    let (receipts, receipt_examples) = browse::seed_receipts(root)?;
    all_examples.extend(receipt_examples);
    let (cobs, cob_examples) = browse::seed_cobs(root)?;
    all_examples.extend(cob_examples);
    Ok(Bundle {
        workspace,
        sources,
        receipts,
        cobs,
        examples: all_examples,
    })
}
