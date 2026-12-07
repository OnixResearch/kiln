pub mod auto;
mod ops;

pub(crate) fn dispatch_response(
    request_id: &str,
    is_replayed: bool,
    run: &crate::engine::model::RunRecord,
    rb: &crate::runbooks::RunbookRunBinding,
) -> crate::runbooks::RunbookDispatchResponse {
    ops::binding::dispatch_response(request_id, is_replayed, run, rb)
}

pub(crate) fn replay_response_with_flag(value: serde_json::Value) -> serde_json::Value {
    ops::binding::replay_response_with_flag(value)
}

pub(crate) fn target_allows_reference(
    target_rule: &crate::runbooks::RunbookTarget,
    raw_ref: &str,
) -> Option<String> {
    ops::binding::target_allows_reference(target_rule, raw_ref)
}

pub(crate) fn resolve_sha_target_source(
    project: &crate::profile::ProjectProfile,
    target_rule: &crate::runbooks::RunbookTarget,
    raw_ref: &str,
) -> Result<kiln_ci_core::source::SourceResolution, (u16, &'static str)> {
    ops::binding::resolve_sha_target_source(project, target_rule, raw_ref)
}
