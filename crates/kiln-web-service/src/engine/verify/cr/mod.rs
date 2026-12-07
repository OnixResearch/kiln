//! Canonical execution observations admitted as review CI evidence.

mod dispatch;
mod eval;
mod facts;
mod inspect;
mod spec;
mod stage;

pub use self::stage::PreviewServerSpec;

pub(crate) fn read_only_code_review_ci(
    profile: &crate::profile::ServiceProfile,
) -> Result<Vec<kiln_review_core::change_review::CiFact>, String> {
    let (_store, state) = crate::engine::model::store::Store::open_read_only(profile)?;
    Ok(code_review_ci_from_state(&state, false))
}

pub(crate) fn code_review_ci_from_state(
    state: &crate::engine::model::DurableState,
    has_storage_failed: bool,
) -> Vec<kiln_review_core::change_review::CiFact> {
    facts::project_ci_from_state(state, has_storage_failed)
}

pub(crate) fn validate_canonical_nix_build_record(
    profile: &crate::profile::ServiceProfile,
    runs: &std::collections::BTreeMap<String, crate::engine::model::RunRecord>,
    run_id: &str,
    run: &crate::engine::model::RunRecord,
) -> Result<(), String> {
    inspect::check_nix_build_record(profile, runs, run_id, run)
}
