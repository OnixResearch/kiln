use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use git2::{Cred, FetchOptions, Oid, RemoteCallbacks, Repository};
use kiln_adapter_git::{GitSourceProfile, LocalGitAdapter, resolve_and_acquire};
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
    admit_job_profile as admit_shared_job_profile,
    admit_source_context as admit_shared_source_context, cli as run_shared_cli,
    job_io as shared_job_io, load_job_profile as load_shared_job_profile,
    source_failure as shared_source_failure, supervised_job as run_shared_supervised_job,
};
use kiln_provider_api::PortResult;
use kiln_types::{ContentId, ProviderProfileId};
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

pub fn admit_job_profile(profile: &JobProfile) -> PortResult<()> {
    admit_shared_job_profile(profile)
}

pub fn admit_source_context(
    profile: &JobProfile,
    provider: &str,
    repository: &str,
    revision: &str,
) -> PortResult<SourceContext> {
    admit_shared_source_context(profile, provider, repository, revision)
}

// The digest covers the original bounded bytes, not a JSON reserialization.
pub fn load_job_profile(path: &Path, identity: &str) -> PortResult<JobProfile> {
    load_shared_job_profile(path, identity)
}

fn job_io() -> kiln_provider_api::PortFailure {
    shared_job_io(&JOB_SCHEMA)
}

fn source_failure() -> kiln_provider_api::PortFailure {
    shared_source_failure(&JOB_SCHEMA)
}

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
// This child is the only network owner. Its parent can enforce a hard deadline
// even while libgit2 is blocked in DNS, TLS, or a remote read.
fn acquire_source(
    profile: &JobProfile,
    revision: &str,
    root: &Path,
    fixture: Option<&Path>,
    secret: Option<kiln_forge_shell::ResolvedSecret>,
) -> PortResult<ContentId> {
    let url = format!(
        "{}/{}/{}.git",
        profile.git_base.trim_end_matches('/'),
        profile.owner,
        profile.repository
    );
    let mut init = git2::RepositoryInitOptions::new();
    init.bare(true).external_template(false);
    let repository =
        Repository::init_opts(root.join("objects"), &init).map_err(|_| source_failure())?;
    // A newly created repository needs no external configuration. Fail closed
    // rather than honor system URL rewrites, helpers, proxies or TLS overrides.
    let config = repository.config().map_err(|_| source_failure())?;
    let mut entries = config.entries(None).map_err(|_| source_failure())?;
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(|_| source_failure())?;
        if entry.level() != git2::ConfigLevel::Local
            || !matches!(
                entry.name(),
                Ok("core.repositoryformatversion"
                    | "core.filemode"
                    | "core.bare"
                    | "core.logallrefupdates")
            )
        {
            return Err(source_failure());
        }
    }
    drop(entries);
    drop(config);
    let mut callbacks = RemoteCallbacks::new();
    callbacks
        .transfer_progress(|progress| progress.received_bytes() <= profile.maximum_transfer_bytes);
    callbacks.credentials(|requested_url, _, allowed| {
        if requested_url != url || !allowed.contains(git2::CredentialType::USER_PASS_PLAINTEXT) {
            return Err(git2::Error::from_str("source authentication denied"));
        }
        match secret.as_ref() {
            Some(token) => Cred::userpass_plaintext(
                "x-access-token",
                token
                    .as_str_for(JOB_SCHEMA.prefix)
                    .map_err(|_| git2::Error::from_str("source authentication denied"))?,
            ),
            None => Err(git2::Error::from_str("source authentication unavailable")),
        }
    });
    let mut options = FetchOptions::new();
    options.remote_callbacks(callbacks);
    options.follow_redirects(git2::RemoteRedirect::None);
    options.download_tags(git2::AutotagOption::None);
    if fixture.is_none() {
        options.depth(1);
    }
    let fixture_url = fixture.and_then(Path::to_str);
    let selected_url = fixture_url.unwrap_or(&url);
    let mut remote = repository
        .remote_anonymous(selected_url)
        .map_err(|_| source_failure())?;
    remote
        .fetch(&[revision], Some(&mut options), None)
        .map_err(|_| source_failure())?;
    drop(remote);
    drop(options);
    drop(secret);
    // No remote is saved and credentials never reach the checkout or command.
    prepare_checkout(profile, revision, &repository, &root.join("checkout"))
}

