//! Pure script builders, validation, OSC 7501 encoding, and deploy receipt helpers for `onix-deploy`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::common::{
    base64_encode, expand_tilde, format_utc_iso8601, is_control_char, now_utc_secs,
    sanitize_single_line, sha256_hex, shell_join, shell_quote, shell_split,
};

pub const DEFAULT_REPO: &str = "~/git/onix-core";

/// Resolve the user's home directory from `$HOME`.
#[must_use]
pub fn resolve_home_dir() -> Option<PathBuf> {
    resolve_home_dir_from(std::env::var_os("HOME"))
}

use crate::gc_tools::util::resolve_home_dir_from;

/// Resolve the default `onix-core` repository path via `ONIX_CORE_DIR`,
/// `ONIX_CORE_REPO`, and `$HOME`-relative discovery (`$HOME/git/onix-core`).
#[must_use]
pub fn resolve_default_repo() -> PathBuf {
    resolve_default_repo_with(|key| std::env::var_os(key))
}

fn resolve_default_repo_with<F>(get_env: F) -> PathBuf
where
    F: Fn(&str) -> Option<std::ffi::OsString>,
{
    if let Some(dir) = get_env("ONIX_CORE_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(repo) = get_env("ONIX_CORE_REPO").filter(|v| !v.is_empty()) {
        return PathBuf::from(repo);
    }
    if let Some(home) = resolve_home_dir_from(get_env("HOME")) {
        return home.join("git").join("onix-core");
    }
    PathBuf::from(DEFAULT_REPO)
}
pub const DEFAULT_CLAIMS_URL: &str = "http://127.0.0.1:8096";
pub const DEFAULT_LEASE_MINUTES: i64 = 30;
pub const MIN_LEASE_MINUTES: i64 = 1;
pub const MAX_LEASE_MINUTES: i64 = 30;
pub const MAX_AGENT_FIELD_BYTES: usize = 64;
pub const MAX_PURPOSE_BYTES: usize = 256;
pub const MAX_RELEASE_NOTE_BYTES: usize = 256;
pub const HTTP_TIMEOUT_SECS: u64 = 15;
pub const RENEW_INTERVAL_DIVISOR: f64 = 3.0;
pub const UNREACHABLE_RETRY_SECS: f64 = 10.0;

pub const OSC_7501_APP: &str = "onix-deploy";
pub const OSC_7501_MAX_BYTES: usize = 4096;
pub const OSC_7501_MAX_MSG_DECODED: usize = 2048;

pub const SWITCH_PARTIAL_FAILURE_EXIT_CODE: i32 = 4;
pub const CRITICAL_UNIT_PREFIXES: &[&str] = &["kiln2", "kiln-", "mantle-"];
/// Critical long-lived units whose live process binary (`/proc/$MAINPID/exe`)
/// is verified against systemd's configured `ExecStart` after switch.
pub const LIVE_BINARY_IDENTITY_UNITS: &[&str] = &[
    "kiln2.service",
    "aspen-vault.service",
    "onix-creds-agent.service",
];
pub const LIVE_BINARY_RESTART_TIMEOUT_SECS: u64 = 30;
pub const DEPLOY_RECEIPT_SCHEMA: &str = "kiln.deploy-receipt.v1";
pub const DEFAULT_RECEIPT_DIR: &str = "~/.local/state/kiln-deploy/receipts";
pub const DEFAULT_ROLLBACK_TIMER_SECS: u64 = 180;
pub const MIN_ROLLBACK_TIMER_SECS: u64 = 10;
pub const MAX_ROLLBACK_TIMER_SECS: u64 = 3600;
pub const DEPLOY_STATE_DIR: &str = "/run/onix-deploy";
pub const DEFAULT_CURRENT_SYSTEM: &str = "/run/current-system";
/// Critical session/transport units checked by the pre-switch suicide lint:
/// `(relative_path_under_system, allow_stop_if_changed_false)`.
pub const SESSION_TRANSPORT_UNITS: &[(&str, bool)] = &[
    ("etc/systemd/user/rex.service", false),
    ("etc/systemd/system/sshd.service", true),
    ("etc/systemd/system/tailscaled.service", true),
];
const SWITCH_FAILED_WARNING_PREFIX: &str = "warning: the following units failed:";

/// Classification for operational deploy errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeployErrorKind {
    Operational,
    ClaimConflict,
    ClaimTransient,
}

/// Expected operational failure with an explicit CLI exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployError {
    pub message: String,
    pub exit_code: i32,
    pub kind: DeployErrorKind,
}

impl DeployError {
    #[must_use]
    pub fn new(message: impl Into<String>, exit_code: i32) -> Self {
        Self {
            message: message.into(),
            exit_code,
            kind: DeployErrorKind::Operational,
        }
    }

    #[must_use]
    pub fn conflict(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: 1,
            kind: DeployErrorKind::ClaimConflict,
        }
    }

    #[must_use]
    pub fn transient(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: 1,
            kind: DeployErrorKind::ClaimTransient,
        }
    }
}

impl std::fmt::Display for DeployError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Encode an OSC 7501 Program Status sequence matching `kiln-ui-core`.
pub fn encode_osc7501(state: &str, msg: Option<&str>, app: &str) -> Result<String, String> {
    if !matches!(
        state,
        "idle" | "working" | "done" | "blocked" | "error" | "clear"
    ) {
        return Err(format!("invalid OSC 7501 state: {state:?}"));
    }
    let mut pairs = vec![format!("state={state}"), format!("app={app}")];
    if let Some(raw_msg) = msg {
        let clean = sanitize_single_line(raw_msg, OSC_7501_MAX_MSG_DECODED);
        if !clean.is_empty() {
            let encoded = base64_encode(clean.as_bytes());
            pairs.push(format!("msg={encoded}"));
        }
    }
    let mut seq = format!("\x1b]7501;{}\x1b\\", pairs.join(":"));
    if seq.len() > OSC_7501_MAX_BYTES {
        seq = format!("\x1b]7501;state={state}:app={app}\x1b\\");
    }
    Ok(seq)
}

fn is_valid_agent_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_AGENT_FIELD_BYTES
        && value.is_ascii()
        && !value
            .chars()
            .any(|c| c.is_whitespace() || is_control_char(c))
}

fn admit_agent_token(
    value: &str,
    extra_ok: bool,
    err_msg: impl FnOnce() -> String,
) -> Result<String, DeployError> {
    if !is_valid_agent_token(value) || !extra_ok {
        return Err(DeployError::new(err_msg(), 2));
    }
    Ok(value.to_owned())
}

pub fn validate_host(host: &str) -> Result<String, DeployError> {
    admit_agent_token(host, !host.contains('/') && !host.contains(".."), || {
        format!("invalid target host: {host:?}")
    })
}

pub fn validate_session(session: &str) -> Result<String, DeployError> {
    admit_agent_token(session, true, || {
        format!(
            "invalid --session {session:?}: must be 1..={MAX_AGENT_FIELD_BYTES} ASCII non-whitespace chars"
        )
    })
}

pub fn validate_lease_minutes(lease_minutes: i64) -> Result<i64, DeployError> {
    if !(MIN_LEASE_MINUTES..=MAX_LEASE_MINUTES).contains(&lease_minutes) {
        return Err(DeployError::new(
            format!(
                "invalid --lease-minutes {lease_minutes}: whole-machine claims must be {MIN_LEASE_MINUTES}..={MAX_LEASE_MINUTES}"
            ),
            2,
        ));
    }
    Ok(lease_minutes)
}

pub fn validate_rollback_timer_secs(secs: u64) -> Result<u64, DeployError> {
    if secs != 0 && !(MIN_ROLLBACK_TIMER_SECS..=MAX_ROLLBACK_TIMER_SECS).contains(&secs) {
        return Err(DeployError::new(
            format!(
                "invalid --rollback-timer-secs {secs}: must be 0 (disabled) or {MIN_ROLLBACK_TIMER_SECS}..={MAX_ROLLBACK_TIMER_SECS}"
            ),
            2,
        ));
    }
    Ok(secs)
}

/// Sanitize a deploy identifier so it is safe inside systemd unit names and `/run/onix-deploy/<id>.rc`.
#[must_use]
pub fn sanitize_deploy_id(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.chars() {
        if out.len() >= 48 {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
            last_dash = false;
        } else if !out.is_empty() && !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        String::from("deploy")
    } else {
        out
    }
}

/// Generate a unique deploy identifier for transient switch/rollback units on a target host.
#[must_use]
pub fn make_deploy_id(host: &str) -> String {
    sanitize_deploy_id(&format!(
        "{}-{}-{}",
        host,
        std::process::id(),
        now_utc_secs()
    ))
}

#[must_use]
pub fn switch_unit_name(deploy_id: &str) -> String {
    format!("onix-deploy-switch-{}", sanitize_deploy_id(deploy_id))
}

#[must_use]
pub fn rollback_unit_name(deploy_id: &str) -> String {
    format!("onix-deploy-rollback-{}", sanitize_deploy_id(deploy_id))
}

#[must_use]
pub fn switch_receipt_path(deploy_id: &str) -> String {
    format!("{DEPLOY_STATE_DIR}/{}.rc", sanitize_deploy_id(deploy_id))
}

pub fn validate_slo_url(url: &str) -> Result<String, DeployError> {
    let clean = url.trim();
    if clean.is_empty()
        || !(clean.starts_with("http://") || clean.starts_with("https://"))
        || clean
            .chars()
            .any(|c| c.is_whitespace() || is_control_char(c))
    {
        return Err(DeployError::new(
            format!(
                "invalid --slo-url {url:?}: must be an http:// or https:// URL without whitespace"
            ),
            2,
        ));
    }
    Ok(clean.to_owned())
}

/// Sealed capability witness proving a Mantle/Aspen binary-cache substituter URL
/// strictly targets a local loopback `http://(127.0.0.1|localhost|[::1]):<port>` daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackSubstituterUrl {
    url: String,
}

impl LoopbackSubstituterUrl {
    /// Return the canonicalized loopback substituter URL (`http://<host>:<port>`).
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.url
    }
}

/// Validate and canonicalize `--mantle-substituter` / `MANTLE_SUBSTITUTER_URL`.
///
/// Fail-closed: only plain HTTP loopback endpoints (`127.0.0.1`, `localhost`, or `[::1]`)
/// with an explicit non-zero port (`1..=65535`) and no userinfo, path, query, or fragment
/// are accepted.
pub fn validate_mantle_substituter_url(raw: &str) -> Result<LoopbackSubstituterUrl, DeployError> {
    let err = || {
        DeployError::new(
            format!(
                "invalid --mantle-substituter {raw:?}: must be a loopback HTTP URL (http://127.0.0.1:<port>, http://localhost:<port>, or http://[::1]:<port>)"
            ),
            2,
        )
    };
    let clean = raw.trim();
    if clean.is_empty()
        || clean
            .chars()
            .any(|c| c.is_whitespace() || is_control_char(c))
    {
        return Err(err());
    }
    let rest = clean.strip_prefix("http://").ok_or_else(err)?;
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.contains('/')
        || authority.contains('?')
        || authority.contains('#')
        || authority.contains('@')
    {
        return Err(err());
    }
    let (host, port_str) = if let Some(after_bracket) = authority.strip_prefix("[::1]:") {
        ("[::1]", after_bracket)
    } else if let Some(after_v4) = authority.strip_prefix("127.0.0.1:") {
        ("127.0.0.1", after_v4)
    } else if let Some(after_local) = authority.strip_prefix("localhost:") {
        ("localhost", after_local)
    } else {
        return Err(err());
    };
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(err());
    }
    let port = port_str.parse::<u16>().map_err(|_| err())?;
    if port == 0 {
        return Err(err());
    }
    Ok(LoopbackSubstituterUrl {
        url: format!("http://{host}:{port}"),
    })
}

#[must_use]
pub fn is_local_host(host: &str, local_hostname: &str) -> bool {
    let current = local_hostname.trim();
    let short = current.split('.').next().unwrap_or("");
    (!current.is_empty() && host == current)
        || (!short.is_empty() && host == short)
        || host == "localhost"
        || host == "127.0.0.1"
}

/// Read `deploy.targetHost` for `host` from `inventory/core/machines.ncl` if present.
#[must_use]
pub fn lookup_inventory_target_host(repo: &str, host: &str) -> Option<String> {
    let machines_ncl = expand_tilde(repo)
        .join("inventory")
        .join("core")
        .join("machines.ncl");
    if !machines_ncl.is_file() {
        return None;
    }
    let content = fs::read_to_string(&machines_ncl).ok()?;
    let prefix = format!("    {host}");

    let mut block_start_byte: Option<usize> = None;
    let mut offset = 0usize;
    for line in content.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix(&prefix) {
            let trimmed = rest.trim_start();
            if let Some(after_eq) = trimmed.strip_prefix('=') {
                let after_eq = after_eq.trim_start();
                if after_eq.starts_with('{') {
                    let brace_rel = line.find('{')?;
                    block_start_byte = Some(offset.saturating_add(brace_rel));
                    break;
                }
            }
        }
        offset = offset.saturating_add(line.len());
    }

    let start_brace = block_start_byte?;
    let tail = content.get(start_brace..)?;
    let mut depth = 0usize;
    let mut end_rel = tail.len();
    for (idx, ch) in tail.char_indices() {
        if ch == '{' {
            depth = depth.saturating_add(1);
        } else if ch == '}' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                end_rel = idx.saturating_add(1);
                break;
            }
        }
    }

    let block = tail.get(..end_rel)?;
    for line in block.lines() {
        let trimmed = line.trim();
        let after_key = trimmed
            .strip_prefix("deploy.targetHost")
            .or_else(|| trimmed.strip_prefix("targetHost"));
        if let Some(rest) = after_key {
            let rest = rest.trim_start();
            if let Some(after_eq) = rest.strip_prefix('=') {
                let after_eq = after_eq.trim_start();
                if let Some(after_q) = after_eq.strip_prefix('"')
                    && let Some(end_q) = after_q.find('"')
                    && let Some(val) = after_q.get(..end_q)
                    && !val.is_empty()
                    && !val.chars().any(char::is_whitespace)
                {
                    return Some(val.to_owned());
                }
            }
        }
    }
    None
}

