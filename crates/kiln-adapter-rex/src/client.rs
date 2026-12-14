//! Thin imperative shell driving the pinned `rex` (by Superlogical) CLI via `bounded-exec`.
//!
//! Completely independent of Herdr / Herdr Core (`kiln-adapter-herdr`). Every
//! invocation runs with a cleared environment plus explicit `HOME`/`PATH`/`XDG_*`
//! variables, a hard deadline, and a bounded output cap.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use bounded_exec::{
    CommandSpec, Completion, Disposition, EnvironmentMode, ExecutionLimits, Input, Operation,
    OutcomePolicy, RunError, RunRequest, TerminationScope, run,
};

use crate::protocol::{
    MAX_REX_ENRICHED_BLOCKS, MAX_REX_PANES, RexPane, RexPaneSize, RexServerStatus,
    base_pane_from_block, decode_pane_size, decode_rex_server_status, decode_rex_sessions,
    decode_rex_terminal_blocks, enrich_from_ports, enrich_from_process, enrich_from_program_status,
    enrich_from_pwd, enrich_from_resume_records, enrich_from_title, is_rex_block_id,
    is_valid_rex_server, rex_block_call_args, rex_capture_args, rex_close_block_args,
    rex_global_args, rex_interrupt_args, rex_list_blocks_args, rex_ls_sessions_args, rex_send_args,
    rex_send_keys_args, rex_server_status_args, rex_stream_args, validate_rex_keys,
    validate_rex_text,
};

/// Default timeout for a single `rex` command in milliseconds.
pub const DEFAULT_REX_TIMEOUT_MS: u64 = 5_000;
/// Default maximum stdout/stderr bytes retained per `rex` command.
pub const DEFAULT_REX_MAX_OUTPUT_BYTES: usize = 2 * 1_024 * 1_024;
const STDIN_MAX_BYTES: usize = 1;
const POLL_INTERVAL_MS: u64 = 10;
const TEARDOWN_TIMEOUT_MS: u64 = 500;
const MAX_DETAIL_BYTES: usize = 192;

/// Failure classification matching Kiln's provider-neutral failure taxonomy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RexFailureClass {
    /// Rex server is stopped, unreachable, or executable missing.
    Unavailable,
    /// Invalid block ID, invalid arguments, or server refused request.
    Rejected,
    /// Timeout or ambiguous failure after mutation may have applied.
    Unknown,
}

/// Structured failure returned by [`RexClient`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RexFailure {
    pub class: RexFailureClass,
    pub detail: String,
}

impl RexFailure {
    #[must_use]
    pub fn unavailable(detail: impl Into<String>) -> Self {
        Self {
            class: RexFailureClass::Unavailable,
            detail: detail.into(),
        }
    }

    #[must_use]
    pub fn rejected(detail: impl Into<String>) -> Self {
        Self {
            class: RexFailureClass::Rejected,
            detail: detail.into(),
        }
    }

    #[must_use]
    pub fn unknown(detail: impl Into<String>) -> Self {
        Self {
            class: RexFailureClass::Unknown,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for RexFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for RexFailure {}

/// Subprocess specification for streaming live output from one Rex block.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RexStreamSpec {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// One fleet host routed to either the local Rex server (`server = None`) or a
/// remote Rex host label/address (`server = Some(...)`, passed via `rex -S`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RexHost {
    pub label: String,
    pub server: Option<String>,
}

/// Configuration for [`RexClient`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RexServerConfig {
    pub executable: PathBuf,
    pub environment: Vec<(String, String)>,
    pub timeout_ms: u64,
    pub max_output_bytes: usize,
    pub hosts: Vec<RexHost>,
}

impl RexServerConfig {
    /// Build a minimal local-host configuration for `rex` executable and host label.
    #[must_use]
    pub fn local(executable: PathBuf, host_label: String, env: Vec<(String, String)>) -> Self {
        Self {
            executable,
            environment: env,
            timeout_ms: DEFAULT_REX_TIMEOUT_MS,
            max_output_bytes: DEFAULT_REX_MAX_OUTPUT_BYTES,
            hosts: vec![RexHost {
                label: host_label,
                server: None,
            }],
        }
    }

