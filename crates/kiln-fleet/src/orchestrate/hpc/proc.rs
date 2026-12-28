//! Bounded Slurm subprocess runner trait, production runner, and tracked job records.

const SLURM_ENV_ALLOWLIST: [&str; 6] = [
    "PATH",
    "HOME",
    "USER",
    "SLURM_CONF",
    "SLURM_CLUSTERS",
    "MUNGE_SOCKET",
];

/// Captured output of one bounded Slurm CLI invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlurmCommandOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl SlurmCommandOutput {
    #[must_use]
    pub const fn succeeded(&self) -> bool {
        matches!(self.exit_code, Some(0))
    }
}

/// Injectable command execution seam for [`super::service::SlurmClusterBridge`].
pub trait SlurmCommandRunner: std::fmt::Debug + Send + Sync {
    /// Run `program` with `args`, `current_dir`, and optional `stdin` payload.
    ///
    /// # Errors
    /// Returns a bounded diagnostic if the subprocess cannot start, times out,
    /// overflows its output bound, or produces non-UTF-8 stdout.
    fn run(
        &self,
        program: &std::path::Path,
        args: &[String],
        current_dir: &std::path::Path,
        stdin: Option<&[u8]>,
    ) -> Result<SlurmCommandOutput, String>;
}

/// Production [`SlurmCommandRunner`] backed by [`crate::exec::Child`] (`bounded-exec`).
#[derive(Clone, Copy, Debug, Default)]
pub struct BoundedSlurmRunner;

fn resolve_slurm_cwd(current_dir: &std::path::Path) -> std::path::PathBuf {
    if current_dir.as_os_str().is_empty() {
        return std::path::PathBuf::from("/");
    }
    if current_dir.is_absolute() {
        return if current_dir.is_dir() {
            current_dir.to_path_buf()
        } else {
            std::path::PathBuf::from("/")
        };
    }
    std::fs::canonicalize(current_dir)
        .ok()
        .filter(|path| path.is_absolute() && path.is_dir())
        .unwrap_or_else(|| std::path::PathBuf::from("/"))
}

impl SlurmCommandRunner for BoundedSlurmRunner {
    fn run(
        &self,
        program: &std::path::Path,
        args: &[String],
        current_dir: &std::path::Path,
        stdin: Option<&[u8]>,
    ) -> Result<SlurmCommandOutput, String> {
        let cwd = resolve_slurm_cwd(current_dir);
        let mut child = crate::exec::Child::new(
            program,
            &cwd,
            super::fault::SLURM_COMMAND_TIMEOUT_MS,
            super::fault::SLURM_MAX_OUTPUT_BYTES,
        )
        .args(args.iter().cloned());
        for key in SLURM_ENV_ALLOWLIST {
            if let Some(value) = crate::runtime::env_var_os(key) {
                child = child.env(key, value);
            }
        }
        if let Some(bytes) = stdin {
            child = child.input(bytes.to_vec());
        }
        let finished = child.run()?;
        let stdout = std::str::from_utf8(&finished.stdout)
            .map(str::to_owned)
            .map_err(|_| format!("{} stdout is not valid UTF-8", finished.program))?;
        let stderr = String::from_utf8_lossy(&finished.stderr).into_owned();
        Ok(SlurmCommandOutput {
            exit_code: finished.exit_code,
            stdout,
            stderr,
        })
    }
}

/// In-memory tracked metadata for a Kiln-submitted Slurm batch job.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackedSlurmJob {
    pub correlation_id: String,
    pub job_id: String,
    pub external_ref: String,
    pub name: String,
    pub partition: String,
    pub cpus: u32,
    pub memory_mb: u64,
    pub gpus: u32,
    pub time_limit_minutes: u32,
    pub tenant: Option<String>,
    pub work_id: Option<String>,
    pub depends_on_job_ids: Vec<String>,
    pub working_dir: Option<std::path::PathBuf>,
    pub repository: Option<String>,
    pub change_id: Option<String>,
    pub submitted_by: String,
    pub submitted_ms: u64,
    pub stdout_path: std::path::PathBuf,
    pub stderr_path: std::path::PathBuf,
    pub cancelled: bool,
}

impl TrackedSlurmJob {
    pub(super) fn to_summary(&self) -> kiln_fleet_core::wire_types::SlurmJobSummaryDto {
        let (state, phase) = if self.cancelled {
            ("CANCELLED".to_owned(), "cancelled".to_owned())
        } else {
            ("PENDING".to_owned(), "queued".to_owned())
        };
        kiln_fleet_core::wire_types::SlurmJobSummaryDto {
            correlation_id: self.correlation_id.clone(),
            external_ref: self.external_ref.clone(),
            name: self.name.clone(),
            partition: self.partition.clone(),
            state,
            phase,
            cpus: self.cpus,
            memory_mb: self.memory_mb,
            gpus: self.gpus,
            tenant: self.tenant.clone(),
            work_id: self.work_id.clone(),
            elapsed_secs: None,
            time_limit_minutes: Some(self.time_limit_minutes),
            node_list: None,
            exit_code: None,
            reason: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_slurm_cwd;

    #[test]
    fn resolve_slurm_cwd_always_returns_absolute_directory() {
        assert_eq!(
            resolve_slurm_cwd(std::path::Path::new("")),
            std::path::PathBuf::from("/")
        );
        assert_eq!(
            resolve_slurm_cwd(std::path::Path::new("nonexistent-slurm-relative-dir-xyz")),
            std::path::PathBuf::from("/")
        );
        let dot = resolve_slurm_cwd(std::path::Path::new("."));
        assert!(
            dot.is_absolute() && dot.is_dir(),
            "expected absolute dir for `.`, got {}",
            dot.display()
        );
    }
}
