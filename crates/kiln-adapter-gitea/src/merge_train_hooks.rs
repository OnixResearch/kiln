//! Configurable, provider-neutral Merge Train event hook validation and dispatch.
//!
//! Pure functions validate hook definitions (identifiers, bounds, explicit argv
//! commands, HTTPS webhook origins, and header names). [`MergeTrainHookDispatcher`]
//! is a thin imperative shell that delivers serialized [`MergeTrainEvent`] JSON
//! payloads to operator-configured command or HTTPS webhook targets without
//! hardcoding any chat platform or external message format.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use kiln_provider_api::PortResult;
use kiln_review_core::merge_train::{MergeTrainEvent, MergeTrainEventKind};
use serde::{Deserialize, Serialize};

use crate::secret::ResolvedSecret;
use crate::status::{BoundedGiteaResolver, error_chain_timeout};
use crate::url::admit_https_origin;
use crate::{domain, infrastructure};

/// Maximum number of hooks permitted in one dispatcher configuration.
pub const MAX_MERGE_TRAIN_HOOKS: usize = 16;
/// Default per-hook execution or HTTP delivery timeout in milliseconds.
pub const DEFAULT_HOOK_TIMEOUT_MS: u64 = 10_000;
/// Maximum allowed per-hook timeout in milliseconds.
pub const MAX_HOOK_TIMEOUT_MS: u64 = 60_000;
/// Maximum number of arguments permitted for a command hook.
pub const MAX_HOOK_ARGS: usize = 32;
/// Maximum number of stderr bytes captured from a failing command hook.
pub const MAX_HOOK_STDERR_BYTES: usize = 4_096;
/// Maximum UTF-8 byte length for a hook identifier.
pub const MAX_HOOK_ID_BYTES: usize = 64;
/// Maximum UTF-8 byte length for a single command hook argument.
pub const MAX_HOOK_ARG_BYTES: usize = 4_096;
/// Maximum UTF-8 byte length for a webhook secret header name.
pub const MAX_HOOK_HEADER_NAME_BYTES: usize = 128;
/// Maximum response bytes drained from a webhook target.
pub const MAX_WEBHOOK_RESPONSE_BYTES: usize = 16 * 1024;

/// Environment variable set to the matching hook identifier for command hooks.
pub const ENV_HOOK_ID: &str = "KILN_MERGE_TRAIN_HOOK_ID";
/// Environment variable set to the event kind (`snake_case`) for command hooks.
pub const ENV_EVENT_KIND: &str = "KILN_MERGE_TRAIN_EVENT_KIND";
/// Environment variable set to the `"owner/repo"` repository slug for command hooks.
pub const ENV_REPO: &str = "KILN_MERGE_TRAIN_REPO";
/// Environment variable set to the merge-train target branch for command hooks.
pub const ENV_TARGET: &str = "KILN_MERGE_TRAIN_TARGET";

const HOOK_POLL_INTERVAL_MS: u64 = 10;
const STDERR_READ_CHUNK_BYTES: usize = 1024;
const FORBIDDEN_SECRET_HEADERS: [&str; 6] = [
    "connection",
    "content-length",
    "content-type",
    "host",
    "transfer-encoding",
    "user-agent",
];

const fn default_hook_timeout_ms() -> u64 {
    DEFAULT_HOOK_TIMEOUT_MS
}

/// Failure handling policy for a single merge-train event hook.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookFailureMode {
    /// Record delivery failure in [`HookDeliveryReport`] and continue.
    #[default]
    BestEffort,
    /// Abort event delivery with an infrastructure error if this hook fails.
    FailClosed,
}

/// Configured delivery target for a merge-train event hook.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HookTargetConfig {
    /// Explicit `argv` process execution (never invoked through a shell).
    Command {
        program: PathBuf,
        #[serde(default)]
        args: Vec<String>,
    },
    /// HTTPS POST target receiving the JSON-serialized [`MergeTrainEvent`].
    Webhook {
        url: String,
        #[serde(default)]
        secret_header: Option<String>,
    },
}

/// Declarative operator configuration for one merge-train event hook.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeTrainHookConfig {
    pub id: String,
    /// Event kinds that trigger this hook; empty means wildcard (all events).
    #[serde(default)]
    pub events: BTreeSet<MergeTrainEventKind>,
    pub target: HookTargetConfig,
    #[serde(default = "default_hook_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub failure_mode: HookFailureMode,
}

impl MergeTrainHookConfig {
    /// Returns `true` when this hook subscribes to `kind` (empty set = wildcard).
    #[must_use]
    pub fn matches(&self, kind: MergeTrainEventKind) -> bool {
        self.events.is_empty() || self.events.contains(&kind)
    }
}

/// Outcome of delivering one event to one matching hook.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum HookDeliveryStatus {
    Delivered,
    Failed { reason: String },
}

/// Structured delivery report emitted for each matching hook invocation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HookDeliveryReport {
    pub hook_id: String,
    pub event_kind: MergeTrainEventKind,
    pub status: HookDeliveryStatus,
}

/// Pluggable merge-train event sink used by the imperative driver.
pub trait MergeTrainHookSink: Send + Sync + std::fmt::Debug {
    /// Deliver one provider-neutral [`MergeTrainEvent`] to all matching hooks.
    fn deliver(&self, event: &MergeTrainEvent) -> PortResult<Vec<HookDeliveryReport>>;
}