#[must_use]
pub fn ssh_destination(host: &str, local_hostname: &str, repo: Option<&str>) -> (String, bool) {
    if is_local_host(host, local_hostname) {
        return (String::from("root@localhost"), true);
    }
    if let Some(repo_path) = repo
        && let Some(inv_target) = lookup_inventory_target_host(repo_path, host)
    {
        return (inv_target, false);
    }
    (format!("root@{host}"), false)
}

#[must_use]
pub fn build_clan_update_cmd(
    repo: &str,
    host: &str,
    clan_bin: &str,
    remote_builders: bool,
    target_host: Option<&str>,
    local_build_host: bool,
    mantle_substituter: Option<&LoopbackSubstituterUrl>,
) -> Vec<String> {
    let mut cmd = vec![
        clan_bin.to_owned(),
        String::from("machines"),
        String::from("update"),
        host.to_owned(),
        String::from("--flake"),
        repo.to_owned(),
        String::from("--host-key-check"),
        String::from("accept-new"),
    ];
    if !remote_builders {
        cmd.push(String::from("--option"));
        cmd.push(String::from("builders"));
        cmd.push(String::new());
    }
    if let Some(sub) = mantle_substituter {
        cmd.push(String::from("--option"));
        cmd.push(String::from("extra-substituters"));
        cmd.push(sub.as_str().to_owned());
        cmd.push(String::from("--option"));
        cmd.push(String::from("fallback"));
        cmd.push(String::from("true"));
    }
    if let Some(target) = target_host {
        cmd.push(String::from("--target-host"));
        cmd.push(target.to_owned());
    }
    if local_build_host {
        cmd.push(String::from("--build-host"));
        cmd.push(String::from("localhost"));
    }
    cmd
}

/// Hosts pinned to NixOS by default under `--backend auto` unless an explicit
/// `<repo>/onixos/host/<host>.onixos-converged` marker exists.
/// Explicit `--backend onix` always overrides this default.
pub const DEFAULT_NIXOS_PINNED_HOSTS: &[&str] = &["britton-desktop"];

/// Resolve the expected OnixOS inventory path (`<repo>/onixos/inventory.ncl`).
#[must_use]
pub fn onix_inventory_path(repo: &str) -> PathBuf {
    expand_tilde(repo).join("onixos").join("inventory.ncl")
}

/// Resolve the expected OnixOS host catalog lock path (`<repo>/onixos/host/<host>-catalog.lock.ncl`).
#[must_use]
pub fn onix_host_catalog_path(repo: &str, host: &str) -> PathBuf {
    expand_tilde(repo)
        .join("onixos")
        .join("host")
        .join(format!("{host}-catalog.lock.ncl"))
}

/// Resolve an explicit NixOS-pin guard path (`<repo>/onixos/host/<host>.nixos-pin`).
#[must_use]
pub fn onix_host_nixos_pin_path(repo: &str, host: &str) -> PathBuf {
    expand_tilde(repo)
        .join("onixos")
        .join("host")
        .join(format!("{host}.nixos-pin"))
}

/// Resolve an explicit OnixOS convergence marker path (`<repo>/onixos/host/<host>.onixos-converged`).
#[must_use]
pub fn onix_host_converged_marker_path(repo: &str, host: &str) -> PathBuf {
    expand_tilde(repo)
        .join("onixos")
        .join("host")
        .join(format!("{host}.onixos-converged"))
}

/// Return `true` when `<repo>/onixos/inventory.ncl` and
/// `<repo>/onixos/host/<host>-catalog.lock.ncl` both exist for a valid host token.
#[must_use]
pub fn has_onixos_host_catalog(repo: &str, host: &str) -> bool {
    validate_host(host).is_ok()
        && onix_inventory_path(repo).is_file()
        && onix_host_catalog_path(repo, host).is_file()
}

/// Return `true` when `host` is eligible for Mantle OnixOS-first auto-selection under
/// `--backend auto`.
///
/// Requires `has_onixos_host_catalog(repo, host)` and no explicit
/// `<repo>/onixos/host/<host>.nixos-pin` guard. Hosts in `DEFAULT_NIXOS_PINNED_HOSTS`
/// remain NixOS under `--backend auto` unless `<repo>/onixos/host/<host>.onixos-converged`
/// is present.
#[must_use]
pub fn has_converged_onixos_host(repo: &str, host: &str) -> bool {
    if !has_onixos_host_catalog(repo, host) {
        return false;
    }
    if onix_host_nixos_pin_path(repo, host).is_file() {
        return false;
    }
    if DEFAULT_NIXOS_PINNED_HOSTS.contains(&host)
        && !onix_host_converged_marker_path(repo, host).is_file()
    {
        return false;
    }
    true
}

/// Build the native Nix-free OnixOS deploy command:
/// `<onix_bin> deploy --inventory <repo>/onixos/inventory.ncl -y [--target-host <ssh_target>] <host>`.
#[must_use]
pub fn build_onix_deploy_cmd(
    repo: &str,
    host: &str,
    onix_bin: &str,
    ssh_target: Option<&str>,
) -> Vec<String> {
    let inventory = onix_inventory_path(repo).to_string_lossy().into_owned();
    let mut cmd = vec![
        onix_bin.to_owned(),
        String::from("deploy"),
        String::from("--inventory"),
        inventory,
        String::from("-y"),
    ];
    if let Some(target) = ssh_target {
        cmd.push(String::from("--target-host"));
        cmd.push(target.to_owned());
    }
    cmd.push(host.to_owned());
    cmd
}

#[must_use]
pub fn build_ssh_command(ssh_dest: &str) -> Vec<String> {
    vec![
        String::from("ssh"),
        String::from("-o"),
        String::from("BatchMode=yes"),
        ssh_dest.to_owned(),
        String::from("sh"),
        String::from("-s"),
    ]
}

#[must_use]
pub fn build_nix_build_cmd(
    repo: &str,
    host: &str,
    remote_builders: bool,
    mantle_substituter: Option<&LoopbackSubstituterUrl>,
) -> Vec<String> {
    let mut cmd = vec![
        String::from("nix"),
        String::from("build"),
        String::from("--no-link"),
        String::from("--print-out-paths"),
    ];
    if !remote_builders {
        cmd.push(String::from("--option"));
        cmd.push(String::from("builders"));
        cmd.push(String::new());
    }
    if let Some(sub) = mantle_substituter {
        cmd.push(String::from("--option"));
        cmd.push(String::from("extra-substituters"));
        cmd.push(sub.as_str().to_owned());
        cmd.push(String::from("--option"));
        cmd.push(String::from("fallback"));
        cmd.push(String::from("true"));
    }
    cmd.push(format!(
        "{repo}#nixosConfigurations.{host}.config.system.build.toplevel"
    ));
    cmd
}

#[must_use]
pub fn build_nix_copy_cmd(ssh_dest: &str, target_path: &str) -> Vec<String> {
    vec![
        String::from("nix"),
        String::from("copy"),
        String::from("--to"),
        format!("ssh://{ssh_dest}"),
        target_path.to_owned(),
    ]
}

#[must_use]
pub fn build_prev_gen_script() -> String {
    String::from(
        "set -eu\n\
readlink -f /nix/var/nix/profiles/system\n\
systemctl --failed --no-legend --plain 2>/dev/null | awk 'NF {print \"PRE_FAILED:\" $1}' || true\n\
ACTIVE_OR_FAILED=\"$(systemctl list-units --type=service --state=failed,activating --no-legend --plain 2>/dev/null || true)\"\n\
if [ -n \"$ACTIVE_OR_FAILED\" ]; then\n\
  printf \"%s\\n\" \"$ACTIVE_OR_FAILED\" | awk 'NF >= 4 && ($4 == \"failed\" || $4 == \"auto-restart\") {print \"PRE_FAILED:\" $1}' || true\n\
  ACTIVATING_CANDIDATES=\"$(printf \"%s\\n\" \"$ACTIVE_OR_FAILED\" | awk 'NF >= 4 && $3 == \"activating\" && $4 != \"failed\" && $4 != \"auto-restart\" {print $1}' || true)\"\n\
  if [ -n \"$ACTIVATING_CANDIDATES\" ]; then\n\
    while IFS= read -r unit; do\n\
      [ -n \"$unit\" ] || continue\n\
      if systemctl show -p NRestarts -p Result --value \"$unit\" 2>/dev/null | awk '$0 == \"exit-code\" || ($0 ~ /^[0-9]+$/ && $0 + 0 > 0) {found=1} END {exit !found}'; then\n\
        printf \"PRE_FAILED:%s\\n\" \"$unit\"\n\
      fi\n\
    done <<EOF_ACTIVATING\n\
$ACTIVATING_CANDIDATES\n\
EOF_ACTIVATING\n\
  fi\n\
fi\n",
    )
}

/// Capture the active generation and baseline failed systemd units on a Nix-free OnixOS host
/// (falling back from `/run/current-system` to `/nix/var/nix/profiles/system` or `onixos-unknown`).
#[must_use]
pub fn build_onix_prev_gen_script() -> String {
    String::from(
        "set -eu\n\
if [ -e /run/current-system ]; then\n\
  readlink -f /run/current-system\n\
elif [ -e /nix/var/nix/profiles/system ]; then\n\
  readlink -f /nix/var/nix/profiles/system\n\
else\n\
  printf '%s\\n' \"onixos-unknown\"\n\
fi\n\
systemctl --failed --no-legend --plain 2>/dev/null | awk 'NF {print \"PRE_FAILED:\" $1}' || true\n\
ACTIVE_OR_FAILED=\"$(systemctl list-units --type=service --state=failed,activating --no-legend --plain 2>/dev/null || true)\"\n\
if [ -n \"$ACTIVE_OR_FAILED\" ]; then\n\
  printf \"%s\\n\" \"$ACTIVE_OR_FAILED\" | awk 'NF >= 4 && ($4 == \"failed\" || $4 == \"auto-restart\") {print \"PRE_FAILED:\" $1}' || true\n\
  ACTIVATING_CANDIDATES=\"$(printf \"%s\\n\" \"$ACTIVE_OR_FAILED\" | awk 'NF >= 4 && $3 == \"activating\" && $4 != \"failed\" && $4 != \"auto-restart\" {print $1}' || true)\"\n\
  if [ -n \"$ACTIVATING_CANDIDATES\" ]; then\n\
    while IFS= read -r unit; do\n\
      [ -n \"$unit\" ] || continue\n\
      if systemctl show -p NRestarts -p Result --value \"$unit\" 2>/dev/null | awk '$0 == \"exit-code\" || ($0 ~ /^[0-9]+$/ && $0 + 0 > 0) {found=1} END {exit !found}'; then\n\
        printf \"PRE_FAILED:%s\\n\" \"$unit\"\n\
      fi\n\
    done <<EOF_ACTIVATING\n\
$ACTIVATING_CANDIDATES\n\
EOF_ACTIVATING\n\
  fi\n\
fi\n",
    )
}

#[must_use]
pub fn build_post_switch_status_script() -> String {
    String::from(
        "set -eu\n\
readlink -f /nix/var/nix/profiles/system\n\
systemctl --failed --no-legend --plain 2>/dev/null | awk 'NF {print \"POST_FAILED:\" $1}' || true\n\
systemctl list-units --type=service --state=failed,activating --no-legend --plain 2>/dev/null | awk 'NF >= 4 && ($4 == \"failed\" || $4 == \"auto-restart\") {print \"POST_FAILED:\" $1}' || true\n",
    )
}

#[must_use]
pub fn parse_switch_warning_failed_units(output: &str) -> Vec<String> {
    let mut units = BTreeSet::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        let lower = line.to_ascii_lowercase();
        if lower.starts_with(SWITCH_FAILED_WARNING_PREFIX)
            && let Some(remainder) = line.get(SWITCH_FAILED_WARNING_PREFIX.len()..)
        {
            for item in remainder.split(',') {
                let unit = item.trim();
                if !unit.is_empty() {
                    units.insert(unit.to_owned());
                }
            }
        }
    }
    units.into_iter().collect()
}

#[must_use]
pub fn parse_gen_and_failed_units(stdout: &str, marker_prefix: &str) -> (String, Vec<String>) {
    let lines: Vec<&str> = stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let generation = lines.first().copied().unwrap_or("").to_owned();
    let mut failed = BTreeSet::new();
    for line in lines.iter().skip(1) {
        if let Some(rest) = line.strip_prefix(marker_prefix) {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                failed.insert(trimmed.to_owned());
            }
        }
    }
    (generation, failed.into_iter().collect())
}

/// Evaluation verdict when `switch-to-configuration` exits with code 4.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchExit4Evaluation {
    pub ok: bool,
    pub new_failed: Vec<String>,
    pub kiln_failed: Vec<String>,
    pub unchanged_pre_failed: Vec<String>,
    pub generation_switched: bool,
    pub reason: Option<String>,
}

