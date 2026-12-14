//! Parameterized forge job admission, bounded command execution, lifeline
//! supervision, and CLI orchestration shared across forge adapters
//! (`kiln-adapter-gitea`, `kiln-adapter-github`, and peers).
//!
//! All platform-specific socket/process-group hooks are abstracted behind
//! [`SupervisorTransport`], keeping this crate portable and free of Unix-only
//! imports while preserving exact lifeline supervision semantics.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bounded_exec::{
    CommandSpec, Disposition, EnvironmentMode, ExecutionLimits, Input, OutcomePolicy, RunRequest,
    TerminationScope, run, run_with_cancellation,
};
use kiln_ci_core::forge_adapter::{JOB_SCHEMA_VERSION, JobOutcome, JobTermination, SourceContext};
use kiln_ci_core::source::GitSnapshotLimits;
use kiln_provider_api::{PortFailure, PortResult};
use kiln_types::ContentId;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{
    ResolvedSecret, SecretReference, admit_secret_reference, domain_err, infra_err, resolve_secret,
};

/// Maximum admitted forge job profile file size in bytes (`1 MiB`).
pub const MAXIMUM_PROFILE_BYTES: usize = 1_048_576;
const MAXIMUM_PROFILE_READ_BYTES: u64 = 1_048_577;
const SOURCE_RESULT_BYTES: usize = 4096;
const POLL_INTERVAL_MS: u64 = 10;
const MAXIMUM_DECLARATIONS: usize = 4096;
const MAXIMUM_TEXT_BYTES: usize = 65_536;
const MAXIMUM_SOURCE_SECRET_BYTES: usize = 4096;
const MAXIMUM_SOURCE_SECRET_READ_BYTES: u64 = 4097;

/// Compile-time identity and labels for one forge's bounded job runner.
/// Construct via [`crate::job_schema!`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JobSchema {
    pub prefix: &'static str,
    pub display_name: &'static str,
    pub forbidden_env_prefixes: &'static [&'static str],
    pub job_tempdir_prefix: &'static str,
    pub lifeline_prefix: &'static str,
    pub secret_reason: &'static str,
}

/// Construct a compile-time [`JobSchema`] for a forge prefix and display name.
#[macro_export]
macro_rules! job_schema {
    (
        prefix: $prefix:literal,
        display_name: $display:literal,
        forbidden_env_prefixes: $forbidden:expr $(,)?
    ) => {
        $crate::job_runtime::JobSchema {
            prefix: $prefix,
            display_name: $display,
            forbidden_env_prefixes: $forbidden,
            job_tempdir_prefix: concat!("kiln-", $prefix, "-job-"),
            lifeline_prefix: concat!("kiln-", $prefix, "-lifeline-"),
            secret_reason: concat!($display, " read-only exact source acquisition"),
        }
    };
}

/// Operations required on a forge's concrete `JobProfile` struct.
pub trait ForgeJobProfile: Serialize + DeserializeOwned {
    const SCHEMA: JobSchema;

    fn schema_version(&self) -> u32;
    fn owner(&self) -> &str;
    fn repository(&self) -> &str;
    fn program_path(&self) -> &Path;
    fn args(&self) -> &[String];
    fn environment(&self) -> &BTreeMap<String, String>;
    fn source_secret(&self) -> Option<&SecretReference>;
    fn snapshot_limits(&self) -> &GitSnapshotLimits;
    fn maximum_transfer_bytes(&self) -> usize;
    fn acquisition_timeout_ms(&self) -> u64;
    fn command_timeout_ms(&self) -> u64;
    fn maximum_output_bytes(&self) -> usize;
    fn teardown_grace_ms(&self) -> u64;

    /// Forge-specific admission check run prior to common scalar validation.
    fn admit_extra(&self) -> PortResult<()> {
        Ok(())
    }
}

/// Implement [`ForgeJobProfile`] for a forge job profile struct with the standard field names.
#[macro_export]
macro_rules! impl_forge_job_profile {
    ($ty:ty, schema: $schema:expr $(, admit_extra: |$self_var:ident| $extra:block)?) => {
        impl $crate::job_runtime::ForgeJobProfile for $ty {
            const SCHEMA: $crate::job_runtime::JobSchema = $schema;

            fn schema_version(&self) -> u32 {
                self.schema_version
            }

            fn owner(&self) -> &str {
                &self.owner
            }

            fn repository(&self) -> &str {
                &self.repository
            }

            fn program_path(&self) -> &std::path::Path {
                &self.program_path
            }

            fn args(&self) -> &[String] {
                &self.args
            }

            fn environment(&self) -> &std::collections::BTreeMap<String, String> {
                &self.environment
            }

            fn source_secret(&self) -> Option<&$crate::SecretReference> {
                self.source_secret.as_ref()
            }

            fn snapshot_limits(&self) -> &kiln_ci_core::source::GitSnapshotLimits {
                &self.snapshot_limits
            }

            fn maximum_transfer_bytes(&self) -> usize {
                self.maximum_transfer_bytes
            }

            fn acquisition_timeout_ms(&self) -> u64 {
                self.acquisition_timeout_ms
            }

            fn command_timeout_ms(&self) -> u64 {
                self.command_timeout_ms
            }

            fn maximum_output_bytes(&self) -> usize {
                self.maximum_output_bytes
            }

            fn teardown_grace_ms(&self) -> u64 {
                self.teardown_grace_ms
            }

            $(
                fn admit_extra(&self) -> kiln_provider_api::PortResult<()> {
                    let $self_var = self;
                    $extra
                }
            )?
        }
    };
}

/// Bidirectional lifeline stream connecting a parent job runner and its
/// detached supervisor process.
pub trait LifelineStream: Read + Write + Send + Sized {
    fn set_read_timeout(&self, duration: Option<Duration>) -> std::io::Result<()>;
    fn try_clone(&self) -> std::io::Result<Self>;
    fn shutdown_write(&self) -> std::io::Result<()>;
    fn shutdown_both(&self) -> std::io::Result<()>;
}

/// Non-blocking listener accepting one lifeline connection from a spawned
/// supervisor process.
pub trait LifelineListener {
    type Stream: LifelineStream;

    fn accept_nonblocking(&self) -> std::io::Result<Self::Stream>;
}