/// Pure validation of a single [`MergeTrainHookConfig`].
pub fn admit_hook_config(config: &MergeTrainHookConfig) -> PortResult<()> {
    admit_hook_id(&config.id)?;
    if !(1..=MAX_HOOK_TIMEOUT_MS).contains(&config.timeout_ms) {
        return Err(domain(
            "merge_train_hook_timeout",
            "hooks.timeout_ms",
            "Merge train hook timeout must be in 1..=MAX_HOOK_TIMEOUT_MS",
        ));
    }
    match &config.target {
        HookTargetConfig::Command { program, args } => {
            admit_command_target(program, args)?;
        }
        HookTargetConfig::Webhook { url, secret_header } => {
            let _ = admit_https_origin(url, false)?;
            if let Some(header_name) = secret_header {
                admit_secret_header_name(header_name)?;
            }
        }
    }
    Ok(())
}

/// Pure validation of a slice of [`MergeTrainHookConfig`] entries.
///
/// Enforces [`MAX_MERGE_TRAIN_HOOKS`], rejects duplicate hook IDs, and validates
/// every individual hook configuration.
pub fn admit_hook_configs(configs: &[MergeTrainHookConfig]) -> PortResult<()> {
    if configs.len() > MAX_MERGE_TRAIN_HOOKS {
        return Err(domain(
            "merge_train_hooks_limit",
            "hooks",
            "Merge train hook count exceeds MAX_MERGE_TRAIN_HOOKS",
        ));
    }
    let mut seen_ids: BTreeSet<&str> = BTreeSet::new();
    for config in configs {
        admit_hook_config(config)?;
        if !seen_ids.insert(config.id.as_str()) {
            return Err(domain(
                "merge_train_hook_duplicate_id",
                "hooks.id",
                "Merge train hook identifiers must be unique",
            ));
        }
    }
    Ok(())
}

fn admit_hook_id(id: &str) -> PortResult<()> {
    let valid = !id.is_empty()
        && id.len() <= MAX_HOOK_ID_BYTES
        && !matches!(id, "." | "..")
        && !id.starts_with('-')
        && !id.ends_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if !valid {
        return Err(domain(
            "merge_train_hook_id",
            "hooks.id",
            "Merge train hook ID must be 1..=64 ASCII [A-Za-z0-9._-] characters",
        ));
    }
    Ok(())
}

fn admit_command_target(program: &Path, args: &[String]) -> PortResult<()> {
    let program_str = program.to_str().unwrap_or("");
    if program.as_os_str().is_empty()
        || program_str.is_empty()
        || program_str.bytes().any(|b| b == 0 || b.is_ascii_control())
    {
        return Err(domain(
            "merge_train_hook_program",
            "hooks.target.program",
            "Merge train command hook program must be a non-empty valid path without control characters",
        ));
    }
    if args.len() > MAX_HOOK_ARGS {
        return Err(domain(
            "merge_train_hook_args",
            "hooks.target.args",
            "Merge train command hook argument count exceeds MAX_HOOK_ARGS",
        ));
    }
    for arg in args {
        if arg.len() > MAX_HOOK_ARG_BYTES || arg.contains('\0') {
            return Err(domain(
                "merge_train_hook_args",
                "hooks.target.args",
                "Merge train command hook argument contains NUL or exceeds its byte bound",
            ));
        }
    }
    Ok(())
}

fn admit_secret_header_name(name: &str) -> PortResult<()> {
    let valid_chars = !name.is_empty()
        && name.len() <= MAX_HOOK_HEADER_NAME_BYTES
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !valid_chars
        || FORBIDDEN_SECRET_HEADERS
            .iter()
            .any(|forbidden| name.eq_ignore_ascii_case(forbidden))
    {
        return Err(domain(
            "merge_train_hook_header",
            "hooks.target.secret_header",
            "Merge train webhook secret header name is invalid or reserved",
        ));
    }
    Ok(())
}

fn admit_secret_header_value(secret: &ResolvedSecret) -> PortResult<()> {
    let bytes = secret.as_bytes();
    if bytes.is_empty() || !bytes.iter().all(|b| (0x20..=0x7e).contains(b)) {
        return Err(domain(
            "merge_train_hook_secret",
            "hooks.secret",
            "Merge train webhook secret is not valid HTTP header material",
        ));
    }
    Ok(())
}

#[cfg(any(test, feature = "protocol-fixtures", feature = "jj-fixtures"))]
fn admit_loopback_webhook_url(url: &str) -> PortResult<String> {
    let invalid = || {
        domain(
            "merge_train_hook_fixture_url",
            "hooks.target.url",
            "Fixture webhook URL must be a loopback HTTP origin",
        )
    };
    if url.is_empty()
        || url.len() > 2_048
        || url
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        || url.contains('@')
        || url.contains('?')
        || url.contains('#')
        || url.contains('\\')
    {
        return Err(invalid());
    }
    let rest = url.strip_prefix("http://").ok_or_else(invalid)?;
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, path),
        None => (rest, ""),
    };
    let (host, port) = authority.rsplit_once(':').ok_or_else(invalid)?;
    let port_num = port
        .parse::<u16>()
        .ok()
        .filter(|p| *p != 0)
        .ok_or_else(invalid)?;
    if !matches!(host, "127.0.0.1" | "[::1]") {
        return Err(invalid());
    }
    if !path.is_empty()
        && path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(invalid());
    }
    if path.is_empty() {
        Ok(format!("http://{host}:{port_num}"))
    } else {
        Ok(format!("http://{host}:{port_num}/{path}"))
    }
}