#[must_use]
pub fn evaluate_switch_exit_4(
    expected_target: Option<&str>,
    active_gen: &str,
    pre_failed: &[String],
    post_failed: &[String],
) -> SwitchExit4Evaluation {
    let pre_set: BTreeSet<&str> = pre_failed.iter().map(String::as_str).collect();
    let post_set: BTreeSet<&str> = post_failed.iter().map(String::as_str).collect();

    let new_failed: Vec<String> = post_set
        .difference(&pre_set)
        .filter(|u| !(u.starts_with("onix-deploy-switch-") && u.ends_with(".service")))
        .map(|s| (*s).to_owned())
        .collect();
    let kiln_failed: Vec<String> = post_set
        .iter()
        .filter(|u| CRITICAL_UNIT_PREFIXES.iter().any(|p| u.starts_with(p)))
        .map(|s| (*s).to_owned())
        .collect();
    let unchanged_pre_failed: Vec<String> = post_set
        .intersection(&pre_set)
        .map(|s| (*s).to_owned())
        .collect();

    let generation_switched = match expected_target {
        Some(expected) => active_gen == expected,
        None => {
            onix_fleet_wire_core::store_path::strip_canonical_store_prefix(active_gen).is_some()
        }
    };

    if !generation_switched {
        return SwitchExit4Evaluation {
            ok: false,
            new_failed,
            kiln_failed,
            unchanged_pre_failed,
            generation_switched: false,
            reason: Some(format!(
                "active generation {active_gen:?} did not switch to expected {expected_target:?}"
            )),
        };
    }
    if !kiln_failed.is_empty() {
        let joined = kiln_failed.join(", ");
        return SwitchExit4Evaluation {
            ok: false,
            new_failed,
            kiln_failed,
            unchanged_pre_failed,
            generation_switched: true,
            reason: Some(format!("kiln unit(s) failed after switch: {joined}")),
        };
    }
    if !new_failed.is_empty() {
        let joined = new_failed.join(", ");
        return SwitchExit4Evaluation {
            ok: false,
            new_failed,
            kiln_failed,
            unchanged_pre_failed,
            generation_switched: true,
            reason: Some(format!("new failed systemd unit(s) after switch: {joined}")),
        };
    }

    SwitchExit4Evaluation {
        ok: true,
        new_failed: Vec::new(),
        kiln_failed: Vec::new(),
        unchanged_pre_failed,
        generation_switched: true,
        reason: None,
    }
}

/// Build a detached target-side activation script that runs `switch-to-configuration switch`
/// inside an independent transient systemd unit (`onix-deploy-switch-<id>`) with journal-only
/// stdio (immune to SSH/caller EPIPE), polling `/run/onix-deploy/<id>.rc` while streaming
/// `journalctl -u onix-deploy-switch-<id>`.
///
/// Falls back gracefully to direct execution only when `systemd-run` is unavailable or
/// `/run/systemd/system` is absent (e.g. chroot or minimal test fixtures).
#[must_use]
pub fn build_switch_script(target_path: &str, deploy_id: &str) -> String {
    let q_target = shell_quote(target_path);
    let clean_id = sanitize_deploy_id(deploy_id);
    let unit = format!("onix-deploy-switch-{clean_id}");
    let rc_default = format!("{DEPLOY_STATE_DIR}/{clean_id}.rc");
    let q_rc_default = shell_quote(&rc_default);
    let lines = [
        String::from("set -eu"),
        format!("TARGET={q_target}"),
        format!("SWITCH_UNIT={}", shell_quote(&unit)),
        format!("RC_FILE=\"${{ONIX_DEPLOY_RC_FILE:-{q_rc_default}}}\""),
        String::from("STATE_DIR=\"${RC_FILE%/*}\""),
        String::from(
            "if ! command -v systemd-run >/dev/null 2>&1 || [ ! -d /run/systemd/system ]; then",
        ),
        String::from(
            "  echo \"WARN systemd-run unavailable; falling back to direct switch-to-configuration\" >&2",
        ),
        String::from("  nix-env -p /nix/var/nix/profiles/system --set \"$TARGET\""),
        String::from("  \"$TARGET/bin/switch-to-configuration\" switch"),
        String::from("  exit $?"),
        String::from("fi"),
        String::from("SH_BIN=\"$(command -v sh)\""),
        String::from("mkdir -p \"$STATE_DIR\""),
        String::from("rm -f \"$RC_FILE\" \"${RC_FILE}.tmp\""),
        format!("systemctl reset-failed {unit}.service >/dev/null 2>&1 || true"),
        format!(
            "systemd-run --unit={unit} --description=\"onix-deploy detached switch {clean_id}\" --property=StandardInput=null --property=StandardOutput=journal --property=StandardError=journal --property=TimeoutStartSec=infinity --setenv=\"PATH=${{PATH}}:/run/current-system/sw/bin:/nix/var/nix/profiles/default/bin\" --setenv=\"TARGET=${{TARGET}}\" --setenv=\"RC_FILE=${{RC_FILE}}\" \"$SH_BIN\" -c 'set -u; rc=0; if nix-env -p /nix/var/nix/profiles/system --set \"$TARGET\"; then \"$TARGET/bin/switch-to-configuration\" switch || rc=$?; else rc=$?; fi; printf \"%s\\n\" \"$rc\" > \"${{RC_FILE}}.tmp\" && mv \"${{RC_FILE}}.tmp\" \"$RC_FILE\"; exit \"$rc\"' </dev/null"
        ),
        String::from("JCTL_PID=\"\""),
        String::from("cleanup_jctl() {"),
        String::from("  if [ -n \"$JCTL_PID\" ]; then"),
        String::from("    kill \"$JCTL_PID\" 2>/dev/null || true"),
        String::from("    wait \"$JCTL_PID\" 2>/dev/null || true"),
        String::from("  fi"),
        String::from("}"),
        String::from("trap cleanup_jctl EXIT INT TERM"),
        String::from("if command -v journalctl >/dev/null 2>&1; then"),
        format!("  journalctl -u {unit} -o cat -f -n all --no-pager 2>/dev/null &"),
        String::from("  JCTL_PID=$!"),
        String::from("fi"),
        String::from("RC=\"\""),
        String::from("while [ ! -f \"$RC_FILE\" ]; do"),
        format!(
            "  STATE=\"$(systemctl show -p ActiveState --value {unit}.service 2>/dev/null || true)\""
        ),
        String::from("  if [ \"$STATE\" = \"failed\" ] || [ \"$STATE\" = \"inactive\" ]; then"),
        String::from("    sleep 1"),
        String::from("    [ -f \"$RC_FILE\" ] && break"),
        format!(
            "    echo \"ERROR: detached switch unit {unit}.service ended in state=${{STATE}} without writing ${{RC_FILE}}\" >&2"
        ),
        String::from("    RC=1"),
        String::from("    break"),
        String::from("  fi"),
        String::from("  sleep 1"),
        String::from("done"),
        String::from("if [ -f \"$RC_FILE\" ]; then"),
        String::from("  RC=\"$(tr -d '[:space:]' < \"$RC_FILE\")\""),
        String::from("  rm -f \"$RC_FILE\""),
        String::from("fi"),
        format!("systemctl reset-failed {unit}.service >/dev/null 2>&1 || true"),
        String::from("if [ -n \"$JCTL_PID\" ]; then"),
        String::from("  sleep 0.2 2>/dev/null || sleep 1"),
        String::from("  cleanup_jctl"),
        String::from("  JCTL_PID=\"\""),
        String::from("fi"),
        String::from("case \"$RC\" in"),
        String::from("  ''|*[!0-9]*) RC=1 ;;"),
        String::from("esac"),
        String::from("exit \"$RC\""),
    ];
    format!("{}\n", lines.join("\n"))
}

/// Arm a host-side dead-man's-switch transient rollback timer (`onix-deploy-rollback-<id>.timer`)
/// that automatically activates `prev_gen` after `timeout_secs` if not disarmed.
#[must_use]
pub fn build_rollback_timer_arm_script(
    prev_gen: &str,
    deploy_id: &str,
    timeout_secs: u64,
) -> String {
    let q_prev = shell_quote(prev_gen);
    let clean_id = sanitize_deploy_id(deploy_id);
    let unit = format!("onix-deploy-rollback-{clean_id}");
    let lines = [
        String::from("set -eu"),
        format!("ROLLBACK_GEN={q_prev}"),
        format!("ROLLBACK_UNIT={}", shell_quote(&unit)),
        String::from(
            "if ! command -v systemd-run >/dev/null 2>&1 || [ ! -d /run/systemd/system ]; then",
        ),
        format!(
            "  echo \"WARN systemd-run unavailable; skipping dead-man rollback timer {unit}.timer\" >&2"
        ),
        String::from("  exit 0"),
        String::from("fi"),
        String::from("SH_BIN=\"$(command -v sh)\""),
        format!("systemctl stop {unit}.timer >/dev/null 2>&1 || true"),
        format!("systemctl reset-failed {unit}.timer {unit}.service >/dev/null 2>&1 || true"),
        format!(
            "systemd-run --on-active={timeout_secs}s --unit={unit} --timer-property=AccuracySec=1s --description=\"onix-deploy dead-man rollback {clean_id}\" --property=StandardInput=null --property=StandardOutput=journal --property=StandardError=journal --property=TimeoutStartSec=infinity --setenv=\"PATH=${{PATH}}:/run/current-system/sw/bin:/nix/var/nix/profiles/default/bin\" --setenv=\"ROLLBACK_GEN=${{ROLLBACK_GEN}}\" \"$SH_BIN\" -c 'set -eu; nix-env -p /nix/var/nix/profiles/system --set \"$ROLLBACK_GEN\" && \"$ROLLBACK_GEN/bin/switch-to-configuration\" switch' </dev/null"
        ),
        format!("echo \"ARMED {unit}.timer ({timeout_secs}s -> ${{ROLLBACK_GEN}})\""),
    ];
    format!("{}\n", lines.join("\n"))
}

/// Disarm the host-side dead-man's-switch transient rollback timer (`onix-deploy-rollback-<id>.timer`).
#[must_use]
pub fn build_rollback_timer_disarm_script(deploy_id: &str) -> String {
    let clean_id = sanitize_deploy_id(deploy_id);
    let unit = format!("onix-deploy-rollback-{clean_id}");
    let lines = [
        String::from("set -eu"),
        String::from(
            "if ! command -v systemctl >/dev/null 2>&1 || [ ! -d /run/systemd/system ]; then",
        ),
        String::from("  exit 0"),
        String::from("fi"),
        format!("systemctl stop {unit}.timer >/dev/null 2>&1 || true"),
        format!("systemctl reset-failed {unit}.timer {unit}.service >/dev/null 2>&1 || true"),
        format!("echo \"DISARMED {unit}.timer\""),
    ];
    format!("{}\n", lines.join("\n"))
}

/// A critical session/transport unit that changed between `/run/current-system` and `$TARGET`
/// without `X-RestartIfChanged=false` (or `X-StopIfChanged=false` where permitted).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRestartViolation {
    pub unit_rel_path: String,
    pub unit_name: String,
    pub allow_stop_if_changed: bool,
    pub removed: bool,
}

impl SessionRestartViolation {
    #[must_use]
    pub fn diagnostic(&self) -> String {
        if self.removed {
            return format!(
                "critical session/transport unit {} ({}) is present in current system but missing in target; pass --allow-session-restart to override",
                self.unit_name, self.unit_rel_path
            );
        }
        let directive = if self.allow_stop_if_changed {
            "X-RestartIfChanged=false or X-StopIfChanged=false"
        } else {
            "X-RestartIfChanged=false"
        };
        format!(
            "critical session/transport unit {} ({}) changed without {directive}; pass --allow-session-restart to override or add `restartIfChanged = false;` to the NixOS unit config",
            self.unit_name, self.unit_rel_path
        )
    }
}

fn render_unit_with_dropins(system_root: &Path, rel_path: &str) -> Option<String> {
    let unit_path = system_root.join(rel_path);
    let dropin_dir = system_root.join(format!("{rel_path}.d"));
    let mut rendered = String::new();
    let mut found = false;

    if let Ok(content) = fs::read_to_string(&unit_path) {
        found = true;
        rendered.push_str(&content);
        if !rendered.ends_with('\n') {
            rendered.push('\n');
        }
    }

    if let Ok(entries) = fs::read_dir(&dropin_dir) {
        let mut conf_paths: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("conf"))
            .collect();
        conf_paths.sort();
        for conf in conf_paths {
            if let Ok(content) = fs::read_to_string(&conf) {
                found = true;
                let name = conf
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("override.conf");
                rendered.push_str(&format!("# dropin:{name}\n"));
                rendered.push_str(&content);
                if !rendered.ends_with('\n') {
                    rendered.push('\n');
                }
            }
        }
    }

    found.then_some(rendered)
}

fn unit_has_safe_restart_directive(rendered: &str, allow_stop_if_changed: bool) -> bool {
    let mut restart_val: Option<String> = None;
    let mut stop_val: Option<String> = None;

    for raw_line in rendered.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            let k = key.trim();
            let v = val
                .split('#')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if k == "X-RestartIfChanged" {
                restart_val = Some(v);
            } else if k == "X-StopIfChanged" {
                stop_val = Some(v);
            }
        }
    }

    restart_val.as_deref() == Some("false")
        || (allow_stop_if_changed && stop_val.as_deref() == Some("false"))
}