/// Platform hooks for binding/connecting the supervisor lifeline socket and
/// spawning the supervisor in its own detached process group.
pub trait SupervisorTransport {
    type Stream: LifelineStream;
    type Listener: LifelineListener<Stream = Self::Stream>;

    fn bind_listener(&self, socket_path: &Path) -> std::io::Result<Self::Listener>;
    fn connect_stream(&self, socket_path: &Path) -> std::io::Result<Self::Stream>;
    fn spawn_detached(&self, command: &mut Command) -> std::io::Result<Child>;
}

/// Validate a repository owner or name component.
#[must_use]
pub fn valid_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value != "."
        && value != ".."
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_.".contains(&byte)
        })
}

/// Validate a non-zero 40-character lowercase hexadecimal Git revision SHA.
#[must_use]
pub fn valid_revision(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        && value.bytes().any(|byte| byte != b'0')
}

/// Validate a declared environment variable name, rejecting forge/secret/Git prefixes.
#[must_use]
pub fn valid_environment_name(schema: &JobSchema, name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    !name.is_empty()
        && name.len() <= 256
        && name.bytes().enumerate().all(|(index, byte)| {
            byte == b'_' || byte.is_ascii_alphabetic() || (index != 0 && byte.is_ascii_digit())
        })
        && !upper.starts_with("LATTICE_")
        && !schema
            .forbidden_env_prefixes
            .iter()
            .any(|prefix| upper.starts_with(prefix))
        && !upper.starts_with("GIT_")
        && !upper.starts_with("SECRETSPEC_")
        && !["TOKEN", "SECRET", "PASSWORD", "CREDENTIAL"]
            .iter()
            .any(|part| upper.contains(part))
}

/// Validate a bounded NUL-free text argument or environment value.
#[must_use]
pub fn valid_text(value: &str) -> bool {
    value.len() <= MAXIMUM_TEXT_BYTES && !value.contains('\0')
}

/// Validate a forge job profile before admitting any source acquisition or execution.
pub fn admit_job_profile<P: ForgeJobProfile>(profile: &P) -> PortResult<()> {
    let schema = P::SCHEMA;
    profile.admit_extra()?;
    let limits = profile.snapshot_limits();
    if profile.schema_version() != JOB_SCHEMA_VERSION
        || !valid_component(profile.owner())
        || !valid_component(profile.repository())
        || !profile.program_path().is_absolute()
        || profile
            .program_path()
            .to_str()
            .is_none_or(|value| !valid_text(value))
        || profile.args().len() > MAXIMUM_DECLARATIONS
        || profile.args().iter().any(|value| !valid_text(value))
        || profile.environment().len() > MAXIMUM_DECLARATIONS
        || profile
            .environment()
            .iter()
            .any(|(key, value)| !valid_environment_name(&schema, key) || !valid_text(value))
        || limits.max_entries == 0
        || limits.max_path_bytes == 0
        || limits.max_file_bytes == 0
        || limits.max_total_bytes == 0
        || profile.maximum_transfer_bytes() == 0
        || profile.acquisition_timeout_ms() == 0
        || profile.command_timeout_ms() == 0
        || profile.maximum_output_bytes() == 0
        || profile.teardown_grace_ms() == 0
    {
        return Err(domain_err(
            &format!("{}_job_profile", schema.prefix),
            &format!("{}.job", schema.prefix),
            &format!("{} job profile is invalid", schema.display_name),
        ));
    }
    if let Some(reference) = profile.source_secret() {
        admit_secret_reference(schema.prefix, reference)?;
    }
    Ok(())
}

/// Validate a `(provider, repository, revision)` source context against `profile`.
pub fn admit_source_context<P: ForgeJobProfile>(
    profile: &P,
    provider: &str,
    repository: &str,
    revision: &str,
) -> PortResult<SourceContext> {
    let schema = P::SCHEMA;
    admit_job_profile(profile)?;
    if provider != schema.prefix
        || repository != format!("{}/{}", profile.owner(), profile.repository())
        || !valid_revision(revision)
    {
        return Err(domain_err(
            &format!("{}_job_source", schema.prefix),
            &format!("{}.job.source", schema.prefix),
            &format!("{} job source context is invalid", schema.display_name),
        ));
    }
    Ok(SourceContext {
        repository: repository.to_owned(),
        revision: revision.to_owned(),
    })
}

/// Load a bounded JSON job profile from `path`, verifying the BLAKE3 digest of
/// its raw bytes matches `identity` before deserialization and admission.
pub fn load_job_profile<P: ForgeJobProfile>(path: &Path, identity: &str) -> PortResult<P> {
    let schema = P::SCHEMA;
    if identity.len() != 64
        || !identity
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(domain_err(
            &format!("{}_job_identity", schema.prefix),
            &format!("{}.job.identity", schema.prefix),
            &format!("{} job profile identity is invalid", schema.display_name),
        ));
    }
    let file = File::open(path).map_err(|_| job_io(&schema))?;
    if !file.metadata().map_err(|_| job_io(&schema))?.is_file() {
        return Err(job_io(&schema));
    }
    let mut bytes = Vec::new();
    file.take(MAXIMUM_PROFILE_READ_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|_| job_io(&schema))?;
    if bytes.len() > MAXIMUM_PROFILE_BYTES || blake3::hash(&bytes).to_hex().as_str() != identity {
        return Err(domain_err(
            &format!("{}_job_identity", schema.prefix),
            &format!("{}.job.identity", schema.prefix),
            &format!(
                "{} job profile identity does not match",
                schema.display_name
            ),
        ));
    }
    let profile: P = serde_json::from_slice(&bytes).map_err(|_| {
        domain_err(
            &format!("{}_job_profile", schema.prefix),
            &format!("{}.job", schema.prefix),
            &format!("{} job profile could not be decoded", schema.display_name),
        )
    })?;
    admit_job_profile(&profile)?;
    Ok(profile)
}

/// Construct the standard infrastructure error for local job I/O failures.
#[must_use]
pub fn job_io(schema: &JobSchema) -> PortFailure {
    infra_err(
        &format!("{}_job_io", schema.prefix),
        &format!(
            "{} job local resource operation failed",
            schema.display_name
        ),
    )
}

/// Construct the standard infrastructure error for exact source acquisition failures.
#[must_use]
pub fn source_failure(schema: &JobSchema) -> PortFailure {
    infra_err(
        &format!("{}_job_acquisition", schema.prefix),
        &format!("{} exact source acquisition failed", schema.display_name),
    )
}