enum RuntimeHookTarget {
    Command {
        program: PathBuf,
        args: Vec<String>,
    },
    Webhook {
        url: String,
        secret_header: Option<String>,
        secret: Option<ResolvedSecret>,
        agent: ureq::Agent,
    },
}

impl std::fmt::Debug for RuntimeHookTarget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Command { program, args } => formatter
                .debug_struct("Command")
                .field("program", program)
                .field("args", args)
                .finish(),
            Self::Webhook {
                url,
                secret_header,
                secret,
                ..
            } => formatter
                .debug_struct("Webhook")
                .field("url", url)
                .field("secret_header", secret_header)
                .field("secret", &secret.as_ref().map(|_| "[REDACTED]"))
                .finish_non_exhaustive(),
        }
    }
}

#[derive(Debug)]
struct RuntimeHook {
    id: String,
    events: BTreeSet<MergeTrainEventKind>,
    timeout_ms: u64,
    failure_mode: HookFailureMode,
    target: RuntimeHookTarget,
}

impl RuntimeHook {
    fn matches(&self, kind: MergeTrainEventKind) -> bool {
        self.events.is_empty() || self.events.contains(&kind)
    }
}

/// Thin imperative dispatcher executing operator-configured command and webhook hooks.
#[derive(Debug)]
pub struct MergeTrainHookDispatcher {
    hooks: Vec<RuntimeHook>,
}

impl MergeTrainHookDispatcher {
    /// Constructs a validated dispatcher for hooks that require no webhook secrets.
    pub fn new(configs: Vec<MergeTrainHookConfig>) -> PortResult<Self> {
        Self::with_secrets(configs, BTreeMap::new())
    }

    /// Constructs a validated dispatcher with resolved secrets keyed by hook ID.
    pub fn with_secrets(
        configs: Vec<MergeTrainHookConfig>,
        secrets: BTreeMap<String, ResolvedSecret>,
    ) -> PortResult<Self> {
        Self::build(configs, secrets, BTreeMap::new())
    }

    /// Loopback HTTP test fixture constructor; unavailable in production builds.
    ///
    /// Still enforces full [`admit_hook_configs`] validation on `configs`, while
    /// allowing specific webhook hook IDs to route to loopback `http://127.0.0.1:<port>`
    /// endpoints for deterministic offline tests.
    #[cfg(any(test, feature = "protocol-fixtures", feature = "jj-fixtures"))]
    pub fn new_fixture(
        configs: Vec<MergeTrainHookConfig>,
        secrets: BTreeMap<String, ResolvedSecret>,
        loopback_overrides: BTreeMap<String, String>,
    ) -> PortResult<Self> {
        Self::build(configs, secrets, loopback_overrides)
    }

    fn build(
        configs: Vec<MergeTrainHookConfig>,
        mut secrets: BTreeMap<String, ResolvedSecret>,
        mut loopback_overrides: BTreeMap<String, String>,
    ) -> PortResult<Self> {
        admit_hook_configs(&configs)?;
        let mut hooks = Vec::with_capacity(configs.len());

        for config in configs {
            let target = match config.target {
                HookTargetConfig::Command { program, args } => {
                    if secrets.contains_key(&config.id) {
                        return Err(domain(
                            "merge_train_hook_secret_unused",
                            "hooks.secret",
                            "Command hook must not be configured with a webhook secret",
                        ));
                    }
                    if loopback_overrides.contains_key(&config.id) {
                        return Err(domain(
                            "merge_train_hook_fixture_url",
                            "hooks.target",
                            "Command hook cannot accept a loopback webhook override",
                        ));
                    }
                    RuntimeHookTarget::Command { program, args }
                }
                HookTargetConfig::Webhook { url, secret_header } => {
                    let secret = match (&secret_header, secrets.remove(&config.id)) {
                        (Some(_), Some(resolved)) => {
                            admit_secret_header_value(&resolved)?;
                            Some(resolved)
                        }
                        (Some(_), None) => {
                            return Err(domain(
                                "merge_train_hook_secret_missing",
                                "hooks.secret",
                                "Webhook hook declared secret_header without a resolved secret",
                            ));
                        }
                        (None, Some(_)) => {
                            return Err(domain(
                                "merge_train_hook_secret_unused",
                                "hooks.secret",
                                "Resolved secret provided for webhook hook without secret_header",
                            ));
                        }
                        (None, None) => None,
                    };

                    let timeout = Duration::from_millis(config.timeout_ms);
                    let (effective_url, agent) = if let Some(override_url) =
                        loopback_overrides.remove(&config.id)
                    {
                        #[cfg(any(test, feature = "protocol-fixtures", feature = "jj-fixtures"))]
                        {
                            let checked = admit_loopback_webhook_url(&override_url)?;
                            let agent = ureq::AgentBuilder::new()
                                .https_only(false)
                                .redirects(0)
                                .try_proxy_from_env(false)
                                .max_idle_connections(0)
                                .timeout_connect(timeout)
                                .timeout_read(timeout)
                                .timeout_write(timeout)
                                .timeout(timeout)
                                .build();
                            (checked, agent)
                        }
                        #[cfg(not(any(
                            test,
                            feature = "protocol-fixtures",
                            feature = "jj-fixtures"
                        )))]
                        {
                            let _ = override_url;
                            return Err(domain(
                                "merge_train_hook_fixture_url",
                                "hooks.target.url",
                                "Loopback webhook override is unavailable in production builds",
                            ));
                        }
                    } else {
                        let origin = admit_https_origin(&url, false)?;
                        let resolver = BoundedGiteaResolver::current_executable(
                            config.timeout_ms,
                            &origin.destination,
                            origin.port,
                        )?;
                        let agent = ureq::AgentBuilder::new()
                            .https_only(true)
                            .redirects(0)
                            .try_proxy_from_env(false)
                            .max_idle_connections(0)
                            .timeout_connect(timeout)
                            .timeout_read(timeout)
                            .timeout_write(timeout)
                            .timeout(timeout)
                            .resolver(move |netloc: &str| resolver.resolve(netloc))
                            .build();
                        (origin.value, agent)
                    };

