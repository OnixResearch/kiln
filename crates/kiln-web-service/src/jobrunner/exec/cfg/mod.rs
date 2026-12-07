mod check;
mod model;
mod stage;

pub(crate) use self::model::DEFAULT_STEP_CONCURRENCY;
pub use self::model::{Step, WorkerProfile};
pub use self::stage::SourceContext;

pub(crate) const MAX_PROFILE_BYTES: usize = 1_048_576;
pub(crate) const PROJECT_ROOT_MISSING: &str = "project_root_missing";
pub(crate) const PROJECT_ROOT_ESCAPES_CHECKOUT: &str = "project_root_escapes_checkout";

pub(crate) struct PreparedSource {
    // Owning the temporary directory removes the isolated checkout after the job.
    pub(super) _root: tempfile::TempDir,
    pub(crate) checkout: std::path::PathBuf,
    pub(crate) resolution: kiln_ci_core::source::SourceResolution,
}

pub(crate) fn component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

pub(crate) fn relative_file(path: &std::path::Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .to_str()
            .is_some_and(|s| s.len() <= 4096 && !s.contains(['\\', '\0']))
        && path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
}

pub(crate) fn hex(value: &str, bytes: usize) -> bool {
    value.len() == bytes * 2
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn project_directory(
    checkout: &std::path::Path,
    root: Option<&str>,
) -> Result<std::path::PathBuf, String> {
    stage::project_directory(checkout, root)
}

pub(crate) fn prepare(
    profile: &WorkerProfile,
    context: &SourceContext,
) -> Result<PreparedSource, String> {
    stage::prepare(profile, context)
}

pub(crate) fn materialize_exact(
    backing: &std::path::Path,
    revision: &str,
    limits: &kiln_ci_core::source::GitSnapshotLimits,
    destination: &std::path::Path,
) -> Result<kiln_ci_core::source::SourceResolution, String> {
    kiln_cairn_service::source_materialize::materialize_exact(
        backing,
        revision,
        limits,
        destination,
    )
}