fn execution_limits<P: ForgeJobProfile>(
    profile: &P,
    timeout_ms: u64,
    output_bytes: usize,
) -> ExecutionLimits {
    ExecutionLimits {
        timeout_ms,
        stdin_max_bytes: 1,
        stdout_max_bytes: output_bytes,
        stderr_max_bytes: output_bytes,
        poll_interval_ms: POLL_INTERVAL_MS.min(timeout_ms),
        teardown_timeout_ms: profile.teardown_grace_ms(),
    }
}

fn build_request(
    schema: &JobSchema,
    command: CommandSpec,
    limits: ExecutionLimits,
) -> PortResult<RunRequest> {
    Ok(RunRequest {
        command,
        limits,
        termination_scope: TerminationScope::ProcessGroup,
        outcome_policy: OutcomePolicy::new(vec![0], true, true).map_err(|_| job_io(schema))?,
    })
}

/// Execute the configured job command inside `checkout` under `bounded-exec`
/// limits, deliberately discarding stdout/stderr.
pub fn execute_command<P: ForgeJobProfile>(
    profile: &P,
    context: &SourceContext,
    canonical_tree: ContentId,
    checkout: &Path,
    cancellation: Option<&AtomicBool>,
) -> PortResult<JobOutcome> {
    let schema = P::SCHEMA;
    let request = build_request(
        &schema,
        CommandSpec {
            program: profile.program_path().to_path_buf(),
            args: profile.args().iter().map(OsString::from).collect(),
            current_dir: checkout.to_path_buf(),
            environment_mode: EnvironmentMode::Clear,
            environment: profile
                .environment()
                .iter()
                .map(|(key, value)| (OsString::from(key), OsString::from(value)))
                .collect(),
            input: Input::Null,
        },
        execution_limits(
            profile,
            profile.command_timeout_ms(),
            profile.maximum_output_bytes(),
        ),
    )?;
    let result = match cancellation {
        Some(flag) => run_with_cancellation(request, flag),
        None => run(request),
    }
    .map_err(|_| {
        infra_err(
            &format!("{}_job_execution", schema.prefix),
            &format!(
                "{} job process could not be observed to completion",
                schema.display_name
            ),
        )
    })?;
    let termination = match result.disposition {
        Disposition::Succeeded | Disposition::ExitFailed => JobTermination::Exited {
            code: result.exit_code,
            signal: result.signal,
        },
        Disposition::TimedOut => JobTermination::TimedOut,
        Disposition::Cancelled => JobTermination::Cancelled,
        Disposition::OutputLimitExceeded(_) => JobTermination::OutputLimitExceeded,
    };
    // Deliberately discard stdout/stderr: commands may print source secrets.
    Ok(JobOutcome {
        revision: context.revision.clone(),
        canonical_tree,
        termination,
    })
}

/// Run the isolated `--acquire` child and then execute the configured command.
pub fn run_job_inner<P: ForgeJobProfile>(
    profile: &P,
    context: &SourceContext,
    fixture: Option<&Path>,
    cancellation: Option<&AtomicBool>,
) -> PortResult<JobOutcome> {
    let schema = P::SCHEMA;
    let _ = admit_source_context(
        profile,
        schema.prefix,
        &context.repository,
        &context.revision,
    )?;
    if cancellation.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(job_io(&schema));
    }
    let root = tempfile::Builder::new()
        .prefix(schema.job_tempdir_prefix)
        .tempdir()
        .map_err(|_| job_io(&schema))?;
    let profile_path = root.path().join("profile.json");
    let bytes = serde_json::to_vec(profile).map_err(|_| job_io(&schema))?;
    if bytes.len() > MAXIMUM_PROFILE_BYTES {
        return Err(job_io(&schema));
    }
    fs::write(&profile_path, &bytes).map_err(|_| job_io(&schema))?;
    let mut args = vec![
        OsString::from("--acquire"),
        profile_path.into_os_string(),
        OsString::from(blake3::hash(&bytes).to_hex().as_str()),
        root.path().as_os_str().to_owned(),
        OsString::from(&context.revision),
    ];
    if let Some(path) = fixture {
        args.push(path.as_os_str().to_owned());
    }
    // Resolve outside the network child so killing that child cannot orphan a
    // nested resolver process group. Credentials cross only its bounded stdin.
    if cancellation.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(job_io(&schema));
    }
    let secret = profile
        .source_secret()
        .map(|reference| resolve_secret(schema.prefix, reference, schema.secret_reason))
        .transpose()?;
    let input = secret.as_ref().map_or(Input::Null, |secret| {
        Input::Bytes(secret.as_bytes().to_vec())
    });
    let mut limits = execution_limits(
        profile,
        profile.acquisition_timeout_ms(),
        SOURCE_RESULT_BYTES,
    );
    limits.stdin_max_bytes = MAXIMUM_SOURCE_SECRET_BYTES;
    let acquisition_request = build_request(
        &schema,
        CommandSpec {
            program: std::env::current_exe().map_err(|_| job_io(&schema))?,
            args,
            current_dir: root.path().to_path_buf(),
            environment_mode: EnvironmentMode::Clear,
            environment: vec![
                (OsString::from("HOME"), root.path().as_os_str().to_owned()),
                (
                    OsString::from("XDG_CONFIG_HOME"),
                    root.path().as_os_str().to_owned(),
                ),
                (OsString::from("GIT_CONFIG_NOSYSTEM"), OsString::from("1")),
            ],
            input,
        },
        limits,
    )?;
    let output = match cancellation {
        Some(flag) => run_with_cancellation(acquisition_request, flag),
        None => run(acquisition_request),
    }
    .map_err(|_| source_failure(&schema))?;
    drop(secret);
    if output.disposition != Disposition::Succeeded {
        return Err(source_failure(&schema));
    }
    let canonical_tree: ContentId =
        serde_json::from_slice(&output.stdout.bytes).map_err(|_| source_failure(&schema))?;
    execute_command(
        profile,
        context,
        canonical_tree,
        &root.path().join("checkout"),
        cancellation,
    )
}

// The workflow runtime may SIGKILL the entire outer job group. A detached
// supervisor retains ownership of the Bounded Exec groups, while an EOF-only
// lifeline converts even that uncatchable parent death into cancellation.
struct SocketRootCleanup(PathBuf);