                    RuntimeHookTarget::Webhook {
                        url: effective_url,
                        secret_header,
                        secret,
                        agent,
                    }
                }
            };

            hooks.push(RuntimeHook {
                id: config.id,
                events: config.events,
                timeout_ms: config.timeout_ms,
                failure_mode: config.failure_mode,
                target,
            });
        }

        if !secrets.is_empty() {
            return Err(domain(
                "merge_train_hook_secret_unused",
                "hooks.secret",
                "Resolved secret provided for an unknown merge train hook ID",
            ));
        }
        if !loopback_overrides.is_empty() {
            return Err(domain(
                "merge_train_hook_fixture_url",
                "hooks.target.url",
                "Loopback webhook override provided for an unknown merge train hook ID",
            ));
        }

        Ok(Self { hooks })
    }

    /// Number of configured hooks in this dispatcher.
    #[must_use]
    pub fn len(&self) -> usize {
        self.hooks.len()
    }

    /// Returns `true` when zero hooks are configured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }
}

impl MergeTrainHookSink for MergeTrainHookDispatcher {
    fn deliver(&self, event: &MergeTrainEvent) -> PortResult<Vec<HookDeliveryReport>> {
        let payload = serde_json::to_vec(event).map_err(|_| {
            infrastructure(
                "merge_train_hook_encode",
                "Merge train event payload could not be serialized to JSON",
            )
        })?;

        let mut reports = Vec::new();
        for hook in &self.hooks {
            if !hook.matches(event.kind) {
                continue;
            }
            let outcome = match &hook.target {
                RuntimeHookTarget::Command { program, args } => {
                    execute_command_hook(&hook.id, program, args, hook.timeout_ms, event, &payload)
                }
                RuntimeHookTarget::Webhook {
                    url,
                    secret_header,
                    secret,
                    agent,
                } => execute_webhook_hook(
                    agent,
                    url,
                    secret_header.as_deref(),
                    secret.as_ref(),
                    hook.timeout_ms,
                    &payload,
                ),
            };

            match outcome {
                Ok(()) => reports.push(HookDeliveryReport {
                    hook_id: hook.id.clone(),
                    event_kind: event.kind,
                    status: HookDeliveryStatus::Delivered,
                }),
                Err(reason) => match hook.failure_mode {
                    HookFailureMode::BestEffort => reports.push(HookDeliveryReport {
                        hook_id: hook.id.clone(),
                        event_kind: event.kind,
                        status: HookDeliveryStatus::Failed { reason },
                    }),
                    HookFailureMode::FailClosed => {
                        return Err(infrastructure(
                            "merge_train_hook_failed",
                            &format!(
                                "merge train fail-closed hook '{}' failed for event '{}': {reason}",
                                hook.id, event.kind
                            ),
                        ));
                    }
                },
            }
        }
        Ok(reports)
    }
}