    /// Validate executable path, bounds, and host server specs without spawning.
    ///
    /// # Errors
    /// Returns a diagnostic describing the first invalid field.
    pub fn validate(&self) -> Result<(), String> {
        if !self.executable.is_absolute() {
            return Err("rex executable must be an absolute path".to_owned());
        }
        if self.timeout_ms == 0 || self.max_output_bytes == 0 {
            return Err("rex timeout and output limits must be positive".to_owned());
        }
        for host in &self.hosts {
            if host.label.trim().is_empty() {
                return Err("rex host label must not be empty".to_owned());
            }
            if let Some(ref srv) = host.server
                && !is_valid_rex_server(srv)
            {
                return Err(format!("invalid rex server address `{srv}`"));
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn host(&self, label: &str) -> Option<&RexHost> {
        self.hosts.iter().find(|h| h.label == label)
    }
}

/// Bounded CLI client for Rex (by Superlogical).
#[derive(Clone, Debug)]
pub struct RexClient {
    config: RexServerConfig,
    working_dir: PathBuf,
}

impl RexClient {
    /// Construct a validated [`RexClient`].
    ///
    /// # Errors
    /// Returns a diagnostic when `config` fails validation.
    pub fn new(config: RexServerConfig) -> Result<Self, String> {
        config.validate()?;
        Ok(Self {
            config,
            working_dir: PathBuf::from("/"),
        })
    }

    /// Discover a local `rex` binary from standard NixOS / PATH locations when present.
    #[must_use]
    pub fn discover_local(host_label: &str, env: Vec<(String, String)>) -> Option<Self> {
        let candidates = [
            Path::new("/run/current-system/sw/bin/rex"),
            Path::new("/usr/local/bin/rex"),
            Path::new("/usr/bin/rex"),
        ];
        let executable = candidates.into_iter().find(|p| p.is_file())?.to_path_buf();
        Self::new(RexServerConfig::local(
            executable,
            host_label.to_owned(),
            env,
        ))
        .ok()
    }

    #[must_use]
    pub const fn config(&self) -> &RexServerConfig {
        &self.config
    }

    #[must_use]
    pub fn has_host(&self, host: &str) -> bool {
        self.config.host(host).is_some()
    }

    fn resolve_host(&self, host: &str) -> Result<&RexHost, RexFailure> {
        self.config
            .host(host)
            .ok_or_else(|| RexFailure::rejected(format!("host `{host}` is not configured for Rex")))
    }

    fn execute(
        &self,
        host: &RexHost,
        subargs: &[String],
        is_mutation: bool,
    ) -> Result<Vec<u8>, RexFailure> {
        let mut argv: Vec<OsString> = rex_global_args(host.server.as_deref())
            .into_iter()
            .map(OsString::from)
            .collect();
        argv.extend(subargs.iter().map(OsString::from));

        let policy = OutcomePolicy::new(vec![0], true, false)
            .map_err(|_| RexFailure::unavailable("rex execution policy is invalid"))?;
        let request = RunRequest {
            command: CommandSpec {
                program: self.config.executable.clone(),
                args: argv,
                current_dir: self.working_dir.clone(),
                environment_mode: EnvironmentMode::Clear,
                environment: self
                    .config
                    .environment
                    .iter()
                    .map(|(k, v)| (OsString::from(k), OsString::from(v)))
                    .collect(),
                input: Input::Null,
            },
            limits: ExecutionLimits {
                timeout_ms: self.config.timeout_ms,
                stdin_max_bytes: STDIN_MAX_BYTES,
                stdout_max_bytes: self.config.max_output_bytes,
                stderr_max_bytes: self.config.max_output_bytes,
                poll_interval_ms: POLL_INTERVAL_MS,
                teardown_timeout_ms: TEARDOWN_TIMEOUT_MS,
            },
            termination_scope: TerminationScope::ProcessGroup,
            outcome_policy: policy,
        };
        match run(request) {
            Ok(output) if output.disposition == Disposition::Succeeded => Ok(output.stdout.bytes),
            Ok(output) => Err(classify_failure(&output, is_mutation)),
            Err(RunError::Io {
                operation: Operation::Spawn,
                ..
            }) => Err(RexFailure::unavailable("failed to spawn rex executable")),
            Err(err) => Err(RexFailure::unavailable(format!(
                "rex execution error: {err}"
            ))),
        }
    }

    /// Query `rex server status` on `host`.
    ///
    /// # Errors
    /// Returns `Unavailable` when the Rex server is stopped or unreachable.
    pub fn server_status(&self, host: &str) -> Result<RexServerStatus, RexFailure> {
        let target = self.resolve_host(host)?;
        let out = self.execute(target, &rex_server_status_args(), false)?;
        decode_rex_server_status(&out).map_err(RexFailure::rejected)
    }

    /// List and enrich all live terminal blocks across all Rex sessions on `host`.
    ///
    /// # Errors
    /// Returns `Unavailable` when the Rex server is stopped or unreachable.
    pub fn list_panes(&self, host: &str) -> Result<Vec<RexPane>, RexFailure> {
        let target = self.resolve_host(host)?;
        let ls_out = self.execute(target, &rex_ls_sessions_args(), false)?;
        let sessions = decode_rex_sessions(&ls_out).map_err(RexFailure::rejected)?;
        let mut panes = Vec::new();
        let mut enriched = 0usize;
        for session in &sessions {
            let Ok(blk_out) =
                self.execute(target, &rex_list_blocks_args(&session.session_id), false)
            else {
                continue;
            };
            let Ok(blocks) = decode_rex_terminal_blocks(&blk_out) else {
                continue;
            };
            for block in &blocks {
                if panes.len() >= MAX_REX_PANES {
                    return Ok(panes);
                }
                let mut pane = base_pane_from_block(session, block);
                if enriched < MAX_REX_ENRICHED_BLOCKS {
                    self.enrich_block(target, &session.session_id, &mut pane);
                    enriched += 1;
                }
                panes.push(pane);
            }
        }
        Ok(panes)
    }

    fn enrich_block(&self, host: &RexHost, session_id: &str, pane: &mut RexPane) {
        let block_id = pane.block_id.clone();
        let call = |method: &str| {
            self.execute(
                host,
                &rex_block_call_args(Some(session_id), &block_id, method),
                false,
            )
            .ok()
        };
        if let Some(out) = call("com.superlogical.terminal.program_status") {
            enrich_from_program_status(pane, &out);
        }
        if let Some(out) = call("com.superlogical.terminal.process") {
            enrich_from_process(pane, &out);
        }
        if let Some(out) = call("com.superlogical.terminal.ports") {
            enrich_from_ports(pane, &out);
        }
        if let Some(out) = call("com.superlogical.terminal.program_resume_records") {
            enrich_from_resume_records(pane, &out);
        }
        if pane.cwd.is_none()
            && let Some(out) = call("com.superlogical.terminal.pwd")
        {
            enrich_from_pwd(pane, &out);
        }
        if pane.title_stripped.is_none()
            && let Some(out) = call("com.superlogical.terminal.title")
        {
            enrich_from_title(pane, &out);
        }
    }

    fn observed_block(
        &self,
        host: &str,
        block_id: &str,
    ) -> Result<(&RexHost, RexPane), RexFailure> {
        if !is_rex_block_id(block_id) {
            return Err(RexFailure::rejected("invalid Rex block ID"));
        }
        let target = self.resolve_host(host)?;
        let pane = self
            .list_panes(host)?
            .into_iter()
            .find(|p| p.block_id == block_id)
            .ok_or_else(|| {
                RexFailure::rejected("Rex block is not in this host's live inventory")
            })?;
        Ok((target, pane))
    }

    /// Capture plain unwrapped text from an observed Rex block.
    ///
    /// # Errors
    /// Refuses invalid or unobserved block IDs.
    pub fn read_observed_block(
        &self,
        host: &str,
        block_id: &str,
    ) -> Result<(RexPane, String), RexFailure> {
        let (target, pane) = self.observed_block(host, block_id)?;
        let out = self.execute(target, &rex_capture_args(&pane.block_id, false), false)?;
        Ok((pane, String::from_utf8_lossy(&out).into_owned()))
    }

    /// Capture VT ANSI screen + viewport dimensions from an observed Rex block.
    ///
    /// # Errors
    /// Refuses invalid or unobserved block IDs.
    pub fn read_observed_block_ansi(
        &self,
        host: &str,
        block_id: &str,
    ) -> Result<(RexPane, Option<RexPaneSize>, String), RexFailure> {
        let (target, pane) = self.observed_block(host, block_id)?;
        let size = self
            .execute(
                target,
                &rex_block_call_args(None, &pane.block_id, "com.superlogical.terminal.size"),
                false,
            )
            .ok()
            .and_then(|out| decode_pane_size(&out));
        let out = self.execute(target, &rex_capture_args(&pane.block_id, true), false)?;
        Ok((pane, size, String::from_utf8_lossy(&out).into_owned()))
    }

    /// Send literal text into an observed Rex block.
    ///
    /// # Errors
    /// Refuses invalid text or unobserved block IDs.
    pub fn send_block_text(
        &self,
        host: &str,
        block_id: &str,
        text: &str,
    ) -> Result<(), RexFailure> {
        validate_rex_text(text).map_err(RexFailure::rejected)?;
        let (target, pane) = self.observed_block(host, block_id)?;
        let _ = self.execute(target, &rex_send_args(&pane.block_id, text), true)?;
        Ok(())
    }

    /// Send validated key tokens into an observed Rex block.
    ///
    /// # Errors
    /// Refuses invalid key tokens or unobserved block IDs.
    pub fn send_block_keys(
        &self,
        host: &str,
        block_id: &str,
        keys: &[String],
    ) -> Result<(), RexFailure> {
        validate_rex_keys(keys).map_err(RexFailure::rejected)?;
        let (target, pane) = self.observed_block(host, block_id)?;
        let _ = self.execute(target, &rex_send_keys_args(&pane.block_id, keys), true)?;
        Ok(())
    }

    fn run_block_command(
        &self,
        host: &str,
        block_id: &str,
        build_args: fn(&str) -> Vec<String>,
    ) -> Result<(), RexFailure> {
        let (target, pane) = self.observed_block(host, block_id)?;
        let _ = self.execute(target, &build_args(&pane.block_id), true)?;
        Ok(())
    }

    /// Send `ctrl+c` interrupt to an observed Rex block.
    ///
    /// # Errors
    /// Refuses invalid or unobserved block IDs.
    pub fn interrupt_block(&self, host: &str, block_id: &str) -> Result<(), RexFailure> {
        self.run_block_command(host, block_id, rex_interrupt_args)
    }

    /// Close an observed Rex block.
    ///
    /// # Errors
    /// Refuses invalid or unobserved block IDs.
    pub fn close_block(&self, host: &str, block_id: &str) -> Result<(), RexFailure> {
        self.run_block_command(host, block_id, rex_close_block_args)
    }

    /// Build a live `rex block stream` subprocess specification for `(host, block_id)`.
    ///
    /// # Errors
    /// Refuses unknown hosts or invalid block IDs.
    pub fn build_stream_spec(&self, host: &str, block_id: &str) -> Result<RexStreamSpec, String> {
        if !is_rex_block_id(block_id) {
            return Err("invalid Rex block ID".to_owned());
        }
        let target = self
            .config
            .host(host)
            .ok_or_else(|| format!("host `{host}` is not configured for Rex"))?;
        Ok(RexStreamSpec {
            executable: self.config.executable.clone(),
            args: rex_stream_args(target.server.as_deref(), block_id),
            env: self.config.environment.clone(),
        })
    }
}

fn classify_failure(output: &bounded_exec::ExecutionOutput, is_mutation: bool) -> RexFailure {
    if matches!(
        (output.completion, output.disposition),
        (Completion::TimedOut, _) | (_, Disposition::TimedOut)
    ) {
        return RexFailure::unknown("rex command exceeded its deadline");
    }
    let raw = if !output.stderr.bytes.is_empty() {
        String::from_utf8_lossy(&output.stderr.bytes)
    } else {
        String::from_utf8_lossy(&output.stdout.bytes)
    };
    let line: String = raw
        .lines()
        .next()
        .unwrap_or("rex command failed")
        .chars()
        .take(MAX_DETAIL_BYTES)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let lower = line.to_ascii_lowercase();
    if [
        "not running",
        "no server",
        "connection refused",
        "cannot connect",
        "failed to connect",
        "unreachable",
    ]
    .iter()
    .any(|m| lower.contains(m))
    {
        return if is_mutation {
            RexFailure::unknown(line)
        } else {
            RexFailure::unavailable(line)
        };
    }
    RexFailure::rejected(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rex_server_config_validates_paths_servers_and_stream_spec() {
        let bad_rel = RexServerConfig::local(
            PathBuf::from("rex"),
            "britton-desktop".to_owned(),
            Vec::new(),
        );
        assert!(bad_rel.validate().is_err());

        let mut bad_srv = RexServerConfig::local(
            PathBuf::from("/run/current-system/sw/bin/rex"),
            "aspen3".to_owned(),
            Vec::new(),
        );
        bad_srv.hosts = vec![RexHost {
            label: "aspen3".to_owned(),
            server: Some("--evil".to_owned()),
        }];
        assert!(bad_srv.validate().is_err());

        let ok_cfg = RexServerConfig {
            executable: PathBuf::from("/run/current-system/sw/bin/rex"),
            environment: vec![("HOME".to_owned(), "/home/brittonr".to_owned())],
            timeout_ms: DEFAULT_REX_TIMEOUT_MS,
            max_output_bytes: DEFAULT_REX_MAX_OUTPUT_BYTES,
            hosts: vec![RexHost {
                label: "aspen3".to_owned(),
                server: Some("aspen3".to_owned()),
            }],
        };
        let client = RexClient::new(ok_cfg).unwrap_or_else(|e| unreachable!("{e}"));
        let spec = client
            .build_stream_spec("aspen3", "block:01234567-89ab-cdef-0123-456789abcde1")
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(
            spec.args,
            vec![
                "--autostart=false",
                "-S",
                "aspen3",
                "block",
                "stream",
                "block:01234567-89ab-cdef-0123-456789abcde1"
            ]
        );
        assert!(client.build_stream_spec("aspen3", "t11").is_err());
        assert!(
            client
                .build_stream_spec("unknown", "block:01234567-89ab-cdef-0123-456789abcde1")
                .is_err()
        );
    }
}