/// Pure-Rust pre-switch suicide lint comparing critical session/transport units between
/// `current_root` (e.g. `/run/current-system`) and `target_root` (`$TARGET`).
pub fn lint_session_restart_units(
    current_root: &Path,
    target_root: &Path,
) -> Result<(), Vec<SessionRestartViolation>> {
    let mut violations = Vec::new();
    for &(rel_path, allow_stop_if_changed) in SESSION_TRANSPORT_UNITS {
        let Some(cur_rendered) = render_unit_with_dropins(current_root, rel_path) else {
            continue;
        };
        let unit_name = Path::new(rel_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(rel_path)
            .to_owned();
        let Some(tgt_rendered) = render_unit_with_dropins(target_root, rel_path) else {
            violations.push(SessionRestartViolation {
                unit_rel_path: rel_path.to_owned(),
                unit_name,
                allow_stop_if_changed,
                removed: true,
            });
            continue;
        };
        if cur_rendered == tgt_rendered {
            continue;
        }
        if !unit_has_safe_restart_directive(&tgt_rendered, allow_stop_if_changed) {
            violations.push(SessionRestartViolation {
                unit_rel_path: rel_path.to_owned(),
                unit_name,
                allow_stop_if_changed,
                removed: false,
            });
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

/// Build the target-side pre-switch suicide lint script comparing `/run/current-system`
/// against `target_path` for critical session/transport units.
#[must_use]
pub fn build_session_restart_lint_script(target_path: &str) -> String {
    build_session_restart_lint_script_with_current(DEFAULT_CURRENT_SYSTEM, target_path)
}

/// Build the target-side pre-switch suicide lint script with an explicit `current_root`
/// (allowing deterministic POSIX `sh` fixture tests).
#[must_use]
pub fn build_session_restart_lint_script_with_current(
    current_root: &str,
    target_path: &str,
) -> String {
    let q_cur = shell_quote(current_root);
    let q_tgt = shell_quote(target_path);
    let mut lines = vec![
        String::from("set -eu"),
        format!("CURRENT={q_cur}"),
        format!("TARGET={q_tgt}"),
        String::from("render_unit() {"),
        String::from("  root=\"$1\""),
        String::from("  rel=\"$2\""),
        String::from("  unit_path=\"${root}/${rel}\""),
        String::from("  if [ -r \"$unit_path\" ]; then"),
        String::from("    cat \"$unit_path\""),
        String::from("    printf '\\n'"),
        String::from("  fi"),
        String::from("  dropin_dir=\"${unit_path}.d\""),
        String::from("  if [ -d \"$dropin_dir\" ]; then"),
        String::from("    for conf in \"$dropin_dir\"/*.conf; do"),
        String::from("      [ -r \"$conf\" ] || continue"),
        String::from("      printf '# dropin:%s\\n' \"$(basename \"$conf\")\""),
        String::from("      cat \"$conf\""),
        String::from("      printf '\\n'"),
        String::from("    done"),
        String::from("  fi"),
        String::from("}"),
        String::from("unit_present() {"),
        String::from("  root=\"$1\""),
        String::from("  rel=\"$2\""),
        String::from("  if [ -r \"${root}/${rel}\" ]; then return 0; fi"),
        String::from("  if [ -d \"${root}/${rel}.d\" ]; then"),
        String::from("    for conf in \"${root}/${rel}.d\"/*.conf; do"),
        String::from("      [ -r \"$conf\" ] && return 0"),
        String::from("    done"),
        String::from("  fi"),
        String::from("  return 1"),
        String::from("}"),
        String::from("check_unit() {"),
        String::from("  rel=\"$1\""),
        String::from("  allow_stop=\"$2\""),
        String::from("  unit_name=\"$(basename \"$rel\")\""),
        String::from("  if ! unit_present \"$CURRENT\" \"$rel\"; then"),
        String::from("    return 0"),
        String::from("  fi"),
        String::from("  if ! unit_present \"$TARGET\" \"$rel\"; then"),
        String::from("    echo \"SUICIDE_LINT_FAIL:${rel}\" >&2"),
        String::from(
            "    echo \"ERROR: critical session/transport unit ${unit_name} (${rel}) is present in ${CURRENT} but missing in ${TARGET} (pass --allow-session-restart to override)\" >&2",
        ),
        String::from("    return 1"),
        String::from("  fi"),
        String::from("  cur_content=\"$(render_unit \"$CURRENT\" \"$rel\")\""),
        String::from("  tgt_content=\"$(render_unit \"$TARGET\" \"$rel\")\""),
        String::from("  if [ \"$cur_content\" = \"$tgt_content\" ]; then"),
        String::from("    return 0"),
        String::from("  fi"),
        String::from(
            "  if printf '%s\\n' \"$tgt_content\" | awk -v allow_stop=\"$allow_stop\" 'BEGIN { r=\"\"; s=\"\" } /^[[:space:]]*X-RestartIfChanged[[:space:]]*=/ { v=$0; sub(/^[^=]*=[[:space:]]*/, \"\", v); sub(/[[:space:]]*(#.*)?$/, \"\", v); r=tolower(v) } /^[[:space:]]*X-StopIfChanged[[:space:]]*=/ { v=$0; sub(/^[^=]*=[[:space:]]*/, \"\", v); sub(/[[:space:]]*(#.*)?$/, \"\", v); s=tolower(v) } END { if (r == \"false\") exit 0; if (allow_stop == \"1\" && s == \"false\") exit 0; exit 1 }'; then",
        ),
        String::from("    return 0"),
        String::from("  fi"),
        String::from("  if [ \"$allow_stop\" = \"1\" ]; then"),
        String::from("    req_dir=\"X-RestartIfChanged=false or X-StopIfChanged=false\""),
        String::from("  else"),
        String::from("    req_dir=\"X-RestartIfChanged=false\""),
        String::from("  fi"),
        String::from("  echo \"SUICIDE_LINT_FAIL:${rel}\" >&2"),
        String::from(
            "  echo \"ERROR: critical session/transport unit ${unit_name} (${rel}) changed between ${CURRENT} and ${TARGET} without ${req_dir} (pass --allow-session-restart to override, or add 'restartIfChanged = false;' to the NixOS unit config)\" >&2",
        ),
        String::from("  return 1"),
        String::from("}"),
        String::from("FAILED=0"),
    ];
    for &(rel_path, allow_stop) in SESSION_TRANSPORT_UNITS {
        let allow_flag = if allow_stop { "1" } else { "0" };
        lines.push(format!(
            "check_unit {} {allow_flag} || FAILED=1",
            shell_quote(rel_path)
        ));
    }
    lines.extend([
        String::from("if [ \"$FAILED\" -ne 0 ]; then"),
        String::from("  exit 1"),
        String::from("fi"),
        String::from("echo \"OK   session/transport suicide lint passed\""),
    ]);
    format!("{}\n", lines.join("\n"))
}

/// Build the target-side pre-switch suicide lint script for OnixOS deploys (where no local
/// `/nix/store` target closure exists ahead of `onix deploy`), verifying critical session and
/// transport units present on the active host carry `X-RestartIfChanged=false` (or
/// `X-StopIfChanged=false` where permitted).
#[must_use]
pub fn build_onix_session_restart_lint_script() -> String {
    build_onix_session_restart_lint_script_with_current(DEFAULT_CURRENT_SYSTEM)
}

/// Build the OnixOS pre-switch suicide lint script against an explicit system root
/// (allowing deterministic POSIX `sh` fixture tests).
#[must_use]
pub fn build_onix_session_restart_lint_script_with_current(current_root: &str) -> String {
    let q_cur = shell_quote(current_root);
    let mut lines = vec![
        String::from("set -eu"),
        format!("CURRENT={q_cur}"),
        String::from("if [ ! -d \"$CURRENT\" ]; then CURRENT=/; fi"),
        String::from("render_unit() {"),
        String::from("  root=\"$1\""),
        String::from("  rel=\"$2\""),
        String::from(
            "  if [ \"$root\" = \"/\" ]; then unit_path=\"/${rel}\"; else unit_path=\"${root}/${rel}\"; fi",
        ),
        String::from("  if [ -r \"$unit_path\" ]; then"),
        String::from("    cat \"$unit_path\""),
        String::from("    printf '\\n'"),
        String::from("  fi"),
        String::from("  dropin_dir=\"${unit_path}.d\""),
        String::from("  if [ -d \"$dropin_dir\" ]; then"),
        String::from("    for conf in \"$dropin_dir\"/*.conf; do"),
        String::from("      [ -r \"$conf\" ] || continue"),
        String::from("      printf '# dropin:%s\\n' \"$(basename \"$conf\")\""),
        String::from("      cat \"$conf\""),
        String::from("      printf '\\n'"),
        String::from("    done"),
        String::from("  fi"),
        String::from("}"),
        String::from("unit_present() {"),
        String::from("  root=\"$1\""),
        String::from("  rel=\"$2\""),
        String::from(
            "  if [ \"$root\" = \"/\" ]; then unit_path=\"/${rel}\"; else unit_path=\"${root}/${rel}\"; fi",
        ),
        String::from("  if [ -r \"$unit_path\" ]; then return 0; fi"),
        String::from("  if [ -d \"${unit_path}.d\" ]; then"),
        String::from("    for conf in \"${unit_path}.d\"/*.conf; do"),
        String::from("      [ -r \"$conf\" ] && return 0"),
        String::from("    done"),
        String::from("  fi"),
        String::from("  return 1"),
        String::from("}"),
        String::from("check_unit() {"),
        String::from("  rel=\"$1\""),
        String::from("  allow_stop=\"$2\""),
        String::from("  unit_name=\"$(basename \"$rel\")\""),
        String::from("  if ! unit_present \"$CURRENT\" \"$rel\"; then"),
        String::from("    return 0"),
        String::from("  fi"),
        String::from("  cur_content=\"$(render_unit \"$CURRENT\" \"$rel\")\""),
        String::from(
            "  if printf '%s\\n' \"$cur_content\" | awk -v allow_stop=\"$allow_stop\" 'BEGIN { r=\"\"; s=\"\" } /^[[:space:]]*X-RestartIfChanged[[:space:]]*=/ { v=$0; sub(/^[^=]*=[[:space:]]*/, \"\", v); sub(/[[:space:]]*(#.*)?$/, \"\", v); r=tolower(v) } /^[[:space:]]*X-StopIfChanged[[:space:]]*=/ { v=$0; sub(/^[^=]*=[[:space:]]*/, \"\", v); sub(/[[:space:]]*(#.*)?$/, \"\", v); s=tolower(v) } END { if (r == \"false\") exit 0; if (allow_stop == \"1\" && s == \"false\") exit 0; exit 1 }'; then",
        ),
        String::from("    return 0"),
        String::from("  fi"),
        String::from("  if [ \"$allow_stop\" = \"1\" ]; then"),
        String::from("    req_dir=\"X-RestartIfChanged=false or X-StopIfChanged=false\""),
        String::from("  else"),
        String::from("    req_dir=\"X-RestartIfChanged=false\""),
        String::from("  fi"),
        String::from("  echo \"SUICIDE_LINT_FAIL:${rel}\" >&2"),
        String::from(
            "  echo \"ERROR: critical session/transport unit ${unit_name} (${rel}) in ${CURRENT} lacks ${req_dir} (pass --allow-session-restart to override)\" >&2",
        ),
        String::from("  return 1"),
        String::from("}"),
        String::from("FAILED=0"),
    ];
    for &(rel_path, allow_stop) in SESSION_TRANSPORT_UNITS {
        let allow_flag = if allow_stop { "1" } else { "0" };
        lines.push(format!(
            "check_unit {} {allow_flag} || FAILED=1",
            shell_quote(rel_path)
        ));
    }
    lines.extend([
        String::from("if [ \"$FAILED\" -ne 0 ]; then"),
        String::from("  exit 1"),
        String::from("fi"),
        String::from("echo \"OK   session/transport suicide lint passed\""),
    ]);
    format!("{}\n", lines.join("\n"))
}

#[must_use]
pub fn build_rollback_script(prev_gen: &str) -> String {
    let q = shell_quote(prev_gen);
    format!(
        "set -eu\nPREV_GEN={q}\nnix-env -p /nix/var/nix/profiles/system --set \"$PREV_GEN\"\n\"$PREV_GEN/bin/switch-to-configuration\" switch\n"
    )
}

#[must_use]
pub fn build_deploy_guard_confirm_script(require_guard: bool, include_header: bool) -> String {
    let mut lines: Vec<&str> = Vec::new();
    if include_header {
        lines.push("set -eu");
    }
    lines.extend([
        "GUARD_CONFIRM_BIN=\"\"",
        "if [ -x /run/current-system/sw/bin/kiln-deploy-guard-confirm ]; then",
        "  GUARD_CONFIRM_BIN=\"/run/current-system/sw/bin/kiln-deploy-guard-confirm\"",
        "elif command -v kiln-deploy-guard-confirm >/dev/null 2>&1; then",
        "  GUARD_CONFIRM_BIN=\"$(command -v kiln-deploy-guard-confirm)\"",
        "fi",
        "if [ -n \"$GUARD_CONFIRM_BIN\" ]; then",
        "  \"$GUARD_CONFIRM_BIN\"",
    ]);
    if require_guard {
        lines.extend([
            "else",
            "  echo \"ERROR: kiln-deploy-guard-confirm not found in /run/current-system/sw/bin or PATH\" >&2",
            "  exit 1",
        ]);
    } else {
        lines.extend([
            "else",
            "  echo \"SKIP kiln-deploy-guard-confirm not installed on host\"",
        ]);
    }
    lines.push("fi");
    format!("{}\n", lines.join("\n"))
}

fn strip_matching_quotes(s: &str) -> &str {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s.get(1..s.len().saturating_sub(1)).unwrap_or(s)
    } else {
        s
    }
}

/// Parse the executable binary path from `systemctl show -p ExecStart --value <unit>`.
///
/// Structured systemd entries are recognized ONLY when a trimmed line starts with `{`,
/// anchored to its leading `{ path=<bin> ; ... }` header so `argv[]` flags such as
/// `--config-path=...` or `--socket-path=...` never overwrite the binary path.
/// Plain `ExecStart` lines strip leading systemd prefix characters (`@`, `-`, `:`, `+`, `!`)
/// and surrounding single/double quotes.
#[must_use]
pub fn parse_systemd_exec_start_path(raw: &str) -> Option<String> {
    let mut found: Option<String> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(after_brace) = trimmed.strip_prefix('{') {
            let after_ws = after_brace.trim_start();
            if let Some(after_path) = after_ws.strip_prefix("path=") {
                let end = after_path.find([';', '}']).unwrap_or(after_path.len());
                let raw_val = after_path.get(..end).unwrap_or("").trim();
                let val = strip_matching_quotes(raw_val).trim();
                if !val.is_empty() {
                    found = Some(val.to_owned());
                }
            }
        } else if found.is_none() {
            let after_prefix = trimmed.trim_start_matches(['@', ':', '+', '!', '-']);
            let tok = if let Some(rest) = after_prefix.strip_prefix('"') {
                let end = rest.find('"').unwrap_or(rest.len());
                rest.get(..end).unwrap_or(rest)
            } else if let Some(rest) = after_prefix.strip_prefix('\'') {
                let end = rest.find('\'').unwrap_or(rest.len());
                rest.get(..end).unwrap_or(rest)
            } else {
                after_prefix.split_whitespace().next().unwrap_or("")
            };
            let cleaned = strip_matching_quotes(tok).trim_start_matches(['@', ':', '+', '!', '-']);
            if !cleaned.is_empty() {
                found = Some(cleaned.to_owned());
            }
        }
    }
    found
}

/// Build the post-switch live binary identity verification script for critical long-lived
/// systemd units.
///
/// For each unit:
/// - Queries `LoadState` and `ActiveState`: skips `not-found`/`inactive`/`deactivating`,
///   waits boundedly for `activating`/`reloading`, and fails closed on `failed`.
/// - Parses the unit's configured `ExecStart` binary path (anchored to `{ path=... ;`
///   for structured output, never scanning `argv[]`) and resolves it with `readlink -e`.
/// - Safely handles `#!` wrapper scripts (resolving `/nix/store/...` `exec` ELF target
///   or warning and skipping instead of falsely triggering rollback).
/// - Compares against `/proc/$MAINPID/exe` (explicitly reporting unreadable `/proc/<pid>/exe`
///   such as EACCES in non-root `--smoke-only` runs).
/// - On mismatch:
///   - If `allow_restart` is `false` (`--smoke-only` read-only mode), fails closed without
///     calling `systemctl restart`.
///   - If `allow_restart` is `true` (post-switch deploy), restarts the unit ONCE, waits up
///     to `restart_timeout_secs`, re-verifies live exe, and fails closed if mismatch persists.
#[must_use]
pub fn build_live_binary_identity_script(
    units: &[&str],
    restart_timeout_secs: u64,
    allow_restart: bool,
    include_header: bool,
) -> String {
    let allow_restart_flag = if allow_restart { "1" } else { "0" };
    let mut lines: Vec<String> = Vec::new();
    if include_header {
        lines.push(String::from("set -eu"));
    }
    lines.extend([
        String::from("PROC_ROOT=\"${ONIX_DEPLOY_PROC_ROOT:-/proc}\""),
        format!("BIN_VERIFY_ALLOW_RESTART={allow_restart_flag}"),
        String::from("parse_exec_start_path() {"),
        String::from("  printf '%s\\n' \"$1\" | awk '"),
        String::from("    {"),
        String::from("      line = $0"),
        String::from("      sub(/^[[:space:]]+/, \"\", line)"),
        String::from("      if (line == \"\") next"),
        String::from("      if (substr(line, 1, 1) == \"{\") {"),
        String::from("        if (match(line, /^\\{[[:space:]]*path=[^;\\}]+/)) {"),
        String::from("          val = substr(line, RSTART, RLENGTH)"),
        String::from("          sub(/^\\{[[:space:]]*path=/, \"\", val)"),
        String::from("          sub(/^[[:space:]]+/, \"\", val)"),
        String::from("          sub(/[[:space:]]+$/, \"\", val)"),
        String::from("          if (length(val) >= 2 && ((substr(val, 1, 1) == \"\\\"\" && substr(val, length(val), 1) == \"\\\"\") || (substr(val, 1, 1) == \"\\047\" && substr(val, length(val), 1) == \"\\047\"))) {"),
        String::from("            val = substr(val, 2, length(val) - 2)"),
        String::from("          }"),
        String::from("          if (val != \"\") found = val"),
        String::from("        }"),
        String::from("      } else if (found == \"\") {"),
        String::from("        sub(/^[@:+!-]+/, \"\", line)"),
        String::from("        if (substr(line, 1, 1) == \"\\\"\") {"),
        String::from("          rest = substr(line, 2)"),
        String::from("          q = index(rest, \"\\\"\")"),
        String::from("          tok = (q > 0) ? substr(rest, 1, q - 1) : rest"),
        String::from("        } else if (substr(line, 1, 1) == \"\\047\") {"),
        String::from("          rest = substr(line, 2)"),
        String::from("          q = index(rest, \"\\047\")"),
        String::from("          tok = (q > 0) ? substr(rest, 1, q - 1) : rest"),
        String::from("        } else {"),
        String::from("          split(line, parts, /[[:space:]]+/)"),
        String::from("          tok = parts[1]"),
        String::from("        }"),
        String::from("        sub(/^[@:+!-]+/, \"\", tok)"),
        String::from("        if (tok != \"\") found = tok"),
        String::from("      }"),
        String::from("    }"),
        String::from("    END { if (found != \"\") print found }"),
        String::from("  '"),
        String::from("}"),
        String::from("read_proc_exe() {"),
        String::from("  exe_link=\"${PROC_ROOT}/$1/exe\""),
        String::from("  resolved=\"$(readlink -e -- \"$exe_link\" 2>/dev/null || true)\""),
        String::from("  if [ -n \"$resolved\" ]; then"),
        String::from("    printf '%s' \"$resolved\""),
        String::from("    return 0"),
        String::from("  fi"),
        String::from("  raw_link=\"$(readlink -- \"$exe_link\" 2>/dev/null || true)\""),
        String::from("  if [ -n \"$raw_link\" ]; then"),
        String::from("    printf '%s' \"$raw_link\""),
        String::from("    return 0"),
        String::from("  fi"),
        String::from("  return 1"),
        String::from("}"),
        String::from("verify_live_binary_unit() {"),
        String::from("  unit=\"$1\""),
        format!(
            "  timeout_secs=\"${{ONIX_DEPLOY_BIN_VERIFY_TIMEOUT_SECS:-{restart_timeout_secs}}}\""
        ),
        String::from("  case \"$timeout_secs\" in"),
        format!("    ''|*[!0-9]*) timeout_secs={restart_timeout_secs} ;;"),
        String::from("  esac"),
        String::from("  if ! command -v systemctl >/dev/null 2>&1; then"),
        String::from("    return 0"),
        String::from("  fi"),
        String::from("  state_waited=0"),
        String::from("  while :; do"),
        String::from(
            "    states=\"$(systemctl show -p LoadState -p ActiveState --value -- \"$unit\" 2>/dev/null || true)\"",
        ),
        String::from("    load_state=\"$(printf '%s\\n' \"$states\" | sed -n '1p')\""),
        String::from("    active_state=\"$(printf '%s\\n' \"$states\" | sed -n '2p')\""),
        String::from("    if [ -z \"$load_state\" ] && [ -z \"$active_state\" ]; then"),
        String::from("      return 0"),
        String::from("    fi"),
        String::from("    case \"$load_state\" in"),
        String::from("      not-found|masked) return 0 ;;"),
        String::from("    esac"),
        String::from("    case \"$active_state\" in"),
        String::from("      inactive|deactivating) return 0 ;;"),
        String::from("      failed)"),
        String::from(
            "        echo \"ERROR: binary-identity check failed for $unit: unit is in failed state\" >&2",
        ),
        String::from("        return 1"),
        String::from("        ;;"),
        String::from("      active) break ;;"),
        String::from("      activating|reloading)"),
        String::from("        if [ \"$state_waited\" -ge \"$timeout_secs\" ]; then"),
        String::from(
            "          echo \"ERROR: binary-identity check timed out after ${timeout_secs}s while $unit remained in state=${active_state}\" >&2",
        ),
        String::from("          return 1"),
        String::from("        fi"),
        String::from("        sleep 1"),
        String::from("        state_waited=$((state_waited + 1))"),
        String::from("        ;;"),
        String::from("      *) return 0 ;;"),
        String::from("    esac"),
        String::from("  done"),
        String::from(
            "  exec_raw=\"$(systemctl show -p ExecStart --value -- \"$unit\" 2>/dev/null || true)\"",
        ),
        String::from("  expected_raw=\"$(parse_exec_start_path \"$exec_raw\")\""),
        String::from("  if [ -z \"$expected_raw\" ]; then"),
        String::from(
            "    echo \"WARN binary-identity: $unit is active but ExecStart path could not be parsed\" >&2",
        ),
        String::from("    return 0"),
        String::from("  fi"),
        String::from("  expected_bin=\"$(readlink -e -- \"$expected_raw\" 2>/dev/null || true)\""),
        String::from("  if [ -z \"$expected_bin\" ]; then"),
        String::from(
            "    echo \"ERROR: binary-identity check failed for $unit: ExecStart path $expected_raw does not exist or cannot be resolved\" >&2",
        ),
        String::from("    return 1"),
        String::from("  fi"),
        String::from("  first_two=\"$(dd if=\"$expected_bin\" bs=1 count=2 2>/dev/null || true)\""),
        String::from("  if [ \"$first_two\" = \"#!\" ]; then"),
        String::from("    exec_target=\"$(awk '"),
        String::from("      /^[[:space:]]*exec[[:space:]]+/ {"),
        String::from("        line = $0"),
        String::from("        sub(/^[[:space:]]*exec[[:space:]]+/, \"\", line)"),
        String::from("        while (line ~ /^-[a-zA-Z]/) {"),
        String::from("          if (line ~ /^-a[[:space:]]+/) {"),
        String::from("            sub(/^-a[[:space:]]+/, \"\", line)"),
        String::from("            if (substr(line, 1, 1) == \"\\\"\") { sub(/^\"[^\"]*\"[[:space:]]*/, \"\", line) }"),
        String::from("            else if (substr(line, 1, 1) == \"\\047\") { sub(/^\\047[^\\047]*\\047[[:space:]]*/, \"\", line) }"),
        String::from("            else { sub(/^[^[:space:]]+[[:space:]]*/, \"\", line) }"),
        String::from("          } else {"),
        String::from("            sub(/^-[a-zA-Z]+[[:space:]]*/, \"\", line)"),
        String::from("          }"),
        String::from("        }"),
        String::from("        if (substr(line, 1, 1) == \"\\\"\") {"),
        String::from("          rest = substr(line, 2); q = index(rest, \"\\\"\"); tok = (q > 0) ? substr(rest, 1, q - 1) : rest"),
        String::from("        } else if (substr(line, 1, 1) == \"\\047\") {"),
        String::from("          rest = substr(line, 2); q = index(rest, \"\\047\"); tok = (q > 0) ? substr(rest, 1, q - 1) : rest"),
        String::from("        } else {"),
        String::from("          split(line, parts, /[[:space:]]+/); tok = parts[1]"),
        String::from("        }"),
        String::from("        if (tok ~ /^\\/nix\\/store\\//) target = tok"),
        String::from("      }"),
        String::from("      END { if (target != \"\") print target }"),
        String::from("    ' \"$expected_bin\" 2>/dev/null || true)\""),
        String::from("    resolved_target=\"\""),
        String::from("    if [ -n \"$exec_target\" ]; then"),
        String::from("      resolved_target=\"$(readlink -e -- \"$exec_target\" 2>/dev/null || true)\""),
        String::from("    fi"),
        String::from("    target_two=\"\""),
        String::from("    if [ -n \"$resolved_target\" ]; then"),
        String::from("      target_two=\"$(dd if=\"$resolved_target\" bs=1 count=2 2>/dev/null || true)\""),
        String::from("    fi"),
        String::from("    if [ -n \"$resolved_target\" ] && [ \"$target_two\" != \"#!\" ]; then"),
        String::from("      expected_bin=\"$resolved_target\""),
        String::from("    else"),
        String::from(
            "      echo \"WARN binary-identity: $unit ExecStart ($expected_bin) is a #! wrapper script; skipping ELF exe comparison\" >&2",
        ),
        String::from("      return 0"),
        String::from("    fi"),
        String::from("  fi"),
        String::from(
            "  main_pid=\"$(systemctl show -p MainPID --value -- \"$unit\" 2>/dev/null || true)\"",
        ),
        String::from("  case \"$main_pid\" in"),
        String::from("    ''|0|*[!0-9]*)"),
        String::from(
            "      echo \"ERROR: binary-identity check failed for $unit: active unit has invalid MainPID=${main_pid:-none}\" >&2",
        ),
        String::from("      return 1"),
        String::from("      ;;"),
        String::from("  esac"),
        String::from("  if ! live_bin=\"$(read_proc_exe \"$main_pid\")\"; then"),
        String::from(
            "    echo \"ERROR: binary-identity check cannot read ${PROC_ROOT}/${main_pid}/exe for $unit (insufficient permissions/EACCES or process exited)\" >&2",
        ),
        String::from("    return 1"),
        String::from("  fi"),
        String::from("  if [ \"$live_bin\" = \"$expected_bin\" ]; then"),
        String::from("    echo \"OK   live binary identity verified for $unit ($live_bin)\""),
        String::from("    return 0"),
        String::from("  fi"),
        String::from("  if [ \"$BIN_VERIFY_ALLOW_RESTART\" != \"1\" ]; then"),
        String::from(
            "    echo \"ERROR: binary-identity mismatch for $unit (pid=$main_pid): live=${live_bin} expected=${expected_bin} (read-only smoke mode; restart suppressed)\" >&2",
        ),
        String::from("    return 1"),
        String::from("  fi"),
        String::from(
            "  echo \"WARN binary-identity mismatch for $unit (pid=$main_pid): live=${live_bin} expected=${expected_bin}; restarting $unit once\" >&2",
        ),
        String::from("  if ! systemctl restart -- \"$unit\"; then"),
        String::from(
            "    echo \"ERROR: systemctl restart $unit failed during binary-identity recovery\" >&2",
        ),
        String::from("    return 1"),
        String::from("  fi"),
        String::from("  waited=0"),
        String::from("  while [ \"$waited\" -le \"$timeout_secs\" ]; do"),
        String::from("    if systemctl is-active --quiet -- \"$unit\" 2>/dev/null; then"),
        String::from(
            "      new_pid=\"$(systemctl show -p MainPID --value -- \"$unit\" 2>/dev/null || true)\"",
        ),
        String::from("      case \"$new_pid\" in"),
        String::from("        ''|0|*[!0-9]*) ;;"),
        String::from("        *)"),
        String::from("          if new_live=\"$(read_proc_exe \"$new_pid\")\"; then"),
        String::from("            if [ \"$new_live\" = \"$expected_bin\" ]; then"),
        String::from(
            "              echo \"OK   live binary identity verified for $unit after restart ($new_live)\"",
        ),
        String::from("              return 0"),
        String::from("            fi"),
        String::from(
            "            echo \"ERROR: binary-identity mismatch persisted for $unit after restart (pid=$new_pid): live=$new_live expected=$expected_bin\" >&2",
        ),
        String::from("            return 1"),
        String::from("          fi"),
        String::from("          ;;"),
        String::from("      esac"),
        String::from("    fi"),
        String::from("    if [ \"$waited\" -ge \"$timeout_secs\" ]; then"),
        String::from("      break"),
        String::from("    fi"),
        String::from("    sleep 1"),
        String::from("    waited=$((waited + 1))"),
        String::from("  done"),
        String::from(
            "  echo \"ERROR: binary-identity check timed out after ${timeout_secs}s waiting for $unit to become active with expected binary ($expected_bin)\" >&2",
        ),
        String::from("  return 1"),
        String::from("}"),
    ]);
    for unit in units {
        lines.push(format!("verify_live_binary_unit {}", shell_quote(unit)));
    }
    format!("{}\n", lines.join("\n"))
}

#[must_use]
pub fn build_smoke_script(
    host: &str,
    ignore_failed: &[String],
    auto_confirm_guard: bool,
    allow_restart: bool,
) -> String {
    let mut lines = vec![String::from("set -eu")];
    for bl in build_live_binary_identity_script(
        LIVE_BINARY_IDENTITY_UNITS,
        LIVE_BINARY_RESTART_TIMEOUT_SECS,
        allow_restart,
        false,
    )
    .lines()
    {
        lines.push(bl.to_owned());
    }
    if host == "britton-desktop" {
        lines.extend(
            [
                "SMOKE_BIN=\"\"",
                "if [ -x /run/current-system/sw/bin/kiln-factory-smoke ]; then",
                "  SMOKE_BIN=\"/run/current-system/sw/bin/kiln-factory-smoke\"",
                "elif command -v kiln-factory-smoke >/dev/null 2>&1; then",
                "  SMOKE_BIN=\"$(command -v kiln-factory-smoke)\"",
                "else",
                "  echo \"ERROR: kiln-factory-smoke not found in /run/current-system/sw/bin or PATH\" >&2",
                "  exit 1",
                "fi",
                "\"$SMOKE_BIN\"",
            ]
            .into_iter()
            .map(ToOwned::to_owned),
        );
    }
    let ignore_list = ignore_failed
        .iter()
        .map(|u| shell_quote(u))
        .collect::<Vec<_>>()
        .join(" ");
    lines.extend([
        String::from("FAILED=\"$(systemctl --failed --no-legend --plain || true)\""),
        String::from("NEW_FAILED=\"\""),
        String::from("if [ -n \"$FAILED\" ]; then"),
        String::from("  while IFS= read -r line; do"),
        String::from("    [ -n \"$line\" ] || continue"),
        String::from("    unit=\"$(printf \"%s\\n\" \"$line\" | awk '{print $1}')\""),
        String::from("    ignored=0"),
        format!("    for pre in {ignore_list}; do"),
        String::from("      if [ \"$unit\" = \"$pre\" ]; then ignored=1; break; fi"),
        String::from("    done"),
        String::from("    if [ \"$ignored\" -eq 1 ]; then"),
        String::from("      printf \"WARN pre-existing failed unit: %s\\n\" \"$line\""),
        String::from("    else"),
        String::from("      NEW_FAILED=\"${NEW_FAILED}${line}\\n\""),
        String::from("    fi"),
        String::from("  done <<EOF_FAILED"),
        String::from("$FAILED"),
        String::from("EOF_FAILED"),
        String::from("fi"),
        String::from("if [ -n \"$NEW_FAILED\" ]; then"),
        String::from("  echo \"ERROR: failed systemd units detected:\" >&2"),
        String::from("  printf \"%b\" \"$NEW_FAILED\" >&2"),
        String::from("  exit 1"),
        String::from("fi"),
        String::from("echo \"OK   no new failed systemd units\""),
    ]);
    if host != "britton-desktop" {
        lines.extend(
            [
                "if systemctl cat herdr-kiln.service >/dev/null 2>&1; then",
                "  ENABLED=\"$(systemctl is-enabled herdr-kiln.service 2>/dev/null || true)\"",
                "  ACTIVE=\"$(systemctl is-active herdr-kiln.service 2>/dev/null || true)\"",
                "  if [ \"$ENABLED\" = \"enabled\" ] || [ \"$ACTIVE\" = \"active\" ]; then",
                "    if [ \"$ACTIVE\" != \"active\" ]; then",
                "      echo \"ERROR: herdr-kiln.service is $ACTIVE (enabled=$ENABLED)\" >&2",
                "      exit 1",
                "    fi",
                "    echo \"OK   herdr-kiln.service is active\"",
                "  fi",
                "fi",
            ]
            .into_iter()
            .map(ToOwned::to_owned),
        );
    }
    if auto_confirm_guard {
        for gl in build_deploy_guard_confirm_script(false, false).lines() {
            lines.push(gl.to_owned());
        }
    }
    format!("{}\n", lines.join("\n"))
}

#[must_use]
pub fn build_canary_slo_script(ignore_failed: &[String]) -> String {
    let ignore_list = ignore_failed
        .iter()
        .filter(|u| !CRITICAL_UNIT_PREFIXES.iter().any(|p| u.starts_with(p)))
        .map(|u| shell_quote(u))
        .collect::<Vec<_>>()
        .join(" ");
    let lines = [
        String::from("set -eu"),
        String::from(
            "UNHEALTHY=\"$(systemctl list-units --type=service --state=failed,activating --no-legend --plain 2>/dev/null | awk 'NF >= 4 && ($4 == \"failed\" || $4 == \"auto-restart\") {print $1 \" \" $4}' || true)\"",
        ),
        String::from("NEW_UNHEALTHY=\"\""),
        String::from("if [ -n \"$UNHEALTHY\" ]; then"),
        String::from("  while IFS= read -r line; do"),
        String::from("    [ -n \"$line\" ] || continue"),
        String::from("    unit=\"$(printf \"%s\\n\" \"$line\" | awk '{print $1}')\""),
        String::from("    ignored=0"),
        format!("    for pre in {ignore_list}; do"),
        String::from("      if [ \"$unit\" = \"$pre\" ]; then ignored=1; break; fi"),
        String::from("    done"),
        String::from("    if [ \"$ignored\" -eq 0 ]; then"),
        String::from("      NEW_UNHEALTHY=\"${NEW_UNHEALTHY}${line}\\n\""),
        String::from("    fi"),
        String::from("  done <<EOF_SLO"),
        String::from("$UNHEALTHY"),
        String::from("EOF_SLO"),
        String::from("fi"),
        String::from("if [ -n \"$NEW_UNHEALTHY\" ]; then"),
        String::from("  echo \"ERROR: canary SLO check failed (failed/auto-restart units):\" >&2"),
        String::from("  printf \"%b\" \"$NEW_UNHEALTHY\" >&2"),
        String::from("  exit 1"),
        String::from("fi"),
        String::from("echo \"OK   canary SLO zero new failed/auto-restart units\""),
    ];
    format!("{}\n", lines.join("\n"))
}

pub fn resolve_fleet_canary_targets(
    primary_host: &str,
    fleet_hosts_raw: Option<&str>,
) -> Result<Vec<String>, DeployError> {
    if let Some(raw) = fleet_hosts_raw {
        let mut seen = BTreeSet::new();
        seen.insert(primary_host.to_owned());
        let mut targets = Vec::new();
        for part in raw.split(',') {
            let item = part.trim();
            if item.is_empty() {
                continue;
            }
            let validated = validate_host(item)?;
            if seen.insert(validated.clone()) {
                targets.push(validated);
            }
        }
        return Ok(targets);
    }
    if primary_host == "britton-desktop" {
        Ok(vec![String::from("aspen3")])
    } else {
        Ok(Vec::new())
    }
}

/// Health state of a host/voter observed from the Kiln Fleet control plane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaftHostHealth {
    pub healthy: bool,
    pub detail: Option<String>,
}

impl RaftHostHealth {
    #[must_use]
    pub fn healthy() -> Self {
        Self {
            healthy: true,
            detail: None,
        }
    }

    #[must_use]
    pub fn unhealthy(detail: impl Into<String>) -> Self {
        Self {
            healthy: false,
            detail: Some(detail.into()),
        }
    }
}

/// Pure snapshot of Raft cluster topology and voter health used to plan or gate
/// `--raft-rolling` deployments without network/SSH dependencies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaftClusterSnapshot {
    pub leader: Option<String>,
    pub ambiguous_leaders: Vec<String>,
    pub voters: Vec<String>,
    pub has_quorum: bool,
    pub leader_ready: bool,
    pub control_plane_healthy: Option<bool>,
    pub isolated: bool,
    pub apply_halted: Option<String>,
    pub per_host_health: BTreeMap<String, RaftHostHealth>,
}