fn execute_command_hook(
    hook_id: &str,
    program: &Path,
    args: &[String],
    timeout_ms: u64,
    event: &MergeTrainEvent,
    payload: &[u8],
) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(args)
        .env(ENV_HOOK_ID, hook_id)
        .env(ENV_EVENT_KIND, event.kind.as_str())
        .env(ENV_REPO, &event.repository)
        .env(ENV_TARGET, &event.target_branch)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("failed to spawn hook command: {err}"))?;

    let payload_owned = payload.to_vec();
    let stdin_writer = child.stdin.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let _ = pipe.write_all(&payload_owned);
            let _ = pipe.flush();
        })
    });

    let stderr_reader = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut captured = Vec::new();
            let mut buf = [0u8; STDERR_READ_CHUNK_BYTES];
            loop {
                match pipe.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(read_len) => {
                        let remaining = MAX_HOOK_STDERR_BYTES.saturating_sub(captured.len());
                        if remaining > 0 {
                            let take = remaining.min(read_len);
                            if let Some(chunk) = buf.get(..take) {
                                captured.extend_from_slice(chunk);
                            }
                        }
                    }
                }
            }
            captured
        })
    });

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let wait_outcome = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(Some(status)),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Ok(None);
                }
                let remaining = deadline.saturating_duration_since(now);
                std::thread::sleep(remaining.min(Duration::from_millis(HOOK_POLL_INTERVAL_MS)));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("failed waiting on hook command: {err}"));
            }
        }
    };

    match wait_outcome {
        Err(reason) => Err(reason),
        Ok(None) => Err(format!("hook command timed out after {timeout_ms}ms")),
        Ok(Some(status)) => {
            if let Some(handle) = stdin_writer {
                let _ = handle.join();
            }
            let stderr_bytes = stderr_reader
                .and_then(|handle| handle.join().ok())
                .unwrap_or_default();
            if status.success() {
                Ok(())
            } else {
                let code_desc = status
                    .code()
                    .map_or_else(|| "signal".to_owned(), |code| format!("exit code {code}"));
                let snippet = String::from_utf8_lossy(&stderr_bytes);
                let trimmed = snippet.trim();
                if trimmed.is_empty() {
                    Err(format!("hook command failed ({code_desc})"))
                } else {
                    Err(format!("hook command failed ({code_desc}): {trimmed}"))
                }
            }
        }
    }
}