fn prepare_checkout(
    profile: &JobProfile,
    revision: &str,
    repository: &Repository,
    checkout: &Path,
) -> PortResult<ContentId> {
    let oid = Oid::from_str(revision).map_err(|_| source_failure())?;
    let commit = repository.find_commit(oid).map_err(|_| source_failure())?;
    if commit.id().to_string() != revision {
        return Err(source_failure());
    }
    let provider = ProviderProfileId::new("gitea-job-git-v1")?;
    let adapter = LocalGitAdapter::new(
        repository.path().to_path_buf(),
        revision.to_owned(),
        GitSourceProfile::pinned_local(provider.clone(), profile.snapshot_limits.clone()),
    )?;
    let resolution = resolve_and_acquire(&adapter, provider).map_err(|_| source_failure())?;
    // Verify all filesystem-specific restrictions before writing any source.
    let tree = commit.tree().map_err(|_| source_failure())?;
    validate_checkout_tree(repository, &tree, 0, profile.snapshot_limits.max_path_bytes)?;
    fs::create_dir(checkout).map_err(|_| job_io())?;
    materialize_tree(repository, &tree, checkout)?;
    Ok(resolution.canonical_tree)
}

fn validate_checkout_tree(
    repository: &Repository,
    tree: &git2::Tree<'_>,
    prefix_bytes: usize,
    maximum_path_bytes: usize,
) -> PortResult<()> {
    for entry in tree {
        let name = entry.name().map_err(|_| source_failure())?;
        let path_bytes = prefix_bytes
            .checked_add(name.len())
            .ok_or_else(source_failure)?;
        if path_bytes > maximum_path_bytes
            || name.eq_ignore_ascii_case(".git")
            || name.is_empty()
            || name == "."
            || name == ".."
            || name.contains(['/', '\\', '\0'])
        {
            return Err(source_failure());
        }
        match entry.filemode() {
            0o040_000 => {
                let child = repository
                    .find_tree(entry.id())
                    .map_err(|_| source_failure())?;
                validate_checkout_tree(
                    repository,
                    &child,
                    path_bytes.checked_add(1).ok_or_else(source_failure)?,
                    maximum_path_bytes,
                )?;
            }
            0o100_644 | 0o100_755 => {}
            // Symlinks and gitlinks are not materialized: they could escape the
            // owned checkout or require a second, unadmitted source acquisition.
            _ => return Err(source_failure()),
        }
    }
    Ok(())
}

fn materialize_tree(
    repository: &Repository,
    tree: &git2::Tree<'_>,
    destination: &Path,
) -> PortResult<()> {
    use std::os::unix::fs::PermissionsExt;
    for entry in tree {
        let path = destination.join(entry.name().map_err(|_| source_failure())?);
        if entry.filemode() == 0o040_000 {
            fs::create_dir(&path).map_err(|_| job_io())?;
            let child = repository
                .find_tree(entry.id())
                .map_err(|_| source_failure())?;
            materialize_tree(repository, &child, &path)?;
        } else {
            let blob = repository
                .find_blob(entry.id())
                .map_err(|_| source_failure())?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .map_err(|_| job_io())?;
            file.write_all(blob.content()).map_err(|_| job_io())?;
            let mode = if entry.filemode() == 0o100_755 {
                0o755
            } else {
                0o644
            };
            file.set_permissions(fs::Permissions::from_mode(mode))
                .map_err(|_| job_io())?;
        }
    }
    Ok(())
}

pub fn run_job(profile: &JobProfile, context: &SourceContext) -> PortResult<JobOutcome> {
    run_shared_supervised_job(
        &UnixLifelineTransport,
        profile,
        context,
        None,
        &AtomicBool::new(false),
    )
}

pub fn run_job_with_cancellation(
    profile: &JobProfile,
    context: &SourceContext,
    cancellation: &AtomicBool,
) -> PortResult<JobOutcome> {
    run_shared_supervised_job(&UnixLifelineTransport, profile, context, None, cancellation)
}

// Fixed diagnostics only: neither Git/library errors nor process output is logged.
pub fn cli_main() -> i32 {
    let cancellation = std::sync::Arc::new(AtomicBool::new(false));
    let mut registrations = Vec::new();
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        match signal_hook::flag::register(signal, cancellation.clone()) {
            Ok(id) => registrations.push(id),
            Err(_) => {
                for id in registrations {
                    signal_hook::low_level::unregister(id);
                }
                eprintln!("Gitea job failed");
                return 1;
            }
        }
    }
    let result = run_shared_cli(
        &UnixLifelineTransport,
        std::env::args_os().skip(1).collect(),
        cfg!(feature = "protocol-fixtures"),
        &cancellation,
        acquire_source,
    );
    for id in registrations {
        signal_hook::low_level::unregister(id);
    }
    match result {
        Ok(code) => code,
        Err(_) => {
            eprintln!("Gitea job failed");
            1
        }
    }
}

#[cfg(test)]
#[path = "job_tests.rs"]
mod tests;
