//! Coherent work examples persisted through the real service-signed COB API.

pub(crate) mod examples;
pub(crate) mod seed;

pub(crate) const COLLEAGUE: &str = "viewer:reviewer";
pub(crate) const DAY_MS: i64 = 86_400_000;

pub(crate) struct Bundle {
    pub(crate) workspace: kiln_web_service::work::Workspace,
    pub(crate) examples: Vec<crate::app::cases::Example>,
}

pub(crate) struct SeededRecords {
    pub(crate) team: serde_json::Value,
    pub(crate) initiative: serde_json::Value,
    pub(crate) project: serde_json::Value,
    pub(crate) milestone: serde_json::Value,
    pub(crate) cycle: serde_json::Value,
    pub(crate) issue: serde_json::Value,
    pub(crate) child: serde_json::Value,
    pub(crate) blocked: serde_json::Value,
    pub(crate) completed: serde_json::Value,
    pub(crate) snoozed: serde_json::Value,
    pub(crate) duplicate: serde_json::Value,
    pub(crate) request: serde_json::Value,
    pub(crate) accepted_request: serde_json::Value,
    pub(crate) declined: serde_json::Value,
    pub(crate) board: serde_json::Value,
    pub(crate) private: serde_json::Value,
    pub(crate) ci_board: serde_json::Value,
    pub(crate) personal: serde_json::Value,
}

pub(crate) fn record_id(value: &serde_json::Value) -> crate::app::Result<&str> {
    Ok(value
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("Work seed has no exact id")?)
}

pub(crate) fn detail_href(page: &str, record: &serde_json::Value) -> crate::app::Result<String> {
    Ok(format!("/?page={page}&work_id={}", record_id(record)?))
}