fn execute_webhook_hook(
    agent: &ureq::Agent,
    url: &str,
    secret_header: Option<&str>,
    secret: Option<&ResolvedSecret>,
    timeout_ms: u64,
    payload: &[u8],
) -> Result<(), String> {
    let mut request = agent
        .post(url)
        .set("Content-Type", "application/json")
        .set("Accept", "application/json")
        .set("User-Agent", "kiln-gitea-merge-train-hook");
    if let (Some(header), Some(resolved)) = (secret_header, secret) {
        let value = resolved
            .as_str()
            .map_err(|_| "webhook secret could not be decoded as UTF-8".to_owned())?;
        request = request.set(header, value);
    }

    let response = match request.send_bytes(payload) {
        Ok(response) | Err(ureq::Error::Status(_, response)) => response,
        Err(ureq::Error::Transport(error)) => {
            if error_chain_timeout(&error) {
                return Err(format!("webhook delivery timed out after {timeout_ms}ms"));
            }
            return Err("webhook delivery transport failed".to_owned());
        }
    };

    let status = response.status();
    let mut drained = Vec::new();
    let _ = response
        .into_reader()
        .take(MAX_WEBHOOK_RESPONSE_BYTES as u64 + 1)
        .read_to_end(&mut drained);

    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(format!("webhook returned HTTP {status}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_review_core::merge_train::{BatchId, ConflictLocation};
    use std::net::TcpListener;
    use std::thread;

    const SECRET_VALUE: &str = "super-secret-hook-delivery-token";

    fn resolve_on_path(binary: &str) -> PathBuf {
        std::env::var_os("PATH")
            .and_then(|paths| {
                std::env::split_paths(&paths)
                    .map(|dir| dir.join(binary))
                    .find(|candidate| candidate.is_file())
            })
            .unwrap_or_else(|| unreachable!("test requires `{binary}` on PATH"))
    }

    fn sample_event(kind: MergeTrainEventKind) -> MergeTrainEvent {
        MergeTrainEvent::new(kind, "OnixResearch/kiln", "dev", 1_796_079_600_000)
            .with_batch_id(
                BatchId::new("mtb-00000000000000000000000000000001")
                    .unwrap_or_else(|err| unreachable!("valid batch id: {err}")),
            )
            .with_pr_numbers(vec![42])
            .with_base_sha("1111111111111111111111111111111111111111")
    }

    #[test]
    fn admit_hook_configs_accepts_valid_and_rejects_malformed_or_excessive() {
        let valid_cmd = MergeTrainHookConfig {
            id: "audit-log".to_owned(),
            events: BTreeSet::from([
                MergeTrainEventKind::LogicConflictKickback,
                MergeTrainEventKind::CulpritEjected,
            ]),
            target: HookTargetConfig::Command {
                program: PathBuf::from("/usr/bin/env"),
                args: vec!["cat".to_owned()],
            },
            timeout_ms: DEFAULT_HOOK_TIMEOUT_MS,
            failure_mode: HookFailureMode::BestEffort,
        };
        let valid_webhook = MergeTrainHookConfig {
            id: "notify_webhook.1".to_owned(),
            events: BTreeSet::new(), // wildcard
            target: HookTargetConfig::Webhook {
                url: "https://hooks.example.com/merge-train".to_owned(),
                secret_header: Some("X-Kiln-Hook-Token".to_owned()),
            },
            timeout_ms: 5_000,
            failure_mode: HookFailureMode::FailClosed,
        };
        assert!(admit_hook_configs(&[valid_cmd.clone(), valid_webhook.clone()]).is_ok());

        // Duplicate IDs rejected.
        let mut dup = valid_webhook.clone();
        dup.id = valid_cmd.id.clone();
        assert!(admit_hook_configs(&[valid_cmd.clone(), dup]).is_err());

        // Invalid IDs rejected.
        for bad_id in [
            "",
            "-leading",
            "trailing-",
            "..",
            "bad space",
            "bad/slash",
            &"a".repeat(MAX_HOOK_ID_BYTES + 1),
        ] {
            let mut bad = valid_cmd.clone();
            bad.id = bad_id.to_owned();
            assert!(admit_hook_config(&bad).is_err(), "id={bad_id}");
        }

        // Timeout 0 or > MAX_HOOK_TIMEOUT_MS rejected.
        for bad_timeout in [0, MAX_HOOK_TIMEOUT_MS + 1] {
            let mut bad = valid_cmd.clone();
            bad.timeout_ms = bad_timeout;
            assert!(admit_hook_config(&bad).is_err(), "timeout={bad_timeout}");
        }

        // Empty program or too many args rejected.
        let mut empty_prog = valid_cmd.clone();
        empty_prog.target = HookTargetConfig::Command {
            program: PathBuf::new(),
            args: Vec::new(),
        };
        assert!(admit_hook_config(&empty_prog).is_err());

        let mut too_many_args = valid_cmd.clone();
        too_many_args.target = HookTargetConfig::Command {
            program: PathBuf::from("/usr/bin/env"),
            args: vec!["x".to_owned(); MAX_HOOK_ARGS + 1],
        };
        assert!(admit_hook_config(&too_many_args).is_err());

        let mut nul_arg = valid_cmd.clone();
        nul_arg.target = HookTargetConfig::Command {
            program: PathBuf::from("/usr/bin/env"),
            args: vec!["bad\0arg".to_owned()],
        };
        assert!(admit_hook_config(&nul_arg).is_err());

        // Non-HTTPS or malformed webhook URLs rejected.
        for bad_url in [
            "http://hooks.example.com/events",
            "https://user:pass@hooks.example.com/events",
            "https://hooks.example.com/events?token=1",
            "https://hooks.example.com/events#frag",
            "not-a-url",
        ] {
            let mut bad = valid_webhook.clone();
            bad.target = HookTargetConfig::Webhook {
                url: bad_url.to_owned(),
                secret_header: None,
            };
            assert!(admit_hook_config(&bad).is_err(), "url={bad_url}");
        }

        // Invalid or reserved secret header names rejected.
        for bad_header in [
            "",
            "Bad Header",
            "X-Bad:Inject",
            "X-Bad\r\nHeader",
            "-Leading",
            "Content-Type",
            "Host",
            &"H".repeat(MAX_HOOK_HEADER_NAME_BYTES + 1),
        ] {
            let mut bad = valid_webhook.clone();
            bad.target = HookTargetConfig::Webhook {
                url: "https://hooks.example.com/events".to_owned(),
                secret_header: Some(bad_header.to_owned()),
            };
            assert!(admit_hook_config(&bad).is_err(), "header={bad_header}");
        }

        // > MAX_MERGE_TRAIN_HOOKS rejected.
        let too_many: Vec<MergeTrainHookConfig> = (0..=MAX_MERGE_TRAIN_HOOKS)
            .map(|idx| {
                let mut cfg = valid_cmd.clone();
                cfg.id = format!("hook-{idx}");
                cfg
            })
            .collect();
        assert!(admit_hook_configs(&too_many).is_err());
    }

    #[test]
    fn command_hook_delivers_json_stdin_env_vars_and_respects_event_filter() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| unreachable!("tempdir: {err}"));
        let stdin_dump = dir.path().join("event.json");
        let env_dump = dir.path().join("env.txt");
        let script_path = dir.path().join("capture-hook.sh");
        let cat_exe = resolve_on_path("cat");
        let sh_exe = resolve_on_path("sh");

        let script = format!(
            "printf '%s|%s|%s|%s' \"$KILN_MERGE_TRAIN_HOOK_ID\" \"$KILN_MERGE_TRAIN_EVENT_KIND\" \"$KILN_MERGE_TRAIN_REPO\" \"$KILN_MERGE_TRAIN_TARGET\" > \"{}\"\n\"{}\" > \"{}\"\n",
            env_dump.display(),
            cat_exe.display(),
            stdin_dump.display(),
        );
        std::fs::write(&script_path, script)
            .unwrap_or_else(|err| unreachable!("write hook script: {err}"));

        let config = MergeTrainHookConfig {
            id: "conflict-capture".to_owned(),
            events: BTreeSet::from([
                MergeTrainEventKind::LogicConflictKickback,
                MergeTrainEventKind::CulpritEjected,
            ]),
            target: HookTargetConfig::Command {
                program: sh_exe,
                args: vec![script_path.to_string_lossy().into_owned()],
            },
            timeout_ms: 5_000,
            failure_mode: HookFailureMode::FailClosed,
        };
        assert!(!config.matches(MergeTrainEventKind::Enqueued));
        assert!(!config.matches(MergeTrainEventKind::BatchLanded));
        assert!(config.matches(MergeTrainEventKind::LogicConflictKickback));
        assert!(config.matches(MergeTrainEventKind::CulpritEjected));

        let dispatcher = MergeTrainHookDispatcher::new(vec![config])
            .unwrap_or_else(|err| unreachable!("dispatcher builds: {err:?}"));

        // Non-matching events must NOT fire the command.
        let enqueued_reports = dispatcher
            .deliver(&sample_event(MergeTrainEventKind::Enqueued))
            .unwrap_or_else(|err| unreachable!("filtered deliver: {err:?}"));
        assert!(enqueued_reports.is_empty());
        let landed_reports = dispatcher
            .deliver(&sample_event(MergeTrainEventKind::BatchLanded))
            .unwrap_or_else(|err| unreachable!("filtered deliver: {err:?}"));
        assert!(landed_reports.is_empty());
        assert!(!stdin_dump.exists());
        assert!(!env_dump.exists());

        // Matching LogicConflictKickback event fires with exact file:line JSON and env vars.
        let kickback_event = sample_event(MergeTrainEventKind::LogicConflictKickback)
            .with_conflicts(vec![ConflictLocation {
                path: "src/lib.rs".to_owned(),
                line: Some(42),
            }])
            .with_details("non-mechanical conflict in src/lib.rs:42");
        let reports = dispatcher
            .deliver(&kickback_event)
            .unwrap_or_else(|err| unreachable!("matching deliver: {err:?}"));
        assert_eq!(
            reports,
            vec![HookDeliveryReport {
                hook_id: "conflict-capture".to_owned(),
                event_kind: MergeTrainEventKind::LogicConflictKickback,
                status: HookDeliveryStatus::Delivered,
            }]
        );

        let captured_env = std::fs::read_to_string(&env_dump)
            .unwrap_or_else(|err| unreachable!("read env dump: {err}"));
        assert_eq!(
            captured_env,
            "conflict-capture|logic_conflict_kickback|OnixResearch/kiln|dev"
        );
        let captured_bytes =
            std::fs::read(&stdin_dump).unwrap_or_else(|err| unreachable!("read event json: {err}"));
        let decoded: MergeTrainEvent = serde_json::from_slice(&captured_bytes)
            .unwrap_or_else(|err| unreachable!("parse event json: {err}"));
        assert_eq!(decoded, kickback_event);
    }

    #[test]
    fn command_hook_enforces_timeout_and_best_effort_vs_fail_closed() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| unreachable!("tempdir: {err}"));
        let fail_script = dir.path().join("fail-hook.sh");
        let ok_marker = dir.path().join("ok.marker");
        let ok_script = dir.path().join("ok-hook.sh");
        let sh_exe = resolve_on_path("sh");
        let sleep_exe = resolve_on_path("sleep");

        std::fs::write(&fail_script, "printf 'hook-stderr-detail\\n' >&2\nexit 7\n")
            .unwrap_or_else(|err| unreachable!("write fail script: {err}"));
        std::fs::write(
            &ok_script,
            format!("printf 'ok' > \"{}\"\n", ok_marker.display()),
        )
        .unwrap_or_else(|err| unreachable!("write ok script: {err}"));

        // BestEffort: timeout + failing script record Failed reports and allow subsequent hook to run.
        let dispatcher = MergeTrainHookDispatcher::new(vec![
            MergeTrainHookConfig {
                id: "slow-hook".to_owned(),
                events: BTreeSet::new(),
                target: HookTargetConfig::Command {
                    program: sleep_exe.clone(),
                    args: vec!["10".to_owned()],
                },
                timeout_ms: 120,
                failure_mode: HookFailureMode::BestEffort,
            },
            MergeTrainHookConfig {
                id: "failing-hook".to_owned(),
                events: BTreeSet::new(),
                target: HookTargetConfig::Command {
                    program: sh_exe.clone(),
                    args: vec![fail_script.to_string_lossy().into_owned()],
                },
                timeout_ms: 2_000,
                failure_mode: HookFailureMode::BestEffort,
            },
            MergeTrainHookConfig {
                id: "ok-hook".to_owned(),
                events: BTreeSet::new(),
                target: HookTargetConfig::Command {
                    program: sh_exe.clone(),
                    args: vec![ok_script.to_string_lossy().into_owned()],
                },
                timeout_ms: 2_000,
                failure_mode: HookFailureMode::BestEffort,
            },
        ])
        .unwrap_or_else(|err| unreachable!("dispatcher builds: {err:?}"));

        let started = Instant::now();
        let reports = dispatcher
            .deliver(&sample_event(MergeTrainEventKind::Enqueued))
            .unwrap_or_else(|err| unreachable!("best-effort delivers: {err:?}"));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "timeout must kill hanging command promptly"
        );
        assert_eq!(reports.len(), 3);
        assert!(matches!(
            reports.first(),
            Some(HookDeliveryReport {
                hook_id,
                status: HookDeliveryStatus::Failed { reason },
                ..
            }) if hook_id == "slow-hook" && reason.contains("timed out")
        ));
        assert!(matches!(
            reports.get(1),
            Some(HookDeliveryReport {
                hook_id,
                status: HookDeliveryStatus::Failed { reason },
                ..
            }) if hook_id == "failing-hook"
                && reason.contains("exit code 7")
                && reason.contains("hook-stderr-detail")
        ));
        assert_eq!(
            reports.get(2),
            Some(&HookDeliveryReport {
                hook_id: "ok-hook".to_owned(),
                event_kind: MergeTrainEventKind::Enqueued,
                status: HookDeliveryStatus::Delivered,
            })
        );
        assert!(ok_marker.exists());

        // FailClosed: failing command aborts delivery with PortFailure::Infrastructure.
        let fail_closed = MergeTrainHookDispatcher::new(vec![MergeTrainHookConfig {
            id: "strict-hook".to_owned(),
            events: BTreeSet::new(),
            target: HookTargetConfig::Command {
                program: sh_exe,
                args: vec![fail_script.to_string_lossy().into_owned()],
            },
            timeout_ms: 2_000,
            failure_mode: HookFailureMode::FailClosed,
        }])
        .unwrap_or_else(|err| unreachable!("fail-closed dispatcher builds: {err:?}"));

        let err = fail_closed
            .deliver(&sample_event(MergeTrainEventKind::BatchLanded))
            .err()
            .unwrap_or_else(|| unreachable!("fail-closed hook must return error"));
        assert!(matches!(
            err,
            kiln_provider_api::PortFailure::Infrastructure(ref f)
                if f.code == "merge_train_hook_failed"
                    && f.message.contains("strict-hook")
                    && f.message.contains("hook-stderr-detail")
        ));
    }

    #[test]
    fn webhook_hook_posts_json_with_redacted_secret_header_and_handles_failures() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .unwrap_or_else(|err| unreachable!("bind loopback listener: {err}"));
        let addr = listener
            .local_addr()
            .unwrap_or_else(|err| unreachable!("listener addr: {err}"));
        let server = thread::spawn(move || {
            let mut captured = Vec::new();
            for status_code in [202_u16, 500_u16] {
                let (mut stream, _) = listener
                    .accept()
                    .unwrap_or_else(|err| unreachable!("accept webhook request: {err}"));
                let mut raw_headers = Vec::new();
                loop {
                    let mut byte = [0u8; 1];
                    stream
                        .read_exact(&mut byte)
                        .unwrap_or_else(|err| unreachable!("read header byte: {err}"));
                    raw_headers.extend_from_slice(&byte);
                    if raw_headers.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                let headers = String::from_utf8_lossy(&raw_headers).into_owned();
                let content_len = headers
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let mut body = vec![0u8; content_len];
                stream
                    .read_exact(&mut body)
                    .unwrap_or_else(|err| unreachable!("read webhook body: {err}"));
                captured.push((headers, body));
                let reply = format!(
                    "HTTP/1.1 {status_code} Fixture\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                );
                let _ = stream.write_all(reply.as_bytes());
            }
            captured
        });

        let cfg = MergeTrainHookConfig {
            id: "event-webhook".to_owned(),
            events: BTreeSet::from([MergeTrainEventKind::BatchLanded]),
            target: HookTargetConfig::Webhook {
                url: "https://hooks.example.com/merge-train".to_owned(),
                secret_header: Some("X-Kiln-Secret".to_owned()),
            },
            timeout_ms: 2_000,
            failure_mode: HookFailureMode::BestEffort,
        };
        let mut secrets = BTreeMap::new();
        secrets.insert(
            "event-webhook".to_owned(),
            ResolvedSecret::from_bytes(SECRET_VALUE.as_bytes().to_vec())
                .unwrap_or_else(|err| unreachable!("secret: {err:?}")),
        );
        let mut overrides = BTreeMap::new();
        overrides.insert(
            "event-webhook".to_owned(),
            format!("http://{addr}/merge-train"),
        );

        let dispatcher = MergeTrainHookDispatcher::new_fixture(vec![cfg], secrets, overrides)
            .unwrap_or_else(|err| unreachable!("fixture webhook dispatcher builds: {err:?}"));

        // Debug must never reveal secret value.
        let dbg_out = format!("{dispatcher:?}");
        assert!(!dbg_out.contains(SECRET_VALUE));
        assert!(dbg_out.contains("[REDACTED]"));

        let event = sample_event(MergeTrainEventKind::BatchLanded)
            .with_landed_sha("abcdef0123456789abcdef0123456789abcdef01");
        let first_reports = dispatcher
            .deliver(&event)
            .unwrap_or_else(|err| unreachable!("first webhook deliver: {err:?}"));
        assert_eq!(
            first_reports,
            vec![HookDeliveryReport {
                hook_id: "event-webhook".to_owned(),
                event_kind: MergeTrainEventKind::BatchLanded,
                status: HookDeliveryStatus::Delivered,
            }]
        );

        // Second request receives 500 -> BestEffort records failure without leaking secret.
        let second_reports = dispatcher
            .deliver(&event)
            .unwrap_or_else(|err| unreachable!("second webhook deliver: {err:?}"));
        assert!(matches!(
            second_reports.first(),
            Some(HookDeliveryReport {
                hook_id,
                status: HookDeliveryStatus::Failed { reason },
                ..
            }) if hook_id == "event-webhook"
                && reason.contains("HTTP 500")
                && !reason.contains(SECRET_VALUE)
        ));

        let captured = server
            .join()
            .unwrap_or_else(|_| unreachable!("webhook fixture server joined"));
        assert_eq!(captured.len(), 2);
        let (headers, body) = captured
            .first()
            .unwrap_or_else(|| unreachable!("captured first request"));
        assert!(headers.starts_with("POST /merge-train HTTP/1.1\r\n"));
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("content-type: application/json")
        );
        assert!(headers.contains(&format!("X-Kiln-Secret: {SECRET_VALUE}")));
        let decoded: MergeTrainEvent = serde_json::from_slice(body)
            .unwrap_or_else(|err| unreachable!("decode posted JSON: {err}"));
        assert_eq!(decoded, event);
    }
}