impl Drop for SocketRootCleanup {
    fn drop(&mut self) {
        // Never recursively remove a caller-supplied path.
        let _ = fs::remove_file(self.0.join("lifeline.sock"));
        let _ = fs::remove_file(self.0.join("profile.json"));
        let _ = fs::remove_dir(&self.0);
    }
}

fn is_retryable_read_error(kind: std::io::ErrorKind) -> bool {
    kind == std::io::ErrorKind::WouldBlock
        || kind == std::io::ErrorKind::TimedOut
        || kind == std::io::ErrorKind::Interrupted
}

/// Entrypoint for the detached `--supervise` child process.
pub fn supervisor<P: ForgeJobProfile, T: SupervisorTransport>(
    transport: &T,
    args: &[OsString],
    allow_fixture: bool,
    cancellation: &AtomicBool,
) -> PortResult<i32> {
    let schema = P::SCHEMA;
    let fixture = fixture_argument(&schema, args, 6, allow_fixture)?;
    if args.len() != 6 && !(args.len() == 7 && fixture.is_some()) {
        return Err(job_io(&schema));
    }
    let [
        _,
        profile_path,
        identity,
        socket_argument,
        repository,
        revision,
        ..,
    ] = args
    else {
        return Err(job_io(&schema));
    };
    let socket = Path::new(socket_argument);
    let root = socket.parent().ok_or_else(|| job_io(&schema))?;
    if socket
        .file_name()
        .is_none_or(|name| name != "lifeline.sock")
        || !root.is_absolute()
        || root
            .file_name()
            .and_then(|name| name.to_str())
            .is_none_or(|name| !name.starts_with(schema.lifeline_prefix))
        || !fs::symlink_metadata(root)
            .map_err(|_| job_io(&schema))?
            .file_type()
            .is_dir()
    {
        return Err(job_io(&schema));
    }
    let _cleanup = SocketRootCleanup(root.to_path_buf());
    let mut stream = transport
        .connect_stream(socket)
        .map_err(|_| job_io(&schema))?;
    // External effects require an explicit start byte from an accepted parent.
    // Bootstrap failure can therefore safely kill this still-childless process.
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|_| job_io(&schema))?;
    let mut start = [0u8; 1];
    stream.read_exact(&mut start).map_err(|_| job_io(&schema))?;
    if start != *b"S" {
        return Err(job_io(&schema));
    }
    stream
        .set_read_timeout(Some(Duration::from_millis(POLL_INTERVAL_MS)))
        .map_err(|_| job_io(&schema))?;
    let mut monitor = stream.try_clone().map_err(|_| job_io(&schema))?;
    let stop = AtomicBool::new(false);
    let result = std::thread::scope(|scope| {
        let lifeline = scope.spawn(|| {
            let mut byte = [0u8; 1];
            while !stop.load(Ordering::Acquire) {
                match monitor.read(&mut byte) {
                    Err(error) if is_retryable_read_error(error.kind()) => {}
                    Ok(_) | Err(_) => {
                        cancellation.store(true, Ordering::Release);
                        break;
                    }
                }
            }
        });
        let result = (|| {
            let profile: P = load_job_profile(
                Path::new(profile_path),
                identity.to_str().ok_or_else(|| job_io(&schema))?,
            )?;
            let context = admit_source_context(
                &profile,
                schema.prefix,
                repository.to_str().ok_or_else(|| job_io(&schema))?,
                revision.to_str().ok_or_else(|| job_io(&schema))?,
            )?;
            run_job_inner(&profile, &context, fixture, Some(cancellation))
        })();
        stop.store(true, Ordering::Release);
        lifeline.join().map_err(|_| job_io(&schema))?;
        Ok::<_, PortFailure>(result.ok())
    })?;
    let bytes = serde_json::to_vec(&result).map_err(|_| job_io(&schema))?;
    stream.write_all(&bytes).map_err(|_| job_io(&schema))?;
    stream.shutdown_write().map_err(|_| job_io(&schema))?;
    Ok(0)
}

/// Spawn a detached supervisor process over a lifeline socket and wait for its
/// bounded [`JobOutcome`].
pub fn supervised_job<P: ForgeJobProfile, T: SupervisorTransport>(
    transport: &T,
    profile: &P,
    context: &SourceContext,
    fixture: Option<&Path>,
    cancellation: &AtomicBool,
) -> PortResult<JobOutcome> {
    let schema = P::SCHEMA;
    let _ = admit_source_context(
        profile,
        schema.prefix,
        &context.repository,
        &context.revision,
    )?;
    if cancellation.load(Ordering::Acquire) {
        return Err(job_io(&schema));
    }
    let root = tempfile::Builder::new()
        .prefix(schema.lifeline_prefix)
        .tempdir()
        .map_err(|_| job_io(&schema))?;
    let profile_path = root.path().join("profile.json");
    let bytes = serde_json::to_vec(profile).map_err(|_| job_io(&schema))?;
    if bytes.len() > MAXIMUM_PROFILE_BYTES {
        return Err(job_io(&schema));
    }
    fs::write(&profile_path, &bytes).map_err(|_| job_io(&schema))?;
    let identity = blake3::hash(&bytes).to_hex().to_string();
    let socket = root.path().join("lifeline.sock");
    let listener = transport
        .bind_listener(&socket)
        .map_err(|_| job_io(&schema))?;
    let mut command = Command::new(std::env::current_exe().map_err(|_| job_io(&schema))?);
    command
        .arg("--supervise")
        .arg(profile_path)
        .arg(identity)
        .arg(&socket)
        .arg(&context.repository)
        .arg(&context.revision);
    if let Some(fixture) = fixture {
        command.arg(fixture.canonicalize().map_err(|_| job_io(&schema))?);
    }
    command
        .env_clear()
        .current_dir(root.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = transport
        .spawn_detached(&mut command)
        .map_err(|_| job_io(&schema))?;
    // No secret or external child exists before the supervisor connects. It is
    // safe to terminate a failed bootstrap directly; after connection, only the
    // lifeline may request teardown of its separately owned process groups.
    let bootstrap_deadline = Instant::now()
        .checked_add(Duration::from_secs(5))
        .ok_or_else(|| job_io(&schema))?;
    let stream = loop {
        match listener.accept_nonblocking() {
            Ok(stream) => break Ok(stream),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => break Err(job_io(&schema)),
        }
        if cancellation.load(Ordering::Acquire) || Instant::now() >= bootstrap_deadline {
            break Err(job_io(&schema));
        }
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => break Err(job_io(&schema)),
            Ok(None) => std::thread::sleep(Duration::from_millis(POLL_INTERVAL_MS)),
        }
    };
    let mut stream = match stream {
        Ok(stream) => stream,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    let result = (|| {
        stream
            .set_read_timeout(Some(Duration::from_millis(POLL_INTERVAL_MS)))
            .map_err(|_| job_io(&schema))?;
        stream.write_all(b"S").map_err(|_| job_io(&schema))?;
        let mut bytes = Vec::new();
        let mut buffer = [0u8; SOURCE_RESULT_BYTES];
        loop {
            if cancellation.load(Ordering::Acquire) {
                let _ = stream.shutdown_write();
            }
            match stream.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    if bytes
                        .len()
                        .checked_add(count)
                        .is_none_or(|total| total > SOURCE_RESULT_BYTES)
                    {
                        return Err(job_io(&schema));
                    }
                    bytes.extend_from_slice(buffer.get(..count).ok_or_else(|| job_io(&schema))?);
                }
                Err(error) if is_retryable_read_error(error.kind()) => {}
                Err(_) => return Err(job_io(&schema)),
            }
        }
        let result: Option<JobOutcome> =
            serde_json::from_slice(&bytes).map_err(|_| job_io(&schema))?;
        if cancellation.load(Ordering::Acquire) {
            return Err(job_io(&schema));
        }
        result.ok_or_else(|| source_failure(&schema))
    })();
    let _ = stream.shutdown_both();
    drop(stream);
    // The connection is closed before waiting, including every error path.
    // Thus the supervisor's monitor always has permission to cancel and reap.
    let status = child.wait().map_err(|_| job_io(&schema))?;
    if !status.success() {
        return Err(job_io(&schema));
    }
    result
}

