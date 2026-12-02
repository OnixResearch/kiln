//! Trusted in-process verification -> the existing canonical Engine journal.
//! No posted success JSON, second CI store, executor dispatch or merge authority.

mod audit;
mod graph;
mod ingest;
mod replay;
mod retain;
mod runner;

/// Recorded observations must never enter generic Lattice polling/retry/control.
pub(crate) const VERIFIER_PROVIDER: &str = "kiln-independent-verifier-v1";
pub(crate) const NATIVE_CHECK: &str = "cairn-authoritative-completion";

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Provenance {
    pub(crate) service_id: String,
    pub(crate) repository_alias: String,
    pub(crate) acquisition_root: std::path::PathBuf,
    pub(crate) handoff: kiln_core::implementation::CandidateHandoff,
    pub(crate) subject_hash: String,
    pub(crate) observation_identity: kiln_core::types::ContentId,
    pub(crate) independent_receipt: Option<kiln_core::types::ContentId>,
    pub(crate) binding: kiln_core::types::ContentId,
}

pub(crate) struct BindingInput<'a> {
    pub(crate) service: &'a str,
    pub(crate) alias: &'a str,
    pub(crate) root: &'a std::path::Path,
    pub(crate) handoff: &'a kiln_core::implementation::CandidateHandoff,
    pub(crate) subject: &'a str,
    pub(crate) observation: &'a kiln_core::types::ContentId,
    pub(crate) receipt: Option<&'a kiln_core::types::ContentId>,
}

pub(crate) fn provenance_binding(
    input: &BindingInput<'_>,
) -> Result<kiln_core::types::ContentId, String> {
    crate::engine::identity(&(
        "kiln.implementation.repository-provenance.v1",
        input.service,
        input.alias,
        input.root,
        input.handoff,
        input.subject,
        input.observation,
        input.receipt,
    ))
}

pub(crate) fn validate_record_provenance(
    run: &crate::engine::model::RunRecord,
) -> Result<(), String> {
    audit::check_provenance(run)
}

pub(crate) fn validate_check_reports(run: &crate::engine::model::RunRecord) -> Result<(), String> {
    audit::check_reports(run)
}

/// Revalidate the exact independently executed record against the current
/// service/project configuration when durable state is restored.
pub(crate) fn validate_stored_record(
    profile: &crate::profile::ServiceProfile,
    project: &crate::profile::ProjectProfile,
    run_id: &str,
    run: &crate::engine::model::RunRecord,
) -> Result<(), String> {
    audit::check_stored(profile, project, run_id, run)
}

pub(crate) fn empty_domain_state() -> kiln_core::domain::State {
    kiln_core::domain::State {
        revision: 0,
        runs: std::collections::BTreeMap::new(),
        attempts: std::collections::BTreeMap::new(),
        holds: std::collections::BTreeSet::new(),
        seen_commands: std::collections::BTreeSet::new(),
    }
}

pub(crate) fn debug_text(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}