/// Merge incoming host health into `map` using logical AND so an `unhealthy`
/// verdict from any source is NEVER overwritten by a `healthy` verdict.
fn merge_host_health(
    map: &mut BTreeMap<String, RaftHostHealth>,
    host: String,
    incoming: RaftHostHealth,
) {
    match map.get_mut(&host) {
        Some(existing) => {
            let combined_healthy = existing.healthy && incoming.healthy;
            let combined_detail = if combined_healthy {
                None
            } else {
                match (existing.detail.take(), incoming.detail) {
                    (Some(a), Some(b)) if a != b => Some(format!("{a}; {b}")),
                    (Some(a), _) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => Some(String::from("unhealthy")),
                }
            };
            existing.healthy = combined_healthy;
            existing.detail = combined_detail;
        }
        None => {
            map.insert(host, incoming);
        }
    }
}

/// Cluster role of a host inside a planned `--raft-rolling` sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RaftRollRole {
    Follower,
    NonVoter,
    Leader,
}

impl RaftRollRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Follower => "follower",
            Self::NonVoter => "non-voter",
            Self::Leader => "leader",
        }
    }
}

/// One ordered host step inside a `--raft-rolling` rollout plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaftRollStep {
    pub host: String,
    pub role: RaftRollRole,
}