/// Dispatch `--supervise`, `--acquire`, or top-level `--profile` / `--identity`
/// CLI modes for a forge job binary.
pub fn cli<P, T, F>(
    transport: &T,
    args: Vec<OsString>,
    allow_fixture: bool,
    cancellation: &AtomicBool,
    acquire_source: F,
) -> PortResult<i32>
where
    P: ForgeJobProfile,
    T: SupervisorTransport,
    F: FnOnce(&P, &str, &Path, Option<&Path>, Option<ResolvedSecret>) -> PortResult<ContentId>,
{
    let schema = P::SCHEMA;
    if args.first().is_some_and(|arg| arg == "--supervise") {
        return supervisor::<P, T>(transport, &args, allow_fixture, cancellation);
    }
    if args.first().is_some_and(|arg| arg == "--acquire") {
        let fixture = fixture_argument(&schema, &args, 5, allow_fixture)?;
        if args.len() != 5 && !(fixture.is_some() && args.len() == 6) {
            return Err(job_io(&schema));
        }
        let [_, profile_path, identity, root, revision, ..] = args.as_slice() else {
            return Err(job_io(&schema));
        };
        let profile: P = load_job_profile(
            Path::new(profile_path),
            identity.to_str().ok_or_else(|| job_io(&schema))?,
        )?;
        let revision = revision.to_str().ok_or_else(|| job_io(&schema))?;
        if !valid_revision(revision) {
            return Err(source_failure(&schema));
        }
        let secret = if profile.source_secret().is_some() {
            let mut bytes = Vec::new();
            std::io::stdin()
                .take(MAXIMUM_SOURCE_SECRET_READ_BYTES)
                .read_to_end(&mut bytes)
                .map_err(|_| source_failure(&schema))?;
            Some(ResolvedSecret::from_bytes_for(schema.prefix, bytes)?)
        } else {
            None
        };
        let canonical = acquire_source(&profile, revision, Path::new(root), fixture, secret)?;
        let output = serde_json::to_vec(&canonical).map_err(|_| job_io(&schema))?;
        std::io::stdout()
            .write_all(&output)
            .map_err(|_| job_io(&schema))?;
        return Ok(0);
    }
    let fixture = fixture_argument(&schema, &args, 5, allow_fixture)?;
    if args.len() != 4 && !(fixture.is_some() && args.len() == 6) {
        return Err(job_io(&schema));
    }
    let [profile_flag, profile_path, identity_flag, identity, ..] = args.as_slice() else {
        return Err(job_io(&schema));
    };
    if profile_flag != "--profile" || identity_flag != "--identity" {
        return Err(job_io(&schema));
    }
    if fixture.is_some()
        && args
            .get(4)
            .is_none_or(|argument| argument != "--fixture-source")
    {
        return Err(job_io(&schema));
    }
    let profile: P = load_job_profile(
        Path::new(profile_path),
        identity.to_str().ok_or_else(|| job_io(&schema))?,
    )?;
    let provider = std::env::var("LATTICE_SOURCE_PROVIDER").map_err(|_| source_failure(&schema))?;
    let repository =
        std::env::var("LATTICE_SOURCE_REPOSITORY").map_err(|_| source_failure(&schema))?;
    let revision = std::env::var("LATTICE_SOURCE_REVISION").map_err(|_| source_failure(&schema))?;
    let context = admit_source_context(&profile, &provider, &repository, &revision)?;
    let outcome = supervised_job(transport, &profile, &context, fixture, cancellation)?;
    Ok(match outcome.termination {
        JobTermination::Exited {
            code: Some(code),
            signal: None,
        } if (0..=255).contains(&code) => code,
        JobTermination::Exited { .. }
        | JobTermination::TimedOut
        | JobTermination::Cancelled
        | JobTermination::OutputLimitExceeded => 1,
    })
}

/// Extract an optional protocol-fixture path argument when `allow_fixture` is
/// enabled, failing closed on unexpected trailing arguments otherwise.
pub fn fixture_argument<'a>(
    schema: &JobSchema,
    args: &'a [OsString],
    index: usize,
    allow_fixture: bool,
) -> PortResult<Option<&'a Path>> {
    if allow_fixture {
        Ok(args.get(index).map(Path::new))
    } else {
        if args.len() > index {
            return Err(job_io(schema));
        }
        Ok(None)
    }
}

