mod emit;
mod io;
mod query;
mod types;
mod verify;

pub use self::emit::ExecutionLogUpload;
#[cfg(test)]
pub use self::types::Node;
pub use self::types::{
    ExecutionBinding, LogBounds, LogUploads, RunBinding, ServiceClient, ServiceConnection,
};
#[cfg(test)]
pub use self::verify::admit_binding;
pub use self::verify::exact_binding;

pub(crate) struct RunTarget<'a> {
    pub(crate) profile: &'a crate::jobrunner::exec::cfg::WorkerProfile,
    pub(crate) source: &'a kiln_ci_core::source::SourceResolution,
    pub(crate) binding: &'a RunBinding,
    pub(crate) node_id: &'a str,
}

#[cfg(test)]
pub(crate) fn admit_execution_binding(
    bound: &ExecutionBinding,
    node_id: &str,
) -> Result<(), String> {
    verify::admit_execution_binding(bound, node_id)
}

#[cfg(test)]
pub(crate) fn execution_log_chunks(
    bounds: &LogBounds,
    stdout: &[u8],
    stderr: &[u8],
    is_stdout_truncated: bool,
    is_stderr_truncated: bool,
) -> Result<[usize; 2], String> {
    emit::execution_log_chunks(
        bounds,
        stdout,
        stderr,
        is_stdout_truncated,
        is_stderr_truncated,
    )
}