/// Validated, deterministic followers-first, leader-last rolling deployment plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaftRollingPlan {
    pub leader: String,
    pub voters: Vec<String>,
    pub steps: Vec<RaftRollStep>,
}

/// Resolve optional explicit target hosts from positional `<host>` and `--raft-hosts CSV`.
///
/// Special placeholder names (`""`, `"all"`, `"cluster"`, `"raft"`) are treated as
/// "select all voters from Raft cluster topology" when `--raft-hosts` is omitted.
pub fn resolve_raft_target_hosts(
    primary_host: &str,
    raft_hosts_raw: Option<&str>,
) -> Result<Vec<String>, DeployError> {
    let mut seen = BTreeSet::new();
    let mut targets = Vec::new();
    let trimmed_primary = primary_host.trim();
    if !trimmed_primary.is_empty() && !matches!(trimmed_primary, "all" | "cluster" | "raft") {
        let validated = validate_host(trimmed_primary)?;
        if seen.insert(validated.clone()) {
            targets.push(validated);
        }
    }
    if let Some(raw) = raft_hosts_raw {
        let mut added_from_flag = 0usize;
        for part in raw.split(',') {
            let item = part.trim();
            if item.is_empty() {
                continue;
            }
            let validated = validate_host(item)?;
            added_from_flag = added_from_flag.saturating_add(1);
            if seen.insert(validated.clone()) {
                targets.push(validated);
            }
        }
        if added_from_flag == 0 {
            return Err(DeployError::new(
                format!("invalid --raft-hosts {raw:?}: must specify at least one host"),
                2,
            ));
        }
    }
    Ok(targets)
}