/// Define the forge-adapter Git source acquisition, bounded checkout
/// materialization, supervised job entry points, and signal-aware CLI runner.
///
/// The caller provides the platform-specific [`SupervisorTransport`] and
/// file-permission setter so `kiln-forge-shell` stays portable and free of
/// Unix-only imports.
#[macro_export]
macro_rules! define_forge_job_git_runtime {
    (
        schema: $schema:expr,
        profile_ty: $profile_ty:ty,
        provider_id: $provider_id:literal,
        transport: $transport:expr,
        remote_url: |$url_profile:ident| $remote_url:block,
        set_file_mode: |$mode_file:ident, $is_exec:ident| $set_mode:block $(,)?
    ) => {
        pub fn admit_job_profile(profile: &$profile_ty) -> kiln_provider_api::PortResult<()> {
            $crate::job_runtime::admit_job_profile(profile)
        }

        pub fn admit_source_context(
            profile: &$profile_ty,
            provider: &str,
            repository: &str,
            revision: &str,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::forge_adapter::SourceContext> {
            $crate::job_runtime::admit_source_context(profile, provider, repository, revision)
        }

        // The digest covers the original bounded bytes, not a JSON reserialization.
        pub fn load_job_profile(
            path: &std::path::Path,
            identity: &str,
        ) -> kiln_provider_api::PortResult<$profile_ty> {
            $crate::job_runtime::load_job_profile(path, identity)
        }

        fn job_io() -> kiln_provider_api::PortFailure {
            $crate::job_runtime::job_io(&$schema)
        }

        fn source_failure() -> kiln_provider_api::PortFailure {
            $crate::job_runtime::source_failure(&$schema)
        }

        // This child is the only network owner. Its parent can enforce a hard deadline
        // even while libgit2 is blocked in DNS, TLS, or a remote read.
        fn acquire_source(
            profile: &$profile_ty,
            revision: &str,
            root: &std::path::Path,
            fixture: Option<&std::path::Path>,
            secret: Option<$crate::ResolvedSecret>,
        ) -> kiln_provider_api::PortResult<kiln_types::ContentId> {
            let url: String = {
                let $url_profile = profile;
                $remote_url
            };
            let mut init = git2::RepositoryInitOptions::new();
            init.bare(true).external_template(false);
            let repository = git2::Repository::init_opts(root.join("objects"), &init)
                .map_err(|_| source_failure())?;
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
            let mut callbacks = git2::RemoteCallbacks::new();
            callbacks.transfer_progress(|progress| {
                progress.received_bytes() <= profile.maximum_transfer_bytes
            });
            callbacks.credentials(|requested_url, _, allowed| {
                if requested_url != url
                    || !allowed.contains(git2::CredentialType::USER_PASS_PLAINTEXT)
                {
                    return Err(git2::Error::from_str("source authentication denied"));
                }
                match secret.as_ref() {
                    Some(token) => git2::Cred::userpass_plaintext(
                        "x-access-token",
                        token
                            .as_str_for($schema.prefix)
                            .map_err(|_| git2::Error::from_str("source authentication denied"))?,
                    ),
                    None => Err(git2::Error::from_str("source authentication unavailable")),
                }
            });
            let mut options = git2::FetchOptions::new();
            options.remote_callbacks(callbacks);
            options.follow_redirects(git2::RemoteRedirect::None);
            options.download_tags(git2::AutotagOption::None);
            if fixture.is_none() {
                options.depth(1);
            }
            let fixture_url = fixture.and_then(std::path::Path::to_str);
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
            profile: &$profile_ty,
            revision: &str,
            repository: &git2::Repository,
            checkout: &std::path::Path,
        ) -> kiln_provider_api::PortResult<kiln_types::ContentId> {
            let oid = git2::Oid::from_str(revision).map_err(|_| source_failure())?;
            let commit = repository.find_commit(oid).map_err(|_| source_failure())?;
            if commit.id().to_string() != revision {
                return Err(source_failure());
            }
            let provider = kiln_types::ProviderProfileId::new($provider_id)?;
            let adapter = kiln_adapter_git::LocalGitAdapter::new(
                repository.path().to_path_buf(),
                revision.to_owned(),
                kiln_adapter_git::GitSourceProfile::pinned_local(
                    provider.clone(),
                    profile.snapshot_limits.clone(),
                ),
            )?;
            let resolution = kiln_adapter_git::resolve_and_acquire(&adapter, provider)
                .map_err(|_| source_failure())?;
            // Verify all filesystem-specific restrictions before writing any source.
            let tree = commit.tree().map_err(|_| source_failure())?;
            validate_checkout_tree(repository, &tree, 0, profile.snapshot_limits.max_path_bytes)?;
            std::fs::create_dir(checkout).map_err(|_| job_io())?;
            materialize_tree(repository, &tree, checkout)?;
            Ok(resolution.canonical_tree)
        }

        fn validate_checkout_tree(
            repository: &git2::Repository,
            tree: &git2::Tree<'_>,
            prefix_bytes: usize,
            maximum_path_bytes: usize,
        ) -> kiln_provider_api::PortResult<()> {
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
            repository: &git2::Repository,
            tree: &git2::Tree<'_>,
            destination: &std::path::Path,
        ) -> kiln_provider_api::PortResult<()> {
            use std::io::Write as _;
            for entry in tree {
                let path = destination.join(entry.name().map_err(|_| source_failure())?);
                if entry.filemode() == 0o040_000 {
                    std::fs::create_dir(&path).map_err(|_| job_io())?;
                    let child = repository
                        .find_tree(entry.id())
                        .map_err(|_| source_failure())?;
                    materialize_tree(repository, &child, &path)?;
                } else {
                    let blob = repository
                        .find_blob(entry.id())
                        .map_err(|_| source_failure())?;
                    let mut file = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&path)
                        .map_err(|_| job_io())?;
                    file.write_all(blob.content()).map_err(|_| job_io())?;
                    let is_executable = entry.filemode() == 0o100_755;
                    let mode_result: std::io::Result<()> = {
                        let $mode_file = &file;
                        let $is_exec = is_executable;
                        $set_mode
                    };
                    mode_result.map_err(|_| job_io())?;
                }
            }
            Ok(())
        }

        pub fn run_job(
            profile: &$profile_ty,
            context: &kiln_ci_core::forge_adapter::SourceContext,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::forge_adapter::JobOutcome> {
            $crate::job_runtime::supervised_job(
                &$transport,
                profile,
                context,
                None,
                &std::sync::atomic::AtomicBool::new(false),
            )
        }

        pub fn run_job_with_cancellation(
            profile: &$profile_ty,
            context: &kiln_ci_core::forge_adapter::SourceContext,
            cancellation: &std::sync::atomic::AtomicBool,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::forge_adapter::JobOutcome> {
            $crate::job_runtime::supervised_job(&$transport, profile, context, None, cancellation)
        }

        // Fixed diagnostics only: neither Git/library errors nor process output is logged.
        pub fn cli_main() -> i32 {
            let cancellation = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut registrations = Vec::new();
            for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
                match signal_hook::flag::register(signal, cancellation.clone()) {
                    Ok(id) => registrations.push(id),
                    Err(_) => {
                        for id in registrations {
                            signal_hook::low_level::unregister(id);
                        }
                        eprintln!("{} job failed", $schema.display_name);
                        return 1;
                    }
                }
            }
            let result = $crate::job_runtime::cli(
                &$transport,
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
                    eprintln!("{} job failed", $schema.display_name);
                    1
                }
            }
        }
    };
}

