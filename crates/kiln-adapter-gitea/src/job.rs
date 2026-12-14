use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

use kiln_ci_core::forge_adapter::deserialize_snapshot_limits;
pub use kiln_ci_core::forge_adapter::{
    JOB_SCHEMA_VERSION, JobOutcome, JobTermination, SourceContext,
};
use kiln_ci_core::source::GitSnapshotLimits;
pub use kiln_forge_shell::job_runtime::MAXIMUM_PROFILE_BYTES;
#[cfg(test)]
use kiln_forge_shell::job_runtime::execute_command;
use kiln_forge_shell::job_runtime::{
    JobSchema, LifelineListener, LifelineStream, SupervisorTransport,
};
use serde::{Deserialize, Serialize};

use crate::domain;
use crate::secret::SecretReference;
use crate::url::admit_https_origin;

const JOB_SCHEMA: JobSchema = kiln_forge_shell::job_schema!(
    prefix: "gitea",
    display_name: "Gitea",
    forbidden_env_prefixes: &["GITEA_", "FORGEJO_"],
);

// r[impl kiln.gitea.profile] r[impl kiln.gitea.source]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobProfile {
    pub schema_version: u32,
    pub owner: String,
    pub repository: String,
    /// Reviewed HTTPS instance base, for example `https://git.example.com`.
    pub git_base: String,
    pub program_path: PathBuf,
    pub args: Vec<String>,
    pub environment: BTreeMap<String, String>,
    pub source_secret: Option<SecretReference>,
    #[serde(deserialize_with = "deserialize_snapshot_limits")]
    pub snapshot_limits: GitSnapshotLimits,
    pub maximum_transfer_bytes: usize,
    pub acquisition_timeout_ms: u64,
    pub command_timeout_ms: u64,
    pub maximum_output_bytes: usize,
    pub teardown_grace_ms: u64,
}

kiln_forge_shell::impl_forge_job_profile!(
    JobProfile,
    schema: JOB_SCHEMA,
    admit_extra: |profile| {
        let origin = admit_https_origin(&profile.git_base, false)?;
        if origin.value != profile.git_base {
            return Err(domain(
                "gitea_job_origin",
                "gitea.job.git_base",
                "Gitea job Git base must be normalized without a trailing slash or default port",
            ));
        }
        Ok(())
    }
);

struct LifelineUnixStream(UnixStream);

impl Read for LifelineUnixStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for LifelineUnixStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl LifelineStream for LifelineUnixStream {
    fn set_read_timeout(&self, duration: Option<Duration>) -> std::io::Result<()> {
        self.0.set_read_timeout(duration)
    }

    fn try_clone(&self) -> std::io::Result<Self> {
        self.0.try_clone().map(Self)
    }

    fn shutdown_write(&self) -> std::io::Result<()> {
        self.0.shutdown(Shutdown::Write)
    }

    fn shutdown_both(&self) -> std::io::Result<()> {
        self.0.shutdown(Shutdown::Both)
    }
}

struct LifelineUnixListener(UnixListener);

impl LifelineListener for LifelineUnixListener {
    type Stream = LifelineUnixStream;

    fn accept_nonblocking(&self) -> std::io::Result<Self::Stream> {
        self.0
            .accept()
            .map(|(stream, _)| LifelineUnixStream(stream))
    }
}

struct UnixLifelineTransport;

impl SupervisorTransport for UnixLifelineTransport {
    type Stream = LifelineUnixStream;
    type Listener = LifelineUnixListener;

    fn bind_listener(&self, socket_path: &Path) -> std::io::Result<Self::Listener> {
        let listener = UnixListener::bind(socket_path)?;
        listener.set_nonblocking(true)?;
        Ok(LifelineUnixListener(listener))
    }

    fn connect_stream(&self, socket_path: &Path) -> std::io::Result<Self::Stream> {
        UnixStream::connect(socket_path).map(LifelineUnixStream)
    }

    fn spawn_detached(&self, command: &mut Command) -> std::io::Result<Child> {
        command.process_group(0).spawn()
    }
}

// r[impl kiln.gitea.source] r[impl kiln.gitea.secrets]
kiln_forge_shell::define_forge_job_git_runtime!(
    schema: JOB_SCHEMA,
    profile_ty: JobProfile,
    provider_id: "gitea-job-git-v1",
    transport: UnixLifelineTransport,
    remote_url: |profile| {
        format!(
            "{}/{}/{}.git",
            profile.git_base.trim_end_matches('/'),
            profile.owner,
            profile.repository
        )
    },
    set_file_mode: |file, executable| {
        let mode = if executable { 0o755 } else { 0o644 };
        file.set_permissions(fs::Permissions::from_mode(mode))
    },
);

#[cfg(test)]
#[path = "job_tests.rs"]
mod tests;