/// Parse Kiln Fleet `/v1/health` (or `/v1/status`) plus optional `/v1/machines` JSON
/// into a [`RaftClusterSnapshot`].
pub fn parse_raft_cluster_snapshot(
    health_json: &Value,
    machines_json: Option<&Value>,
) -> Result<RaftClusterSnapshot, DeployError> {
    let cluster = health_json
        .pointer("/control_plane/cluster")
        .or_else(|| health_json.get("cluster"))
        .and_then(Value::as_object)
        .ok_or_else(|| {
            DeployError::new(
                "cannot parse Raft cluster topology: missing 'control_plane.cluster' or 'cluster' object",
                1,
            )
        })?;

    if cluster.get("enabled").and_then(Value::as_bool) == Some(false) {
        return Err(DeployError::new(
            "refusing --raft-rolling: Raft cluster mode is disabled on control plane",
            1,
        ));
    }

    let role = cluster
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let has_quorum = cluster
        .get("has_quorum")
        .or_else(|| cluster.get("quorum"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let leader_ready = if role == "leader" {
        cluster
            .get("leader_ready")
            .and_then(Value::as_bool)
            .unwrap_or(true)
    } else {
        true
    };
    let control_plane_healthy = health_json
        .pointer("/control_plane/healthy")
        .or_else(|| health_json.get("healthy"))
        .and_then(Value::as_bool);
    let isolated = cluster
        .get("isolated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let apply_halted = cluster
        .get("apply_halted")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut leader = cluster
        .get("leader_id")
        .or_else(|| cluster.get("leader"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if leader.is_none() && role == "leader" {
        leader = cluster
            .get("node_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
    }

    let ambiguous_leaders: Vec<String> = cluster
        .get("ambiguous_leaders")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let mut voters_set = BTreeSet::new();
    if let Some(arr) = cluster.get("voters").and_then(Value::as_array) {
        for item in arr {
            if let Some(v) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                voters_set.insert(v.to_owned());
            }
        }
    }
    let voters: Vec<String> = voters_set.into_iter().collect();

    let mut per_host_health: BTreeMap<String, RaftHostHealth> = BTreeMap::new();

    // 1. Optional explicit per_host_health map on cluster or top-level status payload.
    let explicit_health = cluster
        .get("per_host_health")
        .or_else(|| health_json.get("per_host_health"))
        .and_then(Value::as_object);
    if let Some(map) = explicit_health {
        for (host, val) in map {
            let entry = match val {
                Value::Bool(ok) => RaftHostHealth {
                    healthy: *ok,
                    detail: (!*ok).then(|| String::from("unhealthy")),
                },
                Value::String(s) => {
                    let ok = matches!(
                        s.to_ascii_lowercase().as_str(),
                        "available" | "healthy" | "ok"
                    );
                    RaftHostHealth {
                        healthy: ok,
                        detail: (!ok).then(|| s.clone()),
                    }
                }
                Value::Object(obj) => {
                    let ok = obj
                        .get("healthy")
                        .and_then(Value::as_bool)
                        .or_else(|| {
                            obj.get("health").and_then(Value::as_str).map(|s| {
                                matches!(
                                    s.to_ascii_lowercase().as_str(),
                                    "available" | "healthy" | "ok"
                                )
                            })
                        })
                        .unwrap_or(false);
                    let detail = obj
                        .get("detail")
                        .or_else(|| obj.get("reason"))
                        .or_else(|| obj.get("health"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    RaftHostHealth {
                        healthy: ok,
                        detail: if ok { None } else { detail },
                    }
                }
                _ => RaftHostHealth::unhealthy("invalid health entry"),
            };
            merge_host_health(&mut per_host_health, host.clone(), entry);
        }
    }

    // 2. `/v1/machines` machine list (or embedded `machines` array on `/v1/status`).
    let machines_arr = machines_json
        .and_then(|v| v.get("machines").or(Some(v)))
        .or_else(|| health_json.get("machines"))
        .and_then(Value::as_array);
    if let Some(arr) = machines_arr {
        for entry in arr {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let Some(name) = obj
                .get("machine")
                .or_else(|| obj.get("host"))
                .or_else(|| obj.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let health_str = obj.get("health").and_then(Value::as_str);
            let ok = obj
                .get("healthy")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| {
                    health_str.is_some_and(|s| {
                        matches!(
                            s.to_ascii_lowercase().as_str(),
                            "available" | "healthy" | "ok"
                        )
                    })
                });
            let detail = if ok {
                None
            } else {
                health_str
                    .map(ToOwned::to_owned)
                    .or_else(|| Some(String::from("unhealthy")))
            };
            merge_host_health(
                &mut per_host_health,
                name.to_owned(),
                RaftHostHealth {
                    healthy: ok,
                    detail,
                },
            );
        }
    }

    // 3. Merge health of the reporting node itself with logical AND (never overwriting
    // an unhealthy verdict, and always propagating control_plane.healthy / isolated).
    if let Some(self_node) = cluster
        .get("node_id")
        .or_else(|| health_json.get("machine"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let cp_ok = control_plane_healthy != Some(false);
        let ok = cp_ok && !isolated && apply_halted.is_none();
        merge_host_health(
            &mut per_host_health,
            self_node.to_owned(),
            RaftHostHealth {
                healthy: ok,
                detail: if ok {
                    None
                } else if isolated {
                    Some(String::from("isolated"))
                } else if let Some(ref halted) = apply_halted {
                    Some(format!("apply_halted: {halted}"))
                } else {
                    Some(String::from("control_plane unhealthy"))
                },
            },
        );
    }

    Ok(RaftClusterSnapshot {
        leader,
        ambiguous_leaders,
        voters,
        has_quorum,
        leader_ready,
        control_plane_healthy,
        isolated,
        apply_halted,
        per_host_health,
    })
}

fn validate_raft_cluster_healthy(
    snapshot: &RaftClusterSnapshot,
    context: &str,
) -> Result<(String, Vec<String>), DeployError> {
    if snapshot.control_plane_healthy == Some(false) {
        return Err(DeployError::new(
            format!("{context}: control plane reports unhealthy (control_plane.healthy=false)"),
            1,
        ));
    }
    if snapshot.isolated {
        return Err(DeployError::new(
            format!("{context}: Raft voter is isolated (cluster.isolated=true)"),
            1,
        ));
    }
    if !snapshot.has_quorum {
        return Err(DeployError::new(
            format!("{context}: Raft cluster does not have quorum (has_quorum=false)"),
            1,
        ));
    }
    if let Some(ref halted) = snapshot.apply_halted
        && !halted.trim().is_empty()
    {
        return Err(DeployError::new(
            format!("{context}: Raft apply is halted ({halted})"),
            1,
        ));
    }
    if !snapshot.leader_ready {
        return Err(DeployError::new(
            format!("{context}: Raft leader is not ready (leader_ready=false)"),
            1,
        ));
    }
    if !snapshot.ambiguous_leaders.is_empty() {
        return Err(DeployError::new(
            format!(
                "{context}: ambiguous Raft leaders observed ({})",
                snapshot.ambiguous_leaders.join(", ")
            ),
            1,
        ));
    }
    let mut voters_set = BTreeSet::new();
    for voter in &snapshot.voters {
        let trimmed = voter.trim();
        if !trimmed.is_empty() {
            voters_set.insert(trimmed.to_owned());
        }
    }
    if voters_set.is_empty() {
        return Err(DeployError::new(
            format!("{context}: Raft cluster topology has no voters"),
            1,
        ));
    }
    let Some(leader) = snapshot
        .leader
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(DeployError::new(
            format!("{context}: Raft cluster has no elected leader"),
            1,
        ));
    };
    if !voters_set.contains(leader) {
        return Err(DeployError::new(
            format!(
                "{context}: reported Raft leader {leader:?} is not a member of voters ({:?})",
                voters_set
            ),
            1,
        ));
    }
    for voter in &voters_set {
        match snapshot.per_host_health.get(voter) {
            Some(h) if h.healthy => {}
            Some(h) => {
                let detail = h.detail.as_deref().unwrap_or("unhealthy");
                return Err(DeployError::new(
                    format!("{context}: Raft voter {voter} is unhealthy ({detail})"),
                    1,
                ));
            }
            None => {
                return Err(DeployError::new(
                    format!("{context}: Raft voter {voter} has no health report"),
                    1,
                ));
            }
        }
    }
    Ok((leader.to_owned(), voters_set.into_iter().collect()))
}

/// Pure deterministic planner for `--raft-rolling`:
/// orders target hosts **followers-first, leader-last**, failing closed if
/// `has_quorum` is false, any voter is unhealthy, or the leader is missing/ambiguous.
pub fn plan_raft_rolling_deploy(
    target_hosts: &[String],
    snapshot: &RaftClusterSnapshot,
) -> Result<RaftRollingPlan, DeployError> {
    let (leader, voters) = validate_raft_cluster_healthy(snapshot, "refusing --raft-rolling")?;
    let voter_set: BTreeSet<&str> = voters.iter().map(String::as_str).collect();

    let requested: Vec<String> = if target_hosts.is_empty() {
        voters.clone()
    } else {
        let mut seen = BTreeSet::new();
        let mut deduped = Vec::new();
        for host in target_hosts {
            let validated = validate_host(host.trim())?;
            if seen.insert(validated.clone()) {
                deduped.push(validated);
            }
        }
        deduped
    };

    if requested.is_empty() {
        return Err(DeployError::new(
            "refusing --raft-rolling: no target hosts to deploy",
            2,
        ));
    }

    let mut followers = Vec::new();
    let mut non_voters = Vec::new();
    let mut include_leader = false;

    for host in requested {
        if let Some(h) = snapshot.per_host_health.get(&host)
            && !h.healthy
        {
            let detail = h.detail.as_deref().unwrap_or("unhealthy");
            return Err(DeployError::new(
                format!("refusing --raft-rolling: target host {host} is unhealthy ({detail})"),
                1,
            ));
        }
        if host == leader {
            include_leader = true;
        } else if voter_set.contains(host.as_str()) {
            followers.push(host);
        } else {
            non_voters.push(host);
        }
    }

    followers.sort();
    non_voters.sort();

    let mut steps = Vec::with_capacity(
        followers
            .len()
            .saturating_add(non_voters.len())
            .saturating_add(usize::from(include_leader)),
    );
    for host in followers {
        steps.push(RaftRollStep {
            host,
            role: RaftRollRole::Follower,
        });
    }
    for host in non_voters {
        steps.push(RaftRollStep {
            host,
            role: RaftRollRole::NonVoter,
        });
    }
    if include_leader {
        steps.push(RaftRollStep {
            host: leader.clone(),
            role: RaftRollRole::Leader,
        });
    }

    Ok(RaftRollingPlan {
        leader,
        voters,
        steps,
    })
}

/// Pure inter-step gate checked after upgrading `completed_host` and before advancing
/// to the next follower or the leader.
pub fn check_raft_rolling_step_gate(
    completed_host: &str,
    snapshot: &RaftClusterSnapshot,
) -> Result<(), DeployError> {
    let context = format!("raft-rolling post-step gate failed after {completed_host}");
    let _ = validate_raft_cluster_healthy(snapshot, &context)?;
    match snapshot.per_host_health.get(completed_host) {
        Some(h) if h.healthy => Ok(()),
        Some(h) => {
            let detail = h.detail.as_deref().unwrap_or("unhealthy");
            Err(DeployError::new(
                format!("{context}: upgraded host {completed_host} is unhealthy ({detail})"),
                1,
            ))
        }
        None => Err(DeployError::new(
            format!("{context}: upgraded host {completed_host} is not reporting healthy"),
            1,
        )),
    }
}

/// Format a human-readable `--dry-run` plan for `--raft-rolling`.
#[must_use]
pub fn format_raft_rolling_dry_run_plan(
    plan: &RaftRollingPlan,
    preflight: &BTreeMap<String, String>,
    claims_url: &str,
    backend: &str,
) -> String {
    let repo = preflight.get("repo").map(String::as_str).unwrap_or("");
    let branch = preflight.get("branch").map(String::as_str).unwrap_or("");
    let dirty = preflight.get("dirty").map(String::as_str).unwrap_or("");
    let order_csv: Vec<&str> = plan.steps.iter().map(|s| s.host.as_str()).collect();
    let mut lines = vec![
        format!(
            "DRY-RUN RAFT-ROLLING DEPLOY PLAN (backend={backend}, leader={}, voters={})",
            plan.leader,
            plan.voters.join(",")
        ),
        format!("preflight: repo={repo} branch={branch} dirty={dirty}"),
        format!(
            "quorum-gate: GET {}/v1/health + /v1/machines (has_quorum=true, all voters healthy)",
            claims_url.trim_end_matches('/')
        ),
        format!(
            "order (followers-first, leader-last): {}",
            order_csv.join(" -> ")
        ),
    ];
    for (idx, step) in plan.steps.iter().enumerate() {
        let num = idx.saturating_add(1);
        lines.push(format!(
            "  {num}. deploy {} [role={}] -> post-step Raft quorum & host health gate",
            step.host,
            step.role.as_str()
        ));
    }
    format!("{}\n", lines.join("\n"))
}

pub fn build_microvm_gate_cmd(
    template: &str,
    host: &str,
    closure_path: Option<&str>,
) -> Result<Vec<String>, DeployError> {
    let tokens = shell_split(template)
        .map_err(|e| DeployError::new(format!("invalid --microvm-gate-cmd: {e}"), 2))?;
    if tokens.is_empty() {
        return Err(DeployError::new(
            "invalid --microvm-gate-cmd: command must not be empty",
            2,
        ));
    }
    let has_closure_placeholder = tokens.iter().any(|t| t.contains("{closure}"));
    let mut rendered = Vec::with_capacity(tokens.len().saturating_add(1));
    for tok in tokens {
        let mut expanded = tok.replace("{host}", host);
        if let Some(cp) = closure_path {
            expanded = expanded.replace("{closure}", cp);
        }
        rendered.push(expanded);
    }
    if let Some(cp) = closure_path
        && !has_closure_placeholder
    {
        rendered.push(cp.to_owned());
    }
    Ok(rendered)
}

#[must_use]
pub fn build_kiln_microvm_gate_cmd(kiln_bin: &str, host: &str, closure_path: &str) -> Vec<String> {
    vec![
        kiln_bin.to_owned(),
        String::from("microvm-gate"),
        closure_path.to_owned(),
        String::from("--host"),
        host.to_owned(),
        String::from("--json"),
    ]
}

/// Build the `kiln machine drain <host> --evacuate --json` pre-deploy evacuation command.
#[must_use]
pub fn build_kiln_machine_drain_cmd(
    kiln_bin: &str,
    host: &str,
    claims_url: &str,
    dry_run: bool,
) -> Vec<String> {
    let mut cmd = vec![
        kiln_bin.to_owned(),
        String::from("machine"),
        String::from("drain"),
        host.to_owned(),
        String::from("--evacuate"),
        String::from("--json"),
        String::from("--server"),
        claims_url.to_owned(),
    ];
    if dry_run {
        cmd.push(String::from("--dry-run"));
    }
    cmd
}

/// Input parameters for constructing a deterministic deploy receipt.
#[derive(Debug, Clone)]
pub struct DeployReceiptInput<'a> {
    pub host: &'a str,
    pub git_commit: Option<&'a str>,
    pub prev_gen: &'a str,
    pub target_gen: Option<&'a str>,
    pub claim_identity: Option<&'a str>,
    pub fence: Option<i64>,
    pub smoke_passed: bool,
    pub slo_url: Option<&'a str>,
    pub now_utc_secs: Option<i64>,
}

/// Build a deterministic `kiln.deploy-receipt.v1` JSON object with canonical SHA-256 digest.
#[must_use]
pub fn build_deploy_receipt(input: &DeployReceiptInput<'_>) -> Value {
    let secs = input.now_utc_secs.unwrap_or_else(now_utc_secs);
    let timestamp_utc = format_utc_iso8601(secs);

    let mut payload = Map::new();
    payload.insert(
        String::from("claim_identity"),
        input
            .claim_identity
            .map_or(Value::Null, |s| Value::String(s.to_owned())),
    );
    payload.insert(
        String::from("fence"),
        input.fence.map_or(Value::Null, Value::from),
    );
    payload.insert(
        String::from("git_commit"),
        input
            .git_commit
            .map_or(Value::Null, |s| Value::String(s.to_owned())),
    );
    payload.insert(String::from("host"), Value::String(input.host.to_owned()));
    payload.insert(
        String::from("prev_gen"),
        Value::String(input.prev_gen.to_owned()),
    );
    payload.insert(
        String::from("schema"),
        Value::String(String::from(DEPLOY_RECEIPT_SCHEMA)),
    );
    payload.insert(
        String::from("slo_url"),
        input
            .slo_url
            .map_or(Value::Null, |s| Value::String(s.to_owned())),
    );
    payload.insert(
        String::from("smoke_passed"),
        Value::Bool(input.smoke_passed),
    );
    payload.insert(
        String::from("target_gen"),
        input
            .target_gen
            .map_or(Value::Null, |s| Value::String(s.to_owned())),
    );
    payload.insert(String::from("timestamp_utc"), Value::String(timestamp_utc));

    let canonical = serde_json::to_string(&Value::Object(payload.clone())).unwrap_or_default();
    let digest = sha256_hex(canonical.as_bytes());
    payload.insert(String::from("receipt_sha256"), Value::String(digest));
    Value::Object(payload)
}

#[must_use]
pub fn receipt_filename(receipt: &Value) -> String {
    let raw_ts = receipt
        .get("timestamp_utc")
        .and_then(Value::as_str)
        .unwrap_or("00000000T000000Z");
    let ts_compact = raw_ts.replace(['-', ':'], "");
    let host = receipt
        .get("host")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let digest_full = receipt
        .get("receipt_sha256")
        .and_then(Value::as_str)
        .unwrap_or("000000000000");
    let digest_prefix = digest_full.get(..12).unwrap_or(digest_full);
    format!("{ts_compact}-{host}-{digest_prefix}.json")
}

pub fn write_deploy_receipt(receipt_dir: &str, receipt: &Value) -> Result<String, DeployError> {
    let expanded_dir = expand_tilde(receipt_dir);
    fs::create_dir_all(&expanded_dir).map_err(|e| {
        DeployError::new(
            format!(
                "failed to create receipt directory {}: {e}",
                expanded_dir.display()
            ),
            1,
        )
    })?;
    let final_path = expanded_dir.join(receipt_filename(receipt));
    let encoded = format!(
        "{}\n",
        serde_json::to_string_pretty(receipt)
            .map_err(|e| DeployError::new(format!("failed to serialize receipt: {e}"), 1))?
    );
    let tmp_name = format!(
        ".receipt-{}-{}.tmp",
        std::process::id(),
        super::common::now_utc_ms()
    );
    let tmp_path = expanded_dir.join(tmp_name);

    let write_res = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)?;
        file.write_all(encoded.as_bytes())?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, &final_path)?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(DeployError::new(
            format!(
                "failed to write deploy receipt to {}: {err}",
                final_path.display()
            ),
            1,
        ));
    }
    Ok(final_path.to_string_lossy().into_owned())
}

/// Inputs for formatting a dry-run deploy plan.
#[derive(Debug, Clone)]
pub struct DryRunPlanInput<'a> {
    pub host: &'a str,
    pub preflight: &'a BTreeMap<String, String>,
    pub ssh_dest: &'a str,
    pub is_local: bool,
    pub claims_url: &'a str,
    pub claim_payload: Option<&'a Value>,
    pub build_cmd: &'a [String],
    pub skip_smoke: bool,
    pub backend: &'a str,
    pub clan_cmd: Option<&'a [String]>,
    pub onix_cmd: Option<&'a [String]>,
    pub confirm_guard: bool,
    pub require_deploy_guard: bool,
    pub require_fence: bool,
    pub drain_cmd: Option<&'a str>,
    pub microvm_gate_cmd: Option<&'a str>,
    pub fleet_canary_targets: &'a [String],
    pub slo_url: Option<&'a str>,
    pub allow_session_restart: bool,
    pub rollback_timer_secs: u64,
}

#[must_use]
pub fn compute_renew_interval_seconds(lease_minutes: i64) -> f64 {
    ((lease_minutes as f64) * 60.0 / RENEW_INTERVAL_DIVISOR).max(1.0)
}

#[must_use]
pub fn format_dry_run_plan(input: &DryRunPlanInput<'_>) -> String {
    let repo = input
        .preflight
        .get("repo")
        .map(String::as_str)
        .unwrap_or("");
    let branch = input
        .preflight
        .get("branch")
        .map(String::as_str)
        .unwrap_or("");
    let dirty = input
        .preflight
        .get("dirty")
        .map(String::as_str)
        .unwrap_or("");
    let mut lines = vec![
        format!(
            "DRY-RUN DEPLOY PLAN for host={} (backend={})",
            input.host, input.backend
        ),
        format!("1. preflight: repo={repo} branch={branch} dirty={dirty}"),
    ];

    let claims_base = input.claims_url.trim_end_matches('/');
    if let Some(payload) = input.claim_payload {
        let json_str = serde_json::to_string(payload).unwrap_or_default();
        lines.push(format!(
            "2. claim: POST {claims_base}/v1/claims/acquire payload={json_str}"
        ));
        if input.require_fence {
            lines.push(format!(
                "   require-fence: assert positive fence matching '{} system' before switch",
                input.host
            ));
        }
        let lease_mins = payload
            .get("lease_secs")
            .and_then(Value::as_i64)
            .map(|secs| (secs / 60).max(1))
            .or_else(|| payload.get("lease_minutes").and_then(Value::as_i64))
            .unwrap_or(DEFAULT_LEASE_MINUTES);
        let renew_every = compute_renew_interval_seconds(lease_mins) as i64;
        lines.push(format!(
            "   auto-renew: POST {claims_base}/v1/claims/renew every {renew_every}s"
        ));
    } else {
        lines.push(String::from("2. claim: skipped (--no-claim)"));
    }

    let ssh_cmd_str = shell_join(&build_ssh_command(input.ssh_dest));
    let mut step_num: usize = 3;
    if let Some(drain) = input.drain_cmd {
        lines.push(format!("{step_num}. pre-deploy drain: {drain}"));
        step_num = step_num.saturating_add(1);
    }
    if input.backend == "onix"
        && let Some(onix_cmd) = input.onix_cmd
    {
        if let Some(gate) = input.microvm_gate_cmd {
            lines.push(format!("{step_num}. microvm-gate: {gate}"));
            step_num = step_num.saturating_add(1);
        }
        if input.allow_session_restart {
            lines.push(format!(
                "{step_num}. pre-switch suicide lint: skipped (--allow-session-restart)"
            ));
        } else {
            lines.push(format!(
                "{step_num}. pre-switch suicide lint via {ssh_cmd_str}: verify rex.service, sshd.service, tailscaled.service"
            ));
        }
        step_num = step_num.saturating_add(1);
        lines.push(format!(
            "{step_num}. capture PREV_GEN & baseline failed units via {ssh_cmd_str}"
        ));
        step_num = step_num.saturating_add(1);
        lines.push(format!(
            "{step_num}. onix deploy (build + transfer + activate): {}",
            shell_join(onix_cmd)
        ));
        step_num = step_num.saturating_add(1);
    } else if input.backend == "clan"
        && let Some(clan_cmd) = input.clan_cmd
    {
        if let Some(gate) = input.microvm_gate_cmd {
            lines.push(format!("{step_num}. microvm-gate: {gate}"));
            step_num = step_num.saturating_add(1);
        }
        lines.push(format!(
            "{step_num}. capture PREV_GEN & baseline failed units via {ssh_cmd_str}"
        ));
        step_num = step_num.saturating_add(1);
        if input.rollback_timer_secs > 0 {
            lines.push(format!(
                "{step_num}. arm dead-man rollback timer via {ssh_cmd_str}: systemd-run --on-active={}s --unit=onix-deploy-rollback-<id>",
                input.rollback_timer_secs
            ));
            step_num = step_num.saturating_add(1);
        }
        lines.push(format!(
            "{step_num}. clan deploy (vars + build + copy + switch): {}",
            shell_join(clan_cmd)
        ));
        step_num = step_num.saturating_add(1);
    } else {
        lines.push(format!(
            "{step_num}. nix build: {}",
            shell_join(input.build_cmd)
        ));
        step_num = step_num.saturating_add(1);
        if let Some(gate) = input.microvm_gate_cmd {
            let gate_display = if gate.contains("<TARGET>") || gate.contains("{closure}") {
                gate.to_owned()
            } else {
                format!("{gate} <TARGET>")
            };
            lines.push(format!("{step_num}. microvm-gate: {gate_display}"));
            step_num = step_num.saturating_add(1);
        }
        if !input.is_local {
            lines.push(format!(
                "{step_num}. nix copy: {}",
                shell_join(&build_nix_copy_cmd(input.ssh_dest, "<TARGET>"))
            ));
            step_num = step_num.saturating_add(1);
        }
        if input.allow_session_restart {
            lines.push(format!(
                "{step_num}. pre-switch suicide lint: skipped (--allow-session-restart)"
            ));
        } else {
            lines.push(format!(
                "{step_num}. pre-switch suicide lint via {ssh_cmd_str}: verify rex.service, sshd.service, tailscaled.service"
            ));
        }
        step_num = step_num.saturating_add(1);
        if input.rollback_timer_secs > 0 {
            lines.push(format!(
                "{step_num}. arm dead-man rollback timer via {ssh_cmd_str}: systemd-run --on-active={}s --unit=onix-deploy-rollback-<id>",
                input.rollback_timer_secs
            ));
            step_num = step_num.saturating_add(1);
        }
        lines.push(format!(
            "{step_num}. capture PREV_GEN & detached switch via {ssh_cmd_str}:"
        ));
        lines.push(String::from(
            "   PREV_GEN=$(readlink -f /nix/var/nix/profiles/system)",
        ));
        lines.push(String::from(
            "   systemd-run --unit=onix-deploy-switch-<id> --property=StandardOutput=journal --property=StandardError=journal ...",
        ));
        step_num = step_num.saturating_add(1);
    }

    if input.skip_smoke {
        lines.push(format!("{step_num}. smoke: skipped (--skip-smoke)"));
    } else {
        lines.push(format!("{step_num}. smoke via {ssh_cmd_str}:"));
        for sline in build_smoke_script(input.host, &[], false, true)
            .trim()
            .lines()
        {
            lines.push(format!("   {sline}"));
        }
        step_num = step_num.saturating_add(1);
        if input.backend == "onix" {
            lines.push(format!(
                "{step_num}. on smoke failure: halt and preserve OnixOS generation rollback path (no nix-env on Nix-free host)"
            ));
        } else {
            lines.push(format!(
                "{step_num}. auto-rollback on smoke failure: nix-env -p /nix/var/nix/profiles/system --set \"$PREV_GEN\" && \"$PREV_GEN/bin/switch-to-configuration\" switch"
            ));
        }
    }

    if input.slo_url.is_some() || !input.fleet_canary_targets.is_empty() {
        step_num = step_num.saturating_add(1);
        let slo_note = input
            .slo_url
            .map_or_else(String::new, |u| format!(" + HTTP 200 {u}"));
        lines.push(format!(
            "{step_num}. canary SLO gate: zero new failed/auto-restart units{slo_note}"
        ));
    }

    if input.rollback_timer_secs > 0 && input.backend != "onix" {
        step_num = step_num.saturating_add(1);
        lines.push(format!(
            "{step_num}. disarm dead-man rollback timer via {ssh_cmd_str}: systemctl stop onix-deploy-rollback-<id>.timer"
        ));
    }

    if !input.fleet_canary_targets.is_empty() {
        step_num = step_num.saturating_add(1);
        lines.push(format!(
            "{step_num}. fleet-canary lockstep rollout (only if primary green): {}",
            input.fleet_canary_targets.join(", ")
        ));
    }

    if input.confirm_guard || input.require_deploy_guard {
        step_num = step_num.saturating_add(1);
        lines.push(format!(
            "{step_num}. confirm deploy-guard via {ssh_cmd_str}:"
        ));
        for gline in build_deploy_guard_confirm_script(input.require_deploy_guard, true)
            .trim()
            .lines()
        {
            lines.push(format!("   {gline}"));
        }
    }

    step_num = step_num.saturating_add(1);
    if input.claim_payload.is_some() {
        lines.push(format!(
            "{step_num}. release: POST {claims_base}/v1/claims/release (in try...finally + SIGINT/SIGTERM)"
        ));
    }

    format!("{}\n", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn resolve_default_repo_uses_home_relative_default() {
        let repo = resolve_default_repo_with(|key| match key {
            "HOME" => Some(OsString::from("/tmp/alice-home")),
            _ => None,
        });
        assert_eq!(repo, PathBuf::from("/tmp/alice-home/git/onix-core"));
    }

    #[test]
    fn resolve_default_repo_honors_env_overrides() {
        let repo_dir = resolve_default_repo_with(|key| match key {
            "HOME" => Some(OsString::from("/tmp/alice-home")),
            "ONIX_CORE_DIR" => Some(OsString::from("/srv/onix-core")),
            "ONIX_CORE_REPO" => Some(OsString::from("/srv/ignored")),
            _ => None,
        });
        assert_eq!(repo_dir, PathBuf::from("/srv/onix-core"));

        let repo_legacy = resolve_default_repo_with(|key| match key {
            "HOME" => Some(OsString::from("/tmp/alice-home")),
            "ONIX_CORE_REPO" => Some(OsString::from("/srv/onix-core-legacy")),
            _ => None,
        });
        assert_eq!(repo_legacy, PathBuf::from("/srv/onix-core-legacy"));
    }
}