/// Define a forge job profile struct with the standard bounded fields (plus
/// optional forge-specific fields) and implement [`ForgeJobProfile`].
#[macro_export]
macro_rules! define_forge_job_profile {
    (
        schema: $schema:expr,
        $(extra_fields: { $( $(#[$extra_meta:meta])* pub $extra_name:ident : $extra_ty:ty ),* $(,)? },)?
        $(admit_extra: |$self_var:ident| $extra:block,)?
    ) => {
        #[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct JobProfile {
            pub schema_version: u32,
            pub owner: String,
            pub repository: String,
            $( $( $(#[$extra_meta])* pub $extra_name: $extra_ty, )* )?
            pub program_path: std::path::PathBuf,
            pub args: Vec<String>,
            pub environment: std::collections::BTreeMap<String, String>,
            pub source_secret: Option<$crate::SecretReference>,
            #[serde(deserialize_with = "kiln_ci_core::forge_adapter::deserialize_snapshot_limits")]
            pub snapshot_limits: kiln_ci_core::source::GitSnapshotLimits,
            pub maximum_transfer_bytes: usize,
            pub acquisition_timeout_ms: u64,
            pub command_timeout_ms: u64,
            pub maximum_output_bytes: usize,
            pub teardown_grace_ms: u64,
        }

        $crate::impl_forge_job_profile!(
            JobProfile,
            schema: $schema
            $(, admit_extra: |$self_var| $extra)?
        );
    };
}

/// Define a [`SupervisorTransport`] backed by caller-supplied stream/listener
/// primitives and detached-spawn hook so `kiln-forge-shell` stays portable.
#[macro_export]
macro_rules! define_lifeline_transport {
    (
        transport: $transport:ident,
        stream_ty: $stream_ty:ty,
        listener_ty: $listener_ty:ty,
        bind: |$bind_path:ident| $bind_body:block,
        connect: |$conn_path:ident| $conn_body:block,
        spawn_detached: |$spawn_cmd:ident| $spawn_body:block $(,)?
    ) => {
        struct LifelineTransportStream($stream_ty);

        impl std::io::Read for LifelineTransportStream {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.0.read(buf)
            }
        }

        impl std::io::Write for LifelineTransportStream {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.write(buf)
            }

            fn flush(&mut self) -> std::io::Result<()> {
                self.0.flush()
            }
        }

        impl $crate::job_runtime::LifelineStream for LifelineTransportStream {
            fn set_read_timeout(
                &self,
                duration: Option<std::time::Duration>,
            ) -> std::io::Result<()> {
                self.0.set_read_timeout(duration)
            }

            fn try_clone(&self) -> std::io::Result<Self> {
                self.0.try_clone().map(Self)
            }

            fn shutdown_write(&self) -> std::io::Result<()> {
                self.0.shutdown(std::net::Shutdown::Write)
            }

            fn shutdown_both(&self) -> std::io::Result<()> {
                self.0.shutdown(std::net::Shutdown::Both)
            }
        }

        struct LifelineTransportListener($listener_ty);

        impl $crate::job_runtime::LifelineListener for LifelineTransportListener {
            type Stream = LifelineTransportStream;

            fn accept_nonblocking(&self) -> std::io::Result<Self::Stream> {
                self.0
                    .accept()
                    .map(|(stream, _)| LifelineTransportStream(stream))
            }
        }

        struct $transport;

        impl $crate::job_runtime::SupervisorTransport for $transport {
            type Stream = LifelineTransportStream;
            type Listener = LifelineTransportListener;

            fn bind_listener(
                &self,
                $bind_path: &std::path::Path,
            ) -> std::io::Result<Self::Listener> {
                let listener: std::io::Result<$listener_ty> = $bind_body;
                Ok(LifelineTransportListener(listener?))
            }

            fn connect_stream(
                &self,
                $conn_path: &std::path::Path,
            ) -> std::io::Result<Self::Stream> {
                let stream: std::io::Result<$stream_ty> = $conn_body;
                Ok(LifelineTransportStream(stream?))
            }

            fn spawn_detached(
                &self,
                $spawn_cmd: &mut std::process::Command,
            ) -> std::io::Result<std::process::Child> {
                $spawn_body
            }
        }
    };
}

/// Define an entire forge adapter `job` module surface (schema, `JobProfile`,
/// lifeline transport, Git source acquisition runtime, re-exports, and
/// `job_tests.rs` test hook) in one invocation.
#[macro_export]
macro_rules! define_forge_job_module {
    (
        prefix: $prefix:literal,
        display_name: $display:literal,
        forbidden_env_prefixes: $forbidden:expr,
        provider_id: $provider_id:literal,
        $(extra_fields: { $( $(#[$extra_meta:meta])* pub $extra_name:ident : $extra_ty:ty ),* $(,)? },)?
        $(admit_extra: |$self_var:ident| $extra:block,)?
        stream_ty: $stream_ty:ty,
        listener_ty: $listener_ty:ty,
        bind: |$bind_path:ident| $bind_body:block,
        connect: |$conn_path:ident| $conn_body:block,
        spawn_detached: |$spawn_cmd:ident| $spawn_body:block,
        remote_url: |$url_profile:ident| $remote_url:block,
        set_file_mode: |$mode_file:ident, $is_exec:ident| $set_mode:block $(,)?
    ) => {
        pub use kiln_ci_core::forge_adapter::{
            JOB_SCHEMA_VERSION, JobOutcome, JobTermination, SourceContext,
        };
        pub use $crate::job_runtime::MAXIMUM_PROFILE_BYTES;
        #[cfg(test)]
        use std::collections::BTreeMap;
        #[cfg(test)]
        use std::path::PathBuf;
        #[cfg(test)]
        use kiln_ci_core::source::GitSnapshotLimits;
        #[cfg(test)]
        use $crate::job_runtime::execute_command;

        const JOB_SCHEMA: $crate::job_runtime::JobSchema = $crate::job_schema!(
            prefix: $prefix,
            display_name: $display,
            forbidden_env_prefixes: $forbidden,
        );

        $crate::define_forge_job_profile!(
            schema: JOB_SCHEMA,
            $(extra_fields: { $( $(#[$extra_meta])* pub $extra_name : $extra_ty ),* },)?
            $(admit_extra: |$self_var| $extra,)?
        );

        $crate::define_lifeline_transport!(
            transport: LifelineTransport,
            stream_ty: $stream_ty,
            listener_ty: $listener_ty,
            bind: |$bind_path| $bind_body,
            connect: |$conn_path| $conn_body,
            spawn_detached: |$spawn_cmd| $spawn_body,
        );

        $crate::define_forge_job_git_runtime!(
            schema: JOB_SCHEMA,
            profile_ty: JobProfile,
            provider_id: $provider_id,
            transport: LifelineTransport,
            remote_url: |$url_profile| $remote_url,
            set_file_mode: |$mode_file, $is_exec| $set_mode,
        );

        #[cfg(test)]
        #[path = "job_tests.rs"]
        mod tests;
    };
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};

    use super::*;

    const TEST_JOB_SCHEMA: JobSchema = crate::job_schema!(
        prefix: "testforge",
        display_name: "TestForge",
        forbidden_env_prefixes: &["TESTFORGE_"],
    );

    #[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
    struct TestProfile {
        schema_version: u32,
        owner: String,
        repository: String,
        program_path: PathBuf,
        args: Vec<String>,
        environment: BTreeMap<String, String>,
        source_secret: Option<SecretReference>,
        snapshot_limits: GitSnapshotLimits,
        maximum_transfer_bytes: usize,
        acquisition_timeout_ms: u64,
        command_timeout_ms: u64,
        maximum_output_bytes: usize,
        teardown_grace_ms: u64,
    }

    impl ForgeJobProfile for TestProfile {
        const SCHEMA: JobSchema = TEST_JOB_SCHEMA;

        fn schema_version(&self) -> u32 {
            self.schema_version
        }
        fn owner(&self) -> &str {
            &self.owner
        }
        fn repository(&self) -> &str {
            &self.repository
        }
        fn program_path(&self) -> &Path {
            &self.program_path
        }
        fn args(&self) -> &[String] {
            &self.args
        }
        fn environment(&self) -> &BTreeMap<String, String> {
            &self.environment
        }
        fn source_secret(&self) -> Option<&SecretReference> {
            self.source_secret.as_ref()
        }
        fn snapshot_limits(&self) -> &GitSnapshotLimits {
            &self.snapshot_limits
        }
        fn maximum_transfer_bytes(&self) -> usize {
            self.maximum_transfer_bytes
        }
        fn acquisition_timeout_ms(&self) -> u64 {
            self.acquisition_timeout_ms
        }
        fn command_timeout_ms(&self) -> u64 {
            self.command_timeout_ms
        }
        fn maximum_output_bytes(&self) -> usize {
            self.maximum_output_bytes
        }
        fn teardown_grace_ms(&self) -> u64 {
            self.teardown_grace_ms
        }
    }

    fn sample_profile() -> TestProfile {
        TestProfile {
            schema_version: JOB_SCHEMA_VERSION,
            owner: "example".to_owned(),
            repository: "project".to_owned(),
            program_path: PathBuf::from("/usr/bin/env"),
            args: vec!["--version".to_owned()],
            environment: BTreeMap::from([("CI".to_owned(), "true".to_owned())]),
            source_secret: None,
            snapshot_limits: GitSnapshotLimits {
                max_entries: 32,
                max_path_bytes: 256,
                max_file_bytes: 4096,
                max_total_bytes: 8192,
            },
            maximum_transfer_bytes: 1_048_576,
            acquisition_timeout_ms: 5000,
            command_timeout_ms: 2000,
            maximum_output_bytes: 1024,
            teardown_grace_ms: 1000,
        }
    }

    #[test]
    fn admission_and_identity_bound_loading_fail_closed() {
        let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let profile = sample_profile();
        let revision = "1234567890abcdef1234567890abcdef12345678";
        assert!(admit_source_context(&profile, "testforge", "example/project", revision).is_ok());
        assert!(admit_source_context(&profile, "other", "example/project", revision).is_err());
        assert!(admit_source_context(&profile, "testforge", "other/project", revision).is_err());
        assert!(
            admit_source_context(&profile, "testforge", "example/project", &"0".repeat(40))
                .is_err()
        );

        let path = root.path().join("profile.json");
        let bytes = serde_json::to_vec(&profile).unwrap_or_else(|_| unreachable!());
        let identity = blake3::hash(&bytes).to_hex().to_string();
        fs::write(&path, &bytes).unwrap_or_else(|_| unreachable!());
        let loaded: TestProfile =
            load_job_profile(&path, &identity).unwrap_or_else(|_| unreachable!());
        assert_eq!(loaded, profile);

        fs::write(&path, [bytes.as_slice(), b"\n"].concat()).unwrap_or_else(|_| unreachable!());
        assert!(load_job_profile::<TestProfile>(&path, &identity).is_err());

        let mut forbidden = profile.clone();
        forbidden
            .environment
            .insert("TESTFORGE_API".to_owned(), "1".to_owned());
        assert!(admit_job_profile(&forbidden).is_err());
        assert!(!valid_environment_name(&TEST_JOB_SCHEMA, "MY_SECRET_VAR"));
        assert!(!valid_component(".."));
        assert!(fixture_argument(&TEST_JOB_SCHEMA, &[OsString::from("a")], 0, false).is_err());
        assert_eq!(
            fixture_argument(&TEST_JOB_SCHEMA, &[OsString::from("a")], 0, true).ok(),
            Some(Some(Path::new("a")))
        );
    }
}
