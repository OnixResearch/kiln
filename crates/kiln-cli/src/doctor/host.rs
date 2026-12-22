//! Remote/local host forensic diagnostics (`kiln doctor host <host>`).
//!
//! Follows Functional Core / Imperative Shell (FCIS):
//! - Pure core: CLI parsing, single-SSH probe script generation, structured
//!   parsing of probe output and `/v1/claims`, 5-section forensic evaluation,
//!   human-readable and JSON rendering.
//! - Imperative shell: executing the single SSH (or local `sh`) probe and
//!   fetching `/v1/claims` via `ureq`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) const HOST_REPORT_SCHEMA_V1: &str = "kiln.doctor-host-report.v1";
pub(crate) const DEFAULT_CLAIMS_URL: &str = "http://127.0.0.1:8095/v1/claims";
const CLAIMS_HTTP_TIMEOUT_SECS: u64 = 3;
const SSH_CONNECT_TIMEOUT_SECS: u64 = 10;
const COREDUMP_CRIT_BYTES: u64 = 500 * 1024 * 1024;
const COREDUMP_CRIT_COUNT: usize = 10;

pub(crate) const HOST_USAGE: &str = "\
usage: kiln doctor host <host> [--json] [--claims-url URL] [--user UID_OR_NAME]

options:
  <host>                target SSH host (or localhost) to diagnose
  --json                emit machine-readable JSON report on stdout
  --claims-url URL      Kiln claims API base or /v1/claims URL
                        (default: KILN_CLAIMS_URL, KILN_FLEET_SERVER/v1/claims,
                        or http://127.0.0.1:8095/v1/claims)
  --user UID_OR_NAME    target user UID or login name for systemd --user and Rex
  --help, -h            print this text";

const CORE_SYSTEM_UNITS: &[&str] = &[
    "kiln-fleet.service",
    "kiln-web-service.service",
    "kiln-tailnet-proxy.service",
    "kiln-web-proxy-auth.service",
    "rex-tailscale-serve.service",
    "sshd.service",
    "tailscaled.service",
];

const CORE_USER_UNITS: &[&str] = &["rex.service"];

const SECTION_HEADER: &str = "===KILN_HOST_DIAG_V1===";
const SECTION_END: &str = "===KILN_HOST_DIAG_END===";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct HostArgs {
    pub(crate) host: String,
    pub(crate) is_json: bool,
    pub(crate) claims_url: Option<String>,
    pub(crate) user: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Severity {
    Pass,
    Warn,
    Crit,
}

impl Severity {
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Warn => "WARN",
            Self::Crit => "CRIT",
        }
    }

    #[must_use]
    pub(crate) const fn max(self, other: Self) -> Self {
        match (self, other) {
            (Self::Crit, _) | (_, Self::Crit) => Self::Crit,
            (Self::Warn, _) | (_, Self::Warn) => Self::Warn,
            (Self::Pass, Self::Pass) => Self::Pass,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UnitScope {
    System,
    User,
}

impl UnitScope {
    #[must_use]
    const fn label(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UnitKind {
    Service,
    Oneshot,
    Timer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Osc7577Status {
    Trusted,
    Untrusted,
    None,
}

impl Osc7577Status {
    #[must_use]
    const fn label(self) -> &'static str {
        match self {
            Self::Trusted => "trusted",
            Self::Untrusted => "untrusted",
            Self::None => "none",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct SeverityCounts {
    pub(crate) pass: usize,
    pub(crate) warn: usize,
    pub(crate) crit: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct SystemGeneration {
    pub(crate) generation: u64,
    pub(crate) timestamp: Option<String>,
    pub(crate) store_path: String,
    pub(crate) is_current: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct SwitchUnitStatus {
    pub(crate) unit: String,
    pub(crate) source: String,
    pub(crate) active_state: Option<String>,
    pub(crate) sub_state: Option<String>,
    pub(crate) result: Option<String>,
    pub(crate) exit_code: Option<i32>,
    pub(crate) timestamp: Option<String>,
    pub(crate) succeeded: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct NixosSwitchSection {
    pub(crate) severity: Severity,
    pub(crate) summary: String,
    pub(crate) current_system: Option<String>,
    pub(crate) current_generation: Option<u64>,
    pub(crate) current_matches_latest: Option<bool>,
    pub(crate) generations: Vec<SystemGeneration>,
    pub(crate) latest_switch: Option<SwitchUnitStatus>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct InactiveUnit {
    pub(crate) scope: UnitScope,
    pub(crate) unit: String,
    pub(crate) unit_file_state: String,
    pub(crate) active_state: String,
    pub(crate) sub_state: String,
    pub(crate) unit_type: String,
    pub(crate) kind: UnitKind,
    pub(crate) result: String,
    pub(crate) n_restarts: u64,
    pub(crate) is_core: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct EnabledInactiveSection {
    pub(crate) severity: Severity,
    pub(crate) summary: String,
    pub(crate) core_inactive: Vec<InactiveUnit>,
    pub(crate) long_running_inactive: Vec<InactiveUnit>,
    pub(crate) oneshots_and_timers_inactive: Vec<InactiveUnit>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct CrashingUnit {
    pub(crate) scope: UnitScope,
    pub(crate) unit: String,
    pub(crate) active_state: String,
    pub(crate) sub_state: String,
    pub(crate) result: String,
    pub(crate) n_restarts: u64,
    pub(crate) exec_main_status: Option<i32>,
    pub(crate) is_crash_loop: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct CoredumpExeSummary {
    pub(crate) exe: String,
    pub(crate) count: usize,
    pub(crate) total_bytes: u64,
    pub(crate) last_signal: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct CrashLoopSection {
    pub(crate) severity: Severity,
    pub(crate) summary: String,
    pub(crate) crashing_units: Vec<CrashingUnit>,
    pub(crate) coredump_window: String,
    pub(crate) coredump_count: usize,
    pub(crate) coredump_total_bytes: u64,
    pub(crate) coredumps_by_exe: Vec<CoredumpExeSummary>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct RexBlockResume {
    pub(crate) session_id: String,
    pub(crate) session_label: Option<String>,
    pub(crate) block_id: String,
    pub(crate) block_label: Option<String>,
    pub(crate) creator_name: String,
    pub(crate) osc7577_status: Osc7577Status,
    pub(crate) program: Option<String>,
    pub(crate) rule_or_reason: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct RexResumeSection {
    pub(crate) severity: Severity,
    pub(crate) summary: String,
    pub(crate) service_active: String,
    pub(crate) service_substate: Option<String>,
    pub(crate) socket_path: String,
    pub(crate) socket_present: bool,
    pub(crate) rex_bin_present: bool,
    pub(crate) session_count: usize,
    pub(crate) block_count: usize,
    pub(crate) trusted_blocks: usize,
    pub(crate) untrusted_blocks: usize,
    pub(crate) none_blocks: usize,
    pub(crate) probe_note: Option<String>,
    pub(crate) blocks: Vec<RexBlockResume>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct HostClaimCheck {
    pub(crate) identity: Option<String>,
    pub(crate) fence: Option<i64>,
    pub(crate) scope: String,
    pub(crate) is_system_scope: bool,
    pub(crate) holder_tool: String,
    pub(crate) holder_host: String,
    pub(crate) holder_session: String,
    pub(crate) purpose: Option<String>,
    pub(crate) expires_ms: Option<u64>,
    pub(crate) likely_orphaned: bool,
    pub(crate) reason: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct OrphanedClaimsSection {
    pub(crate) severity: Severity,
    pub(crate) summary: String,
    pub(crate) claims_url: String,
    pub(crate) fetch_error: Option<String>,
    pub(crate) host_open_claims: usize,
    pub(crate) active_claims: Vec<HostClaimCheck>,
    pub(crate) orphaned_claims: Vec<HostClaimCheck>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct HostDiagnoseReport {
    pub(crate) schema: String,
    pub(crate) host: String,
    pub(crate) resolved_hostname: Option<String>,
    pub(crate) target_user: Option<String>,
    pub(crate) target_uid: Option<u32>,
    pub(crate) probed_at: Option<String>,
    #[serde(rename = "ok")]
    pub(crate) is_ok: bool,
    pub(crate) overall_severity: Severity,
    pub(crate) summary: SeverityCounts,
    pub(crate) nixos: NixosSwitchSection,
    pub(crate) enabled_inactive: EnabledInactiveSection,
    pub(crate) crash_loops: CrashLoopSection,
    pub(crate) rex: RexResumeSection,
    pub(crate) orphaned_claims: OrphanedClaimsSection,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ProcessEntry {
    pid: u32,
    uid: Option<u32>,
    comm: String,
    args: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct OpenClaimRecord {
    identity: Option<String>,
    fence: Option<i64>,
    scope: String,
    is_system_scope: bool,
    holder_tool: String,
    holder_host: String,
    holder_session: String,
    purpose: Option<String>,
    expires_ms: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CoredumpEntry {
    exe: String,
    size_bytes: u64,
    signal: Option<String>,
}

/// Parse arguments after `kiln doctor host`.
pub(crate) fn parse_host_args(
    arguments: impl Iterator<Item = String>,
) -> Result<super::Action, super::Error> {
    let args: Vec<String> = arguments.collect();
    if args.len() == 1
        && args
            .first()
            .is_some_and(|arg| matches!(arg.as_str(), "--help" | "-h" | "help"))
    {
        return Ok(super::Action::HostHelp);
    }
    if args.is_empty() {
        return Err(super::Error::Usage(HOST_USAGE.to_owned()));
    }

    let mut host: Option<String> = None;
    let mut is_json = false;
    let mut claims_url: Option<String> = None;
    let mut user: Option<String> = None;

    let mut iter = args.into_iter();
    while let Some(token) = iter.next() {
        match token.as_str() {
            "--json" => {
                if is_json {
                    return Err(super::Error::Usage(HOST_USAGE.to_owned()));
                }
                is_json = true;
            }
            "--claims-url" => {
                if claims_url.is_some() {
                    return Err(super::Error::Usage(HOST_USAGE.to_owned()));
                }
                let value = iter
                    .next()
                    .filter(|val| {
                        !val.is_empty()
                            && !val.starts_with("--")
                            && (val.starts_with("http://") || val.starts_with("https://"))
                    })
                    .ok_or_else(|| super::Error::Usage(HOST_USAGE.to_owned()))?;
                claims_url = Some(normalize_claims_url(&value));
            }
            "--user" => {
                if user.is_some() {
                    return Err(super::Error::Usage(HOST_USAGE.to_owned()));
                }
                let value = iter
                    .next()
                    .filter(|val| is_safe_user_token(val))
                    .ok_or_else(|| super::Error::Usage(HOST_USAGE.to_owned()))?;
                user = Some(value);
            }
            "--help" | "-h" => return Err(super::Error::Usage(HOST_USAGE.to_owned())),
            flag if flag.starts_with('-') => {
                return Err(super::Error::Usage(HOST_USAGE.to_owned()));
            }
            positional => {
                if host.is_some() || !is_safe_host_token(positional) {
                    return Err(super::Error::Usage(HOST_USAGE.to_owned()));
                }
                host = Some(positional.to_owned());
            }
        }
    }

    let Some(host) = host else {
        return Err(super::Error::Usage(HOST_USAGE.to_owned()));
    };

    Ok(super::Action::Host(HostArgs {
        host,
        is_json,
        claims_url,
        user,
    }))
}

fn is_safe_host_token(token: &str) -> bool {
    !token.starts_with('-')
        && kiln_types::is_valid_ascii_identifier_with_extra(token, usize::MAX, b".-_@:")
}

fn is_safe_user_token(token: &str) -> bool {
    !token.starts_with('-') && kiln_types::is_valid_safe_id(token, usize::MAX)
}

/// Normalize a Kiln base URL or `/v1/claims` URL to always point to `/v1/claims`.
#[must_use]
pub(crate) fn normalize_claims_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.ends_with("/v1/claims") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/v1/claims")
    }
}

/// Resolve the effective claims URL from explicit CLI override, env vars, or default.
#[must_use]
pub(crate) fn resolve_claims_url(
    cli_override: Option<&str>,
    env_claims_url: Option<&str>,
    env_fleet_server: Option<&str>,
    env_fleet_url: Option<&str>,
) -> String {
    for candidate in [
        cli_override,
        env_claims_url,
        env_fleet_server,
        env_fleet_url,
    ]
    .into_iter()
    .flatten()
    {
        let trimmed = candidate.trim();
        if !trimmed.is_empty()
            && (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        {
            return normalize_claims_url(trimmed);
        }
    }
    DEFAULT_CLAIMS_URL.to_owned()
}

/// Build the single POSIX `sh` probe script executed over SSH (or locally).
///
/// The script never exits early on missing tools (`rex`, `jq`, `coredumpctl`)
/// and never logs secret command lines/environment variables from OSC 7577
/// `program_resume_records`.
#[must_use]
pub(crate) fn build_ssh_probe_script(user_override: Option<&str>) -> String {
    let user_lit = user_override.unwrap_or("");
    format!(
        r#"#!/bin/sh
set +e
PATH="$PATH:/run/current-system/sw/bin:/usr/local/bin:/usr/bin:/bin"
export PATH

REQ_USER='{user_lit}'
CUR_UID=$(id -u 2>/dev/null || echo 0)
TARGET_USER=""
TARGET_UID=""

if [ -n "$REQ_USER" ]; then
  case "$REQ_USER" in
    *[!0-9]*)
      TARGET_USER="$REQ_USER"
      TARGET_UID=$(id -u "$REQ_USER" 2>/dev/null || true)
      ;;
    *)
      TARGET_UID="$REQ_USER"
      TARGET_USER=$(id -nu "$REQ_USER" 2>/dev/null || echo "$REQ_USER")
      ;;
  esac
elif [ "$CUR_UID" -ne 0 ]; then
  TARGET_UID="$CUR_UID"
  TARGET_USER=$(id -un 2>/dev/null || echo "$CUR_UID")
else
  for d in /run/user/*; do
    [ -d "$d" ] || continue
    cand="${{d##*/}}"
    case "$cand" in
      ''|*[!0-9]*) continue ;;
    esac
    if [ "$cand" -ge 1000 ]; then
      if [ -S "$d/rex/server.sock" ]; then
        TARGET_UID="$cand"
        break
      fi
      if [ -z "$TARGET_UID" ] && [ -S "$d/bus" ]; then
        TARGET_UID="$cand"
      fi
    fi
  done
  if [ -n "$TARGET_UID" ]; then
    TARGET_USER=$(id -nu "$TARGET_UID" 2>/dev/null || echo "$TARGET_UID")
  fi
fi

run_user_systemctl() {{
  if [ -z "$TARGET_UID" ]; then
    return 1
  fi
  if [ "$CUR_UID" = "$TARGET_UID" ]; then
    XDG_RUNTIME_DIR="/run/user/$TARGET_UID" \
    DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$TARGET_UID/bus" \
      systemctl --user "$@"
  elif [ -n "$TARGET_USER" ] && [ "$CUR_UID" -eq 0 ]; then
    systemctl -M "${{TARGET_USER}}@.host" --user "$@"
  else
    XDG_RUNTIME_DIR="/run/user/$TARGET_UID" \
    DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$TARGET_UID/bus" \
      systemctl --user "$@"
  fi
}}

run_as_target_user() {{
  if [ -z "$TARGET_UID" ]; then
    return 1
  fi
  if [ "$CUR_UID" = "$TARGET_UID" ]; then
    XDG_RUNTIME_DIR="/run/user/$TARGET_UID" "$@"
  elif [ "$CUR_UID" -eq 0 ] && [ -n "$TARGET_USER" ] && command -v runuser >/dev/null 2>&1; then
    runuser -u "$TARGET_USER" -- env XDG_RUNTIME_DIR="/run/user/$TARGET_UID" PATH="$PATH" "$@"
  elif [ "$CUR_UID" -eq 0 ] && [ -n "$TARGET_USER" ]; then
    su -s /bin/sh "$TARGET_USER" -c 'XDG_RUNTIME_DIR="/run/user/'"$TARGET_UID"'" exec "$@"' -- sh "$@"
  else
    XDG_RUNTIME_DIR="/run/user/$TARGET_UID" "$@"
  fi
}}

printf '%s\n' '{SECTION_HEADER}'

printf '%s\n' '---META---'
HOST_NAME=$(hostname 2>/dev/null || cat /proc/sys/kernel/hostname 2>/dev/null || true)
NOW_ISO=$(date -u +%Y-%m-%dT%H:%M:%SZ 2>/dev/null || true)
printf 'hostname=%s\n' "$HOST_NAME"
printf 'target_user=%s\n' "$TARGET_USER"
printf 'target_uid=%s\n' "$TARGET_UID"
printf 'timestamp=%s\n' "$NOW_ISO"

printf '%s\n' '---CURRENT_SYSTEM---'
readlink -f /run/current-system 2>/dev/null || true

printf '%s\n' '---GENERATIONS---'
for link in /nix/var/nix/profiles/system-*-link; do
  [ -L "$link" ] || continue
  base="${{link##*/}}"
  num="${{base#system-}}"
  num="${{num%-link}}"
  ts=$(stat -c '%y' "$link" 2>/dev/null | awk '{{print $1 "T" substr($2,1,8) $3}}')
  target=$(readlink -f "$link" 2>/dev/null || true)
  printf '%s\t%s\t%s\n' "$num" "$ts" "$target"
done

printf '%s\n' '---SWITCH_UNITS---'
switch_units=$(systemctl list-units --all --no-legend --no-pager 'clan-switch-*' 'onix-deploy-switch-*' 2>/dev/null | awk '{{print $1}}')
if [ -n "$switch_units" ]; then
  systemctl show --no-pager -p Id,LoadState,ActiveState,SubState,Result,ExecMainStatus,StateChangeTimestamp $switch_units 2>/dev/null | awk -F= '
    /^Id=/{{id=substr($0,4)}}
    /^LoadState=/{{ls=substr($0,11)}}
    /^ActiveState=/{{as=substr($0,13)}}
    /^SubState=/{{ss=substr($0,10)}}
    /^Result=/{{r=substr($0,8)}}
    /^ExecMainStatus=/{{ems=substr($0,16)}}
    /^StateChangeTimestamp=/{{sct=substr($0,22)}}
    /^$/{{if(id!="") printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\n", id, ls, as, ss, r, ems, sct; id=""; ls=""; as=""; ss=""; r=""; ems=""; sct=""}}
    END{{if(id!="") printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\n", id, ls, as, ss, r, ems, sct}}
  '
fi

printf '%s\n' '---SWITCH_JOURNAL---'
if command -v timeout >/dev/null 2>&1; then
  timeout 3 journalctl --no-pager -r --since "7 days ago" _PID=1 -g '(clan-switch|onix-deploy-switch)-' -n 20 -o short-iso 2>/dev/null || true
else
  journalctl --no-pager -r --since "7 days ago" _PID=1 -g '(clan-switch|onix-deploy-switch)-' -n 20 -o short-iso 2>/dev/null || true
fi

printf '%s\n' '---SWITCH_RECEIPTS---'
for rc in /run/onix-deploy/*.rc; do
  [ -f "$rc" ] || continue
  base="${{rc##*/}}"
  ts=$(stat -c '%y' "$rc" 2>/dev/null | awk '{{print $1 "T" substr($2,1,8) $3}}')
  val=$(tr -d '\r\n' < "$rc" 2>/dev/null || true)
  printf '%s\t%s\t%s\n' "$base" "$ts" "$val"
done

printf '%s\n' '---SYSTEM_ENABLED_INACTIVE---'
sys_enabled=$(systemctl list-unit-files --state=enabled,enabled-runtime --no-legend --no-pager '*.service' '*.timer' 2>/dev/null | awk '$1 !~ /@\./ {{print $1}}')
if [ -n "$sys_enabled" ]; then
  systemctl show --no-pager -p Id,UnitFileState,ActiveState,SubState,Type,Result,NRestarts $sys_enabled 2>/dev/null | awk -F= '
    /^Id=/{{id=substr($0,4)}}
    /^UnitFileState=/{{ufs=substr($0,15)}}
    /^ActiveState=/{{as=substr($0,13)}}
    /^SubState=/{{ss=substr($0,10)}}
    /^Type=/{{t=substr($0,6)}}
    /^Result=/{{r=substr($0,8)}}
    /^NRestarts=/{{nr=substr($0,11)}}
    /^$/{{if(id!="" && as!="active") printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\n", id, ufs, as, ss, t, r, nr; id=""; ufs=""; as=""; ss=""; t=""; r=""; nr=""}}
    END{{if(id!="" && as!="active") printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\n", id, ufs, as, ss, t, r, nr}}
  '
fi

printf '%s\n' '---USER_ENABLED_INACTIVE---'
usr_enabled=$(run_user_systemctl list-unit-files --state=enabled,enabled-runtime --no-legend --no-pager '*.service' '*.timer' 2>/dev/null | awk '$1 !~ /@\./ {{print $1}}')
if [ -n "$usr_enabled" ]; then
  run_user_systemctl show --no-pager -p Id,UnitFileState,ActiveState,SubState,Type,Result,NRestarts $usr_enabled 2>/dev/null | awk -F= '
    /^Id=/{{id=substr($0,4)}}
    /^UnitFileState=/{{ufs=substr($0,15)}}
    /^ActiveState=/{{as=substr($0,13)}}
    /^SubState=/{{ss=substr($0,10)}}
    /^Type=/{{t=substr($0,6)}}
    /^Result=/{{r=substr($0,8)}}
    /^NRestarts=/{{nr=substr($0,11)}}
    /^$/{{if(id!="" && as!="active") printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\n", id, ufs, as, ss, t, r, nr; id=""; ufs=""; as=""; ss=""; t=""; r=""; nr=""}}
    END{{if(id!="" && as!="active") printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\n", id, ufs, as, ss, t, r, nr}}
  '
fi

printf '%s\n' '---CRASHING_SYSTEM_UNITS---'
sys_loaded=$(systemctl list-units --all --no-legend --no-pager --type=service 2>/dev/null | awk '{{gsub(/^●[[:space:]]*/, ""); if($1 ~ /\.service$/) print $1}}')
if [ -n "$sys_loaded" ]; then
  systemctl show --no-pager -p Id,ActiveState,SubState,Result,NRestarts,ExecMainStatus $sys_loaded 2>/dev/null | awk -F= '
    /^Id=/{{id=substr($0,4)}}
    /^ActiveState=/{{as=substr($0,13)}}
    /^SubState=/{{ss=substr($0,10)}}
    /^Result=/{{r=substr($0,8)}}
    /^NRestarts=/{{nr=substr($0,11)+0}}
    /^ExecMainStatus=/{{ems=substr($0,16)}}
    /^$/{{if(id!="" && (as=="failed" || as=="activating" || ss=="auto-restart" || nr>=3)) printf "%s\t%s\t%s\t%s\t%d\t%s\n", id, as, ss, r, nr, ems; id=""; as=""; ss=""; r=""; nr=0; ems=""}}
    END{{if(id!="" && (as=="failed" || as=="activating" || ss=="auto-restart" || nr>=3)) printf "%s\t%s\t%s\t%s\t%d\t%s\n", id, as, ss, r, nr, ems}}
  '
fi

printf '%s\n' '---CRASHING_USER_UNITS---'
usr_loaded=$(run_user_systemctl list-units --all --no-legend --no-pager --type=service 2>/dev/null | awk '{{gsub(/^●[[:space:]]*/, ""); if($1 ~ /\.service$/) print $1}}')
if [ -n "$usr_loaded" ]; then
  run_user_systemctl show --no-pager -p Id,ActiveState,SubState,Result,NRestarts,ExecMainStatus $usr_loaded 2>/dev/null | awk -F= '
    /^Id=/{{id=substr($0,4)}}
    /^ActiveState=/{{as=substr($0,13)}}
    /^SubState=/{{ss=substr($0,10)}}
    /^Result=/{{r=substr($0,8)}}
    /^NRestarts=/{{nr=substr($0,11)+0}}
    /^ExecMainStatus=/{{ems=substr($0,16)}}
    /^$/{{if(id!="" && (as=="failed" || as=="activating" || ss=="auto-restart" || nr>=3)) printf "%s\t%s\t%s\t%s\t%d\t%s\n", id, as, ss, r, nr, ems; id=""; as=""; ss=""; r=""; nr=0; ems=""}}
    END{{if(id!="" && (as=="failed" || as=="activating" || ss=="auto-restart" || nr>=3)) printf "%s\t%s\t%s\t%s\t%d\t%s\n", id, as, ss, r, nr, ems}}
  '
fi

printf '%s\n' '---COREDUMPS---'
if command -v coredumpctl >/dev/null 2>&1; then
  coredumpctl list --since "1 hour ago" --json=short --no-pager 2>/dev/null \
    || coredumpctl list --since "1 hour ago" --no-legend --no-pager 2>/dev/null \
    || true
fi

printf '%s\n' '---REX_STATUS---'
REX_ACTIVE=$(run_user_systemctl show --no-pager -p ActiveState --value rex.service 2>/dev/null || echo "unknown")
REX_SUB=$(run_user_systemctl show --no-pager -p SubState --value rex.service 2>/dev/null || echo "")
[ -n "$REX_ACTIVE" ] || REX_ACTIVE="unknown"
REX_SOCK=""
if [ -n "$TARGET_UID" ]; then
  REX_SOCK="/run/user/$TARGET_UID/rex/server.sock"
fi
SOCK_PRESENT="false"
if [ -n "$REX_SOCK" ] && [ -S "$REX_SOCK" ]; then
  SOCK_PRESENT="true"
fi
REX_BIN="false"
if command -v rex >/dev/null 2>&1; then
  REX_BIN="true"
fi
printf 'service_active=%s\n' "$REX_ACTIVE"
printf 'service_substate=%s\n' "$REX_SUB"
printf 'socket_path=%s\n' "$REX_SOCK"
printf 'socket_present=%s\n' "$SOCK_PRESENT"
printf 'rex_bin_present=%s\n' "$REX_BIN"

printf '%s\n' '---REX_BLOCKS---'
if [ "$SOCK_PRESENT" = "true" ] && [ "$REX_BIN" = "true" ]; then
  if command -v jq >/dev/null 2>&1; then
    SESSIONS_JSON=$(run_as_target_user rex api call --autostart=false --timeout 3s session.list 2>/dev/null || true)
    if [ -n "$SESSIONS_JSON" ]; then
      printf '%s\n' "$SESSIONS_JSON" | jq -r '.sessions[]? | [(.session_id // ""), (.label // "")] | @tsv' 2>/dev/null | while IFS="$(printf '\t')" read -r sid slabel; do
        [ -n "$sid" ] || continue
        printf 'SESSION\t%s\t%s\n' "$sid" "$slabel"
        BLOCKS_JSON=$(run_as_target_user rex api call --autostart=false --timeout 3s -s "$sid" session.list_blocks 2>/dev/null || true)
        [ -n "$BLOCKS_JSON" ] || continue
        printf '%s\n' "$BLOCKS_JSON" | jq -r '.blocks[]? | [(.block_id // ""), (.label // ""), (.creator_name // "")] | @tsv' 2>/dev/null | while IFS="$(printf '\t')" read -r bid blabel creator; do
          [ -n "$bid" ] || continue
          rstatus="none"
          rprog=""
          rdetail=""
          if [ "$creator" = "com.superlogical.terminal" ]; then
            REC_JSON=$(run_as_target_user rex api call --autostart=false --timeout 3s com.superlogical.terminal.program_resume_records "{{\"session_id\":\"$sid\",\"block_id\":\"$bid\",\"args\":{{}}}}" 2>/dev/null || true)
            if [ -n "$REC_JSON" ]; then
              rec_line=$(printf '%s\n' "$REC_JSON" | jq -r '
                (.records // []) as $r |
                if ($r | length) == 0 then
                  "none\t\t"
                else
                  (($r | map(select(.chosen == true)) | .[0]) // $r[0]) as $c |
                  if ($c.trusted // false) == true then
                    "trusted\t" + ($c.program // "") + "\t" + ($c.rule // "")
                  else
                    "untrusted\t" + ($c.program // "") + "\t" + ($c.untrusted_reason // "untrusted")
                  end
                end
              ' 2>/dev/null || true)
              if [ -n "$rec_line" ]; then
                rstatus=$(printf '%s' "$rec_line" | awk -F'\t' '{{print $1}}')
                rprog=$(printf '%s' "$rec_line" | awk -F'\t' '{{print $2}}')
                rdetail=$(printf '%s' "$rec_line" | awk -F'\t' '{{print $3}}')
              fi
            fi
          fi
          printf 'BLOCK\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$sid" "$slabel" "$bid" "$blabel" "$creator" "$rstatus" "$rprog" "$rdetail"
        done
      done
    else
      printf 'NOTE\trex api call session.list returned empty or failed\n'
    fi
  else
    printf 'NOTE\tjq not found on target host; skipping Rex session/block enumeration\n'
  fi
fi

printf '%s\n' '---PROCESSES---'
ps -eo pid=,uid=,comm=,args= 2>/dev/null | awk '{{
  pid=$1; uid=$2; comm=$3;
  $1=""; $2=""; $3="";
  sub(/^[[:space:]]+/, "");
  printf "%s\t%s\t%s\t%s\n", pid, uid, comm, $0;
}}'

printf '%s\n' '{SECTION_END}'
"#
    )
}

/// Purely parse the SSH probe output and optional `/v1/claims` JSON into a 5-section [`HostDiagnoseReport`].
pub(crate) fn evaluate_probe_output(
    host: &str,
    probe_stdout: &str,
    claims_url: &str,
    claims_response: Result<&str, &str>,
) -> Result<HostDiagnoseReport, String> {
    let sections = split_probe_sections(probe_stdout)?;

    let meta = parse_kv_section(sections.get("META").map_or("", String::as_str));
    let resolved_hostname = non_empty_value(meta.get("hostname"));
    let target_user = non_empty_value(meta.get("target_user"));
    let target_uid = meta
        .get("target_uid")
        .and_then(|raw| raw.trim().parse::<u32>().ok());
    let probed_at = non_empty_value(meta.get("timestamp"));

    let nixos = evaluate_nixos_section(
        sections.get("CURRENT_SYSTEM").map_or("", String::as_str),
        sections.get("GENERATIONS").map_or("", String::as_str),
        sections.get("SWITCH_UNITS").map_or("", String::as_str),
        sections.get("SWITCH_JOURNAL").map_or("", String::as_str),
        sections.get("SWITCH_RECEIPTS").map_or("", String::as_str),
    );

    let enabled_inactive = evaluate_enabled_inactive_section(
        sections
            .get("SYSTEM_ENABLED_INACTIVE")
            .map_or("", String::as_str),
        sections
            .get("USER_ENABLED_INACTIVE")
            .map_or("", String::as_str),
    );

    let crash_loops = evaluate_crash_loop_section(
        sections
            .get("CRASHING_SYSTEM_UNITS")
            .map_or("", String::as_str),
        sections
            .get("CRASHING_USER_UNITS")
            .map_or("", String::as_str),
        sections.get("COREDUMPS").map_or("", String::as_str),
    );

    let rex = evaluate_rex_section(
        sections.get("REX_STATUS").map_or("", String::as_str),
        sections.get("REX_BLOCKS").map_or("", String::as_str),
    );

    let processes = parse_processes(sections.get("PROCESSES").map_or("", String::as_str));
    let orphaned_claims = evaluate_orphaned_claims_section(
        host,
        resolved_hostname.as_deref(),
        claims_url,
        claims_response,
        &processes,
        &rex.blocks,
    );

    let section_severities = [
        nixos.severity,
        enabled_inactive.severity,
        crash_loops.severity,
        rex.severity,
        orphaned_claims.severity,
    ];
    let mut pass = 0_usize;
    let mut warn = 0_usize;
    let mut crit = 0_usize;
    let mut overall_severity = Severity::Pass;
    for sev in section_severities {
        overall_severity = overall_severity.max(sev);
        match sev {
            Severity::Pass => pass = pass.saturating_add(1),
            Severity::Warn => warn = warn.saturating_add(1),
            Severity::Crit => crit = crit.saturating_add(1),
        }
    }

    Ok(HostDiagnoseReport {
        schema: HOST_REPORT_SCHEMA_V1.to_owned(),
        host: host.to_owned(),
        resolved_hostname,
        target_user,
        target_uid,
        probed_at,
        is_ok: overall_severity != Severity::Crit,
        overall_severity,
        summary: SeverityCounts { pass, warn, crit },
        nixos,
        enabled_inactive,
        crash_loops,
        rex,
        orphaned_claims,
    })
}

fn split_probe_sections(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let mut started = false;
    let mut finished = false;
    let mut current_name: Option<String> = None;
    let mut sections: BTreeMap<String, String> = BTreeMap::new();

    for line in raw.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed == SECTION_HEADER {
            started = true;
            continue;
        }
        if !started {
            continue;
        }
        if trimmed == SECTION_END {
            finished = true;
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("---")
            && let Some(name) = rest.strip_suffix("---")
            && !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            current_name = Some(name.to_owned());
            sections.entry(name.to_owned()).or_default();
            continue;
        }
        if let Some(name) = &current_name {
            let buf = sections.entry(name.clone()).or_default();
            if !buf.is_empty() {
                buf.push('\n');
            }
            buf.push_str(trimmed);
        }
    }

    if !started {
        return Err(
            "host probe output missing header marker (SSH probe failed or exited before printing)"
                .to_owned(),
        );
    }
    if !finished {
        return Err(
            "host probe output truncated before end marker (SSH connection interrupted)".to_owned(),
        );
    }
    Ok(sections)
}

fn parse_kv_section(section: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in section.lines() {
        if let Some((key, value)) = line.split_once('=') {
            map.insert(key.trim().to_owned(), value.trim().to_owned());
        }
    }
    map
}

fn non_empty_value(val: Option<&String>) -> Option<String> {
    val.map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

// ---------------------------------------------------------------------------
// Section 1: NixOS generations & recent switch
// ---------------------------------------------------------------------------

fn evaluate_nixos_section(
    current_raw: &str,
    generations_raw: &str,
    switch_units_raw: &str,
    switch_journal_raw: &str,
    switch_receipts_raw: &str,
) -> NixosSwitchSection {
    let current_system = current_raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned);

    let mut all_gens: Vec<SystemGeneration> = Vec::new();
    for line in generations_raw.lines() {
        let mut cols = line.split('\t');
        let Some(num_str) = cols.next().map(str::trim) else {
            continue;
        };
        let Ok(generation) = num_str.parse::<u64>() else {
            continue;
        };
        let timestamp = cols
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let store_path = cols.next().map_or("", str::trim).to_owned();
        if store_path.is_empty() {
            continue;
        }
        let is_current = current_system
            .as_deref()
            .is_some_and(|cur| cur == store_path);
        all_gens.push(SystemGeneration {
            generation,
            timestamp,
            store_path,
            is_current,
        });
    }
    all_gens.sort_by_key(|gen_item| std::cmp::Reverse(gen_item.generation));
    let current_generation = all_gens
        .iter()
        .find(|gen_item| gen_item.is_current)
        .map(|gen_item| gen_item.generation);
    let current_matches_latest = match (current_system.as_deref(), all_gens.first()) {
        (Some(cur), Some(latest)) => Some(cur == latest.store_path),
        _ => None,
    };
    let generations: Vec<SystemGeneration> = all_gens.into_iter().take(3).collect();

    let latest_switch =
        parse_latest_switch(switch_units_raw, switch_journal_raw, switch_receipts_raw);

    let (severity, summary) = match (&latest_switch, &current_system, current_matches_latest) {
        (Some(sw), _, _) if !sw.succeeded => {
            let code_str = sw
                .exit_code
                .map_or_else(|| "unknown".to_owned(), |c| c.to_string());
            let res_str = sw.result.as_deref().unwrap_or("failed");
            let lag_note = if current_matches_latest == Some(false) {
                "; /run/current-system lags behind latest profile generation"
            } else {
                ""
            };
            (
                Severity::Crit,
                format!(
                    "latest switch {} failed (result={}, exit_code={}){}",
                    sw.unit, res_str, code_str, lag_note
                ),
            )
        }
        (_, None, _) => (
            Severity::Warn,
            "active /run/current-system symlink not found".to_owned(),
        ),
        (_, Some(_), Some(false)) => {
            let latest_num = generations.first().map(|g| g.generation);
            (
                Severity::Warn,
                format!(
                    "/run/current-system (gen {:?}) does not match latest profile generation ({:?})",
                    current_generation, latest_num
                ),
            )
        }
        (Some(sw), Some(_), _) => {
            let gen_label =
                current_generation.map_or_else(|| "unknown".to_owned(), |n| format!("gen {n}"));
            (
                Severity::Pass,
                format!(
                    "active {} matches latest; last switch {} succeeded (exit {})",
                    gen_label,
                    sw.unit,
                    sw.exit_code.unwrap_or(0)
                ),
            )
        }
        (None, Some(_), _) => {
            let gen_label =
                current_generation.map_or_else(|| "unknown".to_owned(), |n| format!("gen {n}"));
            if generations.is_empty() {
                (
                    Severity::Warn,
                    "active /run/current-system present but no system-*-link profile generations found".to_owned(),
                )
            } else {
                (
                    Severity::Pass,
                    format!(
                        "active {} matches latest (no recent transient switch unit in last 7d)",
                        gen_label
                    ),
                )
            }
        }
    };

    NixosSwitchSection {
        severity,
        summary,
        current_system,
        current_generation,
        current_matches_latest,
        generations,
        latest_switch,
    }
}

fn parse_latest_switch(
    units_raw: &str,
    journal_raw: &str,
    receipts_raw: &str,
) -> Option<SwitchUnitStatus> {
    let mut systemd_candidates: Vec<SwitchUnitStatus> = Vec::new();
    for line in units_raw.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let Some(unit) = cols.first().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            continue;
        };
        let active_state = cols
            .get(2)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let sub_state = cols
            .get(3)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let result = cols
            .get(4)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let exit_code = cols.get(5).and_then(|s| s.trim().parse::<i32>().ok());
        let timestamp = cols
            .get(6)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let succeeded = is_switch_success(active_state.as_deref(), result.as_deref(), exit_code);
        systemd_candidates.push(SwitchUnitStatus {
            unit: unit.to_owned(),
            source: "systemd".to_owned(),
            active_state,
            sub_state,
            result,
            exit_code,
            timestamp,
            succeeded,
        });
    }

    // Prefer a currently failed or active transient switch unit if present.
    if let Some(failed) = systemd_candidates.iter().find(|u| !u.succeeded) {
        return Some(failed.clone());
    }
    if let Some(first) = systemd_candidates.into_iter().next() {
        return Some(first);
    }

    if let Some(from_journal) = parse_latest_switch_from_journal(journal_raw) {
        return Some(from_journal);
    }

    parse_latest_switch_from_receipts(receipts_raw)
}

fn parse_latest_switch_from_journal(journal_raw: &str) -> Option<SwitchUnitStatus> {
    // Journal is emitted with `-r` (newest first). Lock onto the first switch unit we see
    // and collect all lines mentioning that unit to capture both exit status and result.
    let mut target_unit: Option<String> = None;
    let mut timestamp: Option<String> = None;
    let mut result: Option<String> = None;
    let mut exit_code: Option<i32> = None;
    let mut active_state: Option<String> = None;

    for line in journal_raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(unit) = extract_switch_unit_name(trimmed) else {
            continue;
        };
        match &target_unit {
            None => {
                target_unit = Some(unit.clone());
                timestamp = trimmed.split_whitespace().next().map(str::to_owned);
            }
            Some(existing) if existing != &unit => continue,
            Some(_) => {}
        }

        if trimmed.contains("Deactivated successfully") {
            if result.is_none() {
                result = Some("success".to_owned());
            }
            if exit_code.is_none() {
                exit_code = Some(0);
            }
            if active_state.is_none() {
                active_state = Some("inactive".to_owned());
            }
        }
        if let Some(code) = extract_journal_exit_status(trimmed) {
            exit_code = Some(code);
        }
        if let Some(res) = extract_journal_failed_result(trimmed) {
            result = Some(res);
            active_state = Some("failed".to_owned());
        }
    }

    let unit = target_unit?;
    let succeeded = is_switch_success(active_state.as_deref(), result.as_deref(), exit_code);
    Some(SwitchUnitStatus {
        unit,
        source: "journal".to_owned(),
        active_state,
        sub_state: None,
        result,
        exit_code,
        timestamp,
        succeeded,
    })
}

fn parse_latest_switch_from_receipts(receipts_raw: &str) -> Option<SwitchUnitStatus> {
    let mut rows: Vec<(String, String, i32)> = Vec::new();
    for line in receipts_raw.lines() {
        let mut cols = line.split('\t');
        let Some(file) = cols.next().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let ts = cols.next().map_or("", str::trim).to_owned();
        let Some(code) = cols.next().and_then(|s| s.trim().parse::<i32>().ok()) else {
            continue;
        };
        rows.push((file.to_owned(), ts, code));
    }
    rows.sort_by(|a, b| b.1.cmp(&a.1));
    let (file, ts, code) = rows.into_iter().next()?;
    let id = file.strip_suffix(".rc").unwrap_or(&file);
    let succeeded = code == 0;
    Some(SwitchUnitStatus {
        unit: format!("onix-deploy-switch-{id}.service"),
        source: "receipt".to_owned(),
        active_state: Some(if succeeded { "inactive" } else { "failed" }.to_owned()),
        sub_state: None,
        result: Some(if succeeded { "success" } else { "exit-code" }.to_owned()),
        exit_code: Some(code),
        timestamp: if ts.is_empty() { None } else { Some(ts) },
        succeeded,
    })
}

fn extract_switch_unit_name(line: &str) -> Option<String> {
    for prefix in ["clan-switch-", "onix-deploy-switch-"] {
        if let Some(idx) = line.find(prefix)
            && let Some(tail) = line.get(idx..)
        {
            let name: String = tail
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@'))
                .collect();
            let trimmed = name.trim_end_matches('.');
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn extract_journal_exit_status(line: &str) -> Option<i32> {
    let marker = "status=";
    let idx = line.find(marker)?;
    let rest = line.get(idx + marker.len()..)?;
    let digits: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    digits.parse::<i32>().ok()
}

fn extract_journal_failed_result(line: &str) -> Option<String> {
    let marker = "Failed with result '";
    let idx = line.find(marker)?;
    let rest = line.get(idx + marker.len()..)?;
    let end = rest.find('\'')?;
    rest.get(..end).map(str::to_owned)
}

fn is_switch_success(
    active_state: Option<&str>,
    result: Option<&str>,
    exit_code: Option<i32>,
) -> bool {
    if active_state == Some("failed") {
        return false;
    }
    if let Some(code) = exit_code
        && code != 0
    {
        return false;
    }
    if let Some(res) = result
        && res != "success"
    {
        return false;
    }
    true
}

// ---------------------------------------------------------------------------
// Section 2: Enabled-but-inactive units (system AND user)
// ---------------------------------------------------------------------------

fn evaluate_enabled_inactive_section(sys_raw: &str, user_raw: &str) -> EnabledInactiveSection {
    let mut core_inactive = Vec::new();
    let mut long_running_inactive = Vec::new();
    let mut oneshots_and_timers_inactive = Vec::new();

    for (scope, raw) in [(UnitScope::System, sys_raw), (UnitScope::User, user_raw)] {
        for unit in parse_inactive_units(scope, raw) {
            if unit.is_core {
                core_inactive.push(unit);
            } else if matches!(unit.kind, UnitKind::Oneshot | UnitKind::Timer) {
                oneshots_and_timers_inactive.push(unit);
            } else {
                long_running_inactive.push(unit);
            }
        }
    }

    let failed_long_running = long_running_inactive
        .iter()
        .any(|u| u.active_state == "failed");
    let failed_oneshot = oneshots_and_timers_inactive
        .iter()
        .any(|u| u.active_state == "failed");

    let (severity, summary) = if !core_inactive.is_empty() {
        let names: Vec<&str> = core_inactive.iter().map(|u| u.unit.as_str()).collect();
        (
            Severity::Crit,
            format!(
                "{} core unit(s) enabled-but-inactive ({}); {} other service(s), {} oneshot/timer(s)",
                core_inactive.len(),
                names.join(", "),
                long_running_inactive.len(),
                oneshots_and_timers_inactive.len()
            ),
        )
    } else if failed_long_running {
        (
            Severity::Crit,
            format!(
                "{} enabled long-running service(s) inactive/failed; {} oneshot/timer(s)",
                long_running_inactive.len(),
                oneshots_and_timers_inactive.len()
            ),
        )
    } else if !long_running_inactive.is_empty() || failed_oneshot {
        (
            Severity::Warn,
            format!(
                "{} enabled non-core service(s) inactive; {} oneshot/timer(s)",
                long_running_inactive.len(),
                oneshots_and_timers_inactive.len()
            ),
        )
    } else {
        (
            Severity::Pass,
            format!(
                "all enabled core & long-running services active ({} periodic oneshot/timer unit(s) idle)",
                oneshots_and_timers_inactive.len()
            ),
        )
    };

    EnabledInactiveSection {
        severity,
        summary,
        core_inactive,
        long_running_inactive,
        oneshots_and_timers_inactive,
    }
}

fn parse_inactive_units(scope: UnitScope, raw: &str) -> Vec<InactiveUnit> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let Some(unit) = cols.first().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            continue;
        };
        let unit_file_state = cols.get(1).map_or("enabled", |s| s.trim()).to_owned();
        let active_state = cols.get(2).map_or("inactive", |s| s.trim()).to_owned();
        if active_state == "active" {
            continue;
        }
        let sub_state = cols.get(3).map_or("dead", |s| s.trim()).to_owned();
        let unit_type = cols.get(4).map_or("", |s| s.trim()).to_owned();
        let result = cols.get(5).map_or("", |s| s.trim()).to_owned();
        let n_restarts = cols
            .get(6)
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let kind = classify_unit_kind(unit, &unit_type);
        let is_core = is_core_unit(scope, unit);
        out.push(InactiveUnit {
            scope,
            unit: unit.to_owned(),
            unit_file_state,
            active_state,
            sub_state,
            unit_type,
            kind,
            result,
            n_restarts,
            is_core,
        });
    }
    out
}

fn classify_unit_kind(unit: &str, unit_type: &str) -> UnitKind {
    if unit.ends_with(".timer") {
        UnitKind::Timer
    } else if unit_type.eq_ignore_ascii_case("oneshot") {
        UnitKind::Oneshot
    } else {
        UnitKind::Service
    }
}

fn is_core_unit(scope: UnitScope, unit: &str) -> bool {
    match scope {
        UnitScope::System => CORE_SYSTEM_UNITS.contains(&unit),
        UnitScope::User => CORE_USER_UNITS.contains(&unit),
    }
}

// ---------------------------------------------------------------------------
// Section 3: Crash loops & coredump burn
// ---------------------------------------------------------------------------

fn evaluate_crash_loop_section(
    sys_raw: &str,
    user_raw: &str,
    coredumps_raw: &str,
) -> CrashLoopSection {
    let mut crashing_units = parse_crashing_units(UnitScope::System, sys_raw);
    crashing_units.extend(parse_crashing_units(UnitScope::User, user_raw));
    crashing_units.sort_by(|a, b| {
        b.is_crash_loop
            .cmp(&a.is_crash_loop)
            .then_with(|| b.n_restarts.cmp(&a.n_restarts))
            .then_with(|| a.unit.cmp(&b.unit))
    });

    let coredumps = parse_coredumps(coredumps_raw);
    let coredump_count = coredumps.len();
    let coredump_total_bytes: u64 = coredumps
        .iter()
        .fold(0_u64, |acc, item| acc.saturating_add(item.size_bytes));

    let mut grouped: BTreeMap<String, (usize, u64, Option<String>)> = BTreeMap::new();
    for entry in coredumps {
        let slot = grouped.entry(entry.exe).or_insert_with(|| (0, 0, None));
        slot.0 = slot.0.saturating_add(1);
        slot.1 = slot.1.saturating_add(entry.size_bytes);
        if entry.signal.is_some() {
            slot.2 = entry.signal;
        }
    }
    let mut coredumps_by_exe: Vec<CoredumpExeSummary> = grouped
        .into_iter()
        .map(
            |(exe, (count, total_bytes, last_signal))| CoredumpExeSummary {
                exe,
                count,
                total_bytes,
                last_signal,
            },
        )
        .collect();
    coredumps_by_exe.sort_by(|a, b| {
        b.total_bytes
            .cmp(&a.total_bytes)
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.exe.cmp(&b.exe))
    });

    let crash_loop_count = crashing_units.iter().filter(|u| u.is_crash_loop).count();
    let failed_core = crashing_units
        .iter()
        .any(|u| u.active_state == "failed" && is_core_unit(u.scope, &u.unit));

    let (severity, summary) = if crash_loop_count > 0
        || failed_core
        || coredump_total_bytes >= COREDUMP_CRIT_BYTES
        || coredump_count >= COREDUMP_CRIT_COUNT
    {
        (
            Severity::Crit,
            format!(
                "{} crash-looping unit(s) ({} total failing/restarting), {} coredump(s) ({}) in last 1h",
                crash_loop_count,
                crashing_units.len(),
                coredump_count,
                format_bytes(coredump_total_bytes)
            ),
        )
    } else if !crashing_units.is_empty() || coredump_count > 0 {
        (
            Severity::Warn,
            format!(
                "{} failing/activating unit(s), {} coredump(s) ({}) in last 1h",
                crashing_units.len(),
                coredump_count,
                format_bytes(coredump_total_bytes)
            ),
        )
    } else {
        (
            Severity::Pass,
            "no crash-looping/failed units and 0 coredumps in last 1h".to_owned(),
        )
    };

    CrashLoopSection {
        severity,
        summary,
        crashing_units,
        coredump_window: "1 hour ago".to_owned(),
        coredump_count,
        coredump_total_bytes,
        coredumps_by_exe,
    }
}

fn parse_crashing_units(scope: UnitScope, raw: &str) -> Vec<CrashingUnit> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let Some(unit) = cols.first().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            continue;
        };
        let active_state = cols.get(1).map_or("unknown", |s| s.trim()).to_owned();
        let sub_state = cols.get(2).map_or("unknown", |s| s.trim()).to_owned();
        let result = cols.get(3).map_or("", |s| s.trim()).to_owned();
        let n_restarts = cols
            .get(4)
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let exec_main_status = cols.get(5).and_then(|s| s.trim().parse::<i32>().ok());
        let is_crash_loop = sub_state == "auto-restart"
            || (active_state != "active" && n_restarts >= 3)
            || n_restarts >= 5;
        out.push(CrashingUnit {
            scope,
            unit: unit.to_owned(),
            active_state,
            sub_state,
            result,
            n_restarts,
            exec_main_status,
            is_crash_loop,
        });
    }
    out
}

fn parse_coredumps(raw: &str) -> Vec<CoredumpEntry> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    // Prefer `coredumpctl list --json=short` when valid JSON array.
    if trimmed.starts_with('[')
        && let Ok(Value::Array(items)) = serde_json::from_str::<Value>(trimmed)
    {
        let mut entries = Vec::with_capacity(items.len());
        for item in items {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let exe = obj
                .get("exe")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            let size_bytes = obj.get("size").and_then(Value::as_u64).unwrap_or(0);
            let signal = obj.get("sig").and_then(|v| match v {
                Value::Number(num) => Some(format!("SIG({})", num)),
                Value::String(s) => Some(s.clone()),
                _ => None,
            });
            entries.push(CoredumpEntry {
                exe,
                size_bytes,
                signal,
            });
        }
        return entries;
    }

    // Fallback: parse `coredumpctl list --no-legend` lines:
    // Tue 2026-12-08 23:39:19 EST 3717169 1555 998 SIGABRT present /nix/store/.../bin/lean 640.2K
    let mut entries = Vec::new();
    for line in trimmed.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 10 {
            continue;
        }
        let signal = tokens
            .iter()
            .find(|tok| tok.starts_with("SIG"))
            .map(|s| (*s).to_owned());
        let Some(size_tok) = tokens.last() else {
            continue;
        };
        let Some(exe_tok) = tokens.get(tokens.len().saturating_sub(2)) else {
            continue;
        };
        let size_bytes = parse_human_size(size_tok).unwrap_or(0);
        entries.push(CoredumpEntry {
            exe: (*exe_tok).to_owned(),
            size_bytes,
            signal,
        });
    }
    entries
}

/// Parse coredumpctl human sizes such as `640.2K`, `5.1M`, `4.5G`, `1024B`, or `-`.
#[must_use]
pub(crate) fn parse_human_size(raw: &str) -> Option<u64> {
    const KIB: u128 = 1024;
    const MIB: u128 = 1024 * 1024;
    const GIB: u128 = 1024 * 1024 * 1024;
    const TIB: u128 = 1024 * 1024 * 1024 * 1024;

    let s = raw.trim();
    if s.is_empty() || s == "-" || s.eq_ignore_ascii_case("n/a") {
        return Some(0);
    }
    let last_char = s.chars().last()?;
    let (num_part, mult): (&str, u128) = match last_char {
        'B' | 'b' => (s.strip_suffix(last_char)?, 1),
        'K' | 'k' => (s.strip_suffix(last_char)?, KIB),
        'M' | 'm' => (s.strip_suffix(last_char)?, MIB),
        'G' | 'g' => (s.strip_suffix(last_char)?, GIB),
        'T' | 't' => (s.strip_suffix(last_char)?, TIB),
        c if c.is_ascii_digit() => (s, 1),
        _ => return None,
    };
    let trimmed = num_part.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return None;
    }
    let unsigned = trimmed.strip_prefix('+').unwrap_or(trimmed);
    let (whole_str, frac_str) = match unsigned.split_once('.') {
        Some((w, f)) => (w, f),
        None => (unsigned, ""),
    };
    if whole_str.is_empty() && frac_str.is_empty() {
        return None;
    }
    if !whole_str.bytes().all(|b| b.is_ascii_digit())
        || !frac_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole: u128 = if whole_str.is_empty() {
        0
    } else {
        whole_str.parse::<u128>().ok()?
    };
    let mut frac: u128 = 0;
    let mut scale: u128 = 1;
    for b in frac_str.bytes().take(9) {
        frac = frac.checked_mul(10)?.checked_add(u128::from(b - b'0'))?;
        scale = scale.checked_mul(10)?;
    }
    let whole_bytes = whole.checked_mul(mult)?;
    let frac_bytes = frac
        .checked_mul(mult)?
        .checked_add(scale / 2)?
        .checked_div(scale)?;
    let total = whole_bytes.checked_add(frac_bytes)?;
    u64::try_from(total).ok()
}

// ---------------------------------------------------------------------------
// Section 4: Rex & OSC 7577 resume coverage
// ---------------------------------------------------------------------------

fn evaluate_rex_section(status_raw: &str, blocks_raw: &str) -> RexResumeSection {
    let kv = parse_kv_section(status_raw);
    let service_active = kv
        .get("service_active")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "unknown".to_owned());
    let service_substate = non_empty_value(kv.get("service_substate"));
    let socket_path = kv.get("socket_path").cloned().unwrap_or_default();
    let socket_present = kv.get("socket_present").is_some_and(|v| v == "true");
    let rex_bin_present = kv.get("rex_bin_present").is_some_and(|v| v == "true");

    let mut sessions: BTreeSet<String> = BTreeSet::new();
    let mut blocks: Vec<RexBlockResume> = Vec::new();
    let mut probe_note: Option<String> = None;

    for line in blocks_raw.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        match cols.first().copied() {
            Some("SESSION") => {
                if let Some(sid) = cols.get(1).map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    sessions.insert(sid.to_owned());
                }
            }
            Some("NOTE") => {
                if let Some(msg) = cols.get(1).map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    probe_note = Some(msg.to_owned());
                }
            }
            Some("BLOCK") => {
                let Some(sid) = cols.get(1).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
                    continue;
                };
                sessions.insert(sid.to_owned());
                let session_label = cols
                    .get(2)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let Some(block_id) = cols.get(3).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let block_label = cols
                    .get(4)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let creator_name = cols.get(5).map_or("unknown", |s| s.trim()).to_owned();
                let osc7577_status = match cols.get(6).map(|s| s.trim()) {
                    Some("trusted") => Osc7577Status::Trusted,
                    Some("untrusted") => Osc7577Status::Untrusted,
                    _ => Osc7577Status::None,
                };
                let program = cols
                    .get(7)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let rule_or_reason = cols
                    .get(8)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                blocks.push(RexBlockResume {
                    session_id: sid.to_owned(),
                    session_label,
                    block_id: block_id.to_owned(),
                    block_label,
                    creator_name,
                    osc7577_status,
                    program,
                    rule_or_reason,
                });
            }
            _ => {}
        }
    }

    let session_count = sessions.len();
    let block_count = blocks.len();
    let trusted_blocks = blocks
        .iter()
        .filter(|b| b.osc7577_status == Osc7577Status::Trusted)
        .count();
    let untrusted_blocks = blocks
        .iter()
        .filter(|b| b.osc7577_status == Osc7577Status::Untrusted)
        .count();
    let none_blocks = blocks
        .iter()
        .filter(|b| b.osc7577_status == Osc7577Status::None)
        .count();

    let (severity, summary) = if service_active != "active" || !socket_present {
        let sock_desc = if socket_present {
            "socket present"
        } else {
            "socket MISSING"
        };
        (
            Severity::Crit,
            format!("rex.service is {} and {}", service_active, sock_desc),
        )
    } else if !rex_bin_present {
        (
            Severity::Warn,
            "rex.service active & socket present, but `rex` CLI not found on target PATH"
                .to_owned(),
        )
    } else if let Some(note) = &probe_note {
        (
            Severity::Warn,
            format!("rex.service active & socket present, probe warning: {note}"),
        )
    } else if untrusted_blocks > 0 {
        (
            Severity::Warn,
            format!(
                "rex.service active; {} session(s), {} block(s) (OSC 7577: trusted={}, untrusted={}, none={})",
                session_count, block_count, trusted_blocks, untrusted_blocks, none_blocks
            ),
        )
    } else {
        (
            Severity::Pass,
            format!(
                "rex.service active & socket ready; {} session(s), {} block(s) (OSC 7577: trusted={}, untrusted={}, none={})",
                session_count, block_count, trusted_blocks, untrusted_blocks, none_blocks
            ),
        )
    };

    RexResumeSection {
        severity,
        summary,
        service_active,
        service_substate,
        socket_path,
        socket_present,
        rex_bin_present,
        session_count,
        block_count,
        trusted_blocks,
        untrusted_blocks,
        none_blocks,
        probe_note,
        blocks,
    }
}

// ---------------------------------------------------------------------------
// Section 5: Orphaned Kiln claims
// ---------------------------------------------------------------------------

fn parse_processes(raw: &str) -> Vec<ProcessEntry> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let Some(pid) = cols.first().and_then(|s| s.trim().parse::<u32>().ok()) else {
            continue;
        };
        let uid = cols.get(1).and_then(|s| s.trim().parse::<u32>().ok());
        let comm = cols.get(2).map_or("", |s| s.trim()).to_owned();
        let args = cols.get(3).map_or("", |s| s.trim()).to_owned();
        if comm.is_empty() && args.is_empty() {
            continue;
        }
        out.push(ProcessEntry {
            pid,
            uid,
            comm,
            args,
        });
    }
    out
}

fn evaluate_orphaned_claims_section(
    host: &str,
    resolved_hostname: Option<&str>,
    claims_url: &str,
    claims_response: Result<&str, &str>,
    processes: &[ProcessEntry],
    rex_blocks: &[RexBlockResume],
) -> OrphanedClaimsSection {
    let raw_json = match claims_response {
        Ok(body) => body,
        Err(err) => {
            return OrphanedClaimsSection {
                severity: Severity::Warn,
                summary: format!("could not fetch claims from {claims_url}: {err}"),
                claims_url: claims_url.to_owned(),
                fetch_error: Some(err.to_owned()),
                host_open_claims: 0,
                active_claims: Vec::new(),
                orphaned_claims: Vec::new(),
            };
        }
    };

    let all_claims = match parse_open_claims_json(raw_json) {
        Ok(claims) => claims,
        Err(err) => {
            return OrphanedClaimsSection {
                severity: Severity::Warn,
                summary: format!("malformed claims JSON from {claims_url}: {err}"),
                claims_url: claims_url.to_owned(),
                fetch_error: Some(err),
                host_open_claims: 0,
                active_claims: Vec::new(),
                orphaned_claims: Vec::new(),
            };
        }
    };

    let host_claims: Vec<OpenClaimRecord> = all_claims
        .into_iter()
        .filter(|claim| claim_matches_host(&claim.holder_host, host, resolved_hostname))
        .collect();

    let host_open_claims = host_claims.len();
    let mut active_claims = Vec::new();
    let mut orphaned_claims = Vec::new();

    for claim in host_claims {
        let checked = cross_reference_claim(claim, processes, rex_blocks);
        if checked.likely_orphaned {
            orphaned_claims.push(checked);
        } else {
            active_claims.push(checked);
        }
    }

    let has_orphaned_system_claim = orphaned_claims.iter().any(|c| c.is_system_scope);

    let (severity, summary) = if has_orphaned_system_claim {
        (
            Severity::Crit,
            format!(
                "{} likely orphaned claim(s) on host (including a system deploy lock!) out of {} open host claim(s)",
                orphaned_claims.len(),
                host_open_claims
            ),
        )
    } else if !orphaned_claims.is_empty() {
        (
            Severity::Warn,
            format!(
                "{} likely orphaned claim(s) out of {} open host claim(s)",
                orphaned_claims.len(),
                host_open_claims
            ),
        )
    } else {
        (
            Severity::Pass,
            format!(
                "0 orphaned claims ({} active open claim(s) verified on host)",
                active_claims.len()
            ),
        )
    };

    OrphanedClaimsSection {
        severity,
        summary,
        claims_url: claims_url.to_owned(),
        fetch_error: None,
        host_open_claims,
        active_claims,
        orphaned_claims,
    }
}

fn parse_open_claims_json(raw: &str) -> Result<Vec<OpenClaimRecord>, String> {
    let payload: Value = serde_json::from_str(raw).map_err(|err| format!("invalid JSON: {err}"))?;
    let rows = match &payload {
        Value::Object(map) => match map.get("claims") {
            Some(Value::Array(arr)) => arr.as_slice(),
            None => &[],
            Some(_) => return Err("'claims' field must be an array".to_owned()),
        },
        Value::Array(arr) => arr.as_slice(),
        _ => return Err("claims payload must be a JSON object or array".to_owned()),
    };

    let mut out = Vec::new();
    for entry in rows {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let state = obj.get("state").and_then(Value::as_str).unwrap_or("open");
        if !state.eq_ignore_ascii_case("open") {
            continue;
        }
        let holder = obj.get("holder").and_then(Value::as_object);
        let holder_host = holder
            .and_then(|h| h.get("host"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        if holder_host.is_empty() {
            continue;
        }
        let holder_tool = holder
            .and_then(|h| h.get("tool"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("unknown")
            .to_owned();
        let holder_session = holder
            .and_then(|h| h.get("session"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let (scope, is_system_scope) = format_claim_scope(obj);
        out.push(OpenClaimRecord {
            identity: obj
                .get("identity")
                .and_then(Value::as_str)
                .map(str::to_owned),
            fence: obj.get("fence").and_then(Value::as_i64),
            scope,
            is_system_scope,
            holder_tool,
            holder_host,
            holder_session,
            purpose: obj
                .get("purpose")
                .and_then(Value::as_str)
                .map(str::to_owned),
            expires_ms: obj.get("expires_ms").and_then(Value::as_u64),
        });
    }
    Ok(out)
}

fn format_claim_scope(obj: &serde_json::Map<String, Value>) -> (String, bool) {
    let mut parts = Vec::new();
    let mut is_system = false;
    if let Some(scope) = obj.get("scope").and_then(Value::as_object)
        && let Some((formatted, sys)) = format_single_scope(scope)
    {
        is_system |= sys;
        parts.push(formatted);
    }
    if let Some(extras) = obj.get("extra_scopes").and_then(Value::as_array) {
        let mut extra_count = 0_usize;
        for extra in extras {
            if let Some(extra_obj) = extra.as_object()
                && let Some((_, sys)) = format_single_scope(extra_obj)
            {
                is_system |= sys;
                extra_count = extra_count.saturating_add(1);
            }
        }
        if extra_count > 0 {
            parts.push(format!("(+{extra_count} more)"));
        }
    }
    if parts.is_empty() {
        ("unknown".to_owned(), false)
    } else {
        (parts.join(" "), is_system)
    }
}

fn format_single_scope(scope: &serde_json::Map<String, Value>) -> Option<(String, bool)> {
    let target = scope.get("target").and_then(Value::as_object)?;
    let target_name = target
        .get("repository")
        .or_else(|| target.get("machine"))
        .or_else(|| target.get("host"))
        .and_then(Value::as_str)?;
    let path = match scope.get("path") {
        Some(Value::Object(pmap)) => pmap.get("path").and_then(Value::as_str).unwrap_or("."),
        Some(Value::String(s)) => s.as_str(),
        _ => ".",
    };
    let is_system =
        (target.get("machine").is_some() || target.get("host").is_some()) && path == "system";
    Some((format!("{target_name} {path}"), is_system))
}

fn claim_matches_host(
    claim_host: &str,
    requested_host: &str,
    resolved_hostname: Option<&str>,
) -> bool {
    let norm_claim = short_hostname(claim_host);
    let target_from_cli = requested_host
        .rsplit_once('@')
        .map_or(requested_host, |(_, h)| h);
    if norm_claim.eq_ignore_ascii_case(short_hostname(target_from_cli)) {
        return true;
    }
    if let Some(resolved) = resolved_hostname
        && norm_claim.eq_ignore_ascii_case(short_hostname(resolved))
    {
        return true;
    }
    false
}

fn short_hostname(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.split('.').next().unwrap_or(trimmed)
}

fn cross_reference_claim(
    claim: OpenClaimRecord,
    processes: &[ProcessEntry],
    rex_blocks: &[RexBlockResume],
) -> HostClaimCheck {
    // 1. Check for PID-encoded sessions such as `onix-deploy-2887103` or `pid=1234`.
    if let Some(expected_pid) = extract_session_pid(&claim.holder_tool, &claim.holder_session) {
        if let Some(proc_entry) = processes.iter().find(|p| p.pid == expected_pid) {
            return make_claim_check(
                claim,
                false,
                format!("live pid {} ({})", proc_entry.pid, proc_entry.comm),
            );
        }
        return make_claim_check(
            claim,
            true,
            format!("session pid {expected_pid} not running on host"),
        );
    }

    // 2. Check for direct session ID appearance in live process command lines.
    if let Some(token) = extract_session_search_token(&claim.holder_session)
        && let Some(proc_entry) = processes
            .iter()
            .find(|p| p.args.contains(token) || p.comm.contains(token))
    {
        let reason = format!(
            "matched session token `{token}` in pid {} ({})",
            proc_entry.pid, proc_entry.comm
        );
        return make_claim_check(claim, false, reason);
    }

    // 3. Check for any live process or live Rex block running the holder's tool.
    let tool_patterns = tool_process_patterns(&claim.holder_tool);
    if let Some(proc_entry) = processes
        .iter()
        .find(|p| process_matches_patterns(p, &tool_patterns))
    {
        let reason = format!(
            "matching `{}` process running: {} (pid {})",
            claim.holder_tool, proc_entry.comm, proc_entry.pid
        );
        return make_claim_check(claim, false, reason);
    }
    if let Some(block) = rex_blocks.iter().find(|b| {
        b.program.as_deref().is_some_and(|prog| {
            let lower = prog.to_ascii_lowercase();
            tool_patterns.iter().any(|pat| lower.contains(pat))
        })
    }) {
        let reason = format!(
            "matching Rex block {} running `{}`",
            block.block_id,
            block.program.as_deref().unwrap_or(&claim.holder_tool)
        );
        return make_claim_check(claim, false, reason);
    }

    make_claim_check(
        claim,
        true,
        "no live matching process or Rex block found on host".to_owned(),
    )
}

fn make_claim_check(
    claim: OpenClaimRecord,
    likely_orphaned: bool,
    reason: String,
) -> HostClaimCheck {
    HostClaimCheck {
        identity: claim.identity,
        fence: claim.fence,
        scope: claim.scope,
        is_system_scope: claim.is_system_scope,
        holder_tool: claim.holder_tool,
        holder_host: claim.holder_host,
        holder_session: claim.holder_session,
        purpose: claim.purpose,
        expires_ms: claim.expires_ms,
        likely_orphaned,
        reason,
    }
}

fn extract_session_pid(tool: &str, session: &str) -> Option<u32> {
    let trimmed = session.trim();
    if let Some(idx) = trimmed.find("pid=")
        && let Some(rest) = trimmed.get(idx + 4..)
    {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(pid) = digits.parse::<u32>()
            && pid > 0
        {
            return Some(pid);
        }
    }
    // `onix-deploy-<pid>` or `<tool>-<digits>` where all trailing chars are decimal digits
    // and length is 2..=7 (distinguishes Linux PIDs from 8-char hex UUID prefixes).
    if let Some((prefix, suffix)) = trimmed.rsplit_once('-')
        && !suffix.is_empty()
        && suffix.len() <= 7
        && suffix.bytes().all(|b| b.is_ascii_digit())
        && (prefix.eq_ignore_ascii_case(tool) || prefix.eq_ignore_ascii_case("onix-deploy"))
        && let Ok(pid) = suffix.parse::<u32>()
        && pid > 0
    {
        return Some(pid);
    }
    None
}

fn extract_session_search_token(session: &str) -> Option<&str> {
    let trimmed = session.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = trimmed.rsplit_once('-').map_or(trimmed, |(_, tail)| tail);
    if candidate.len() >= 6 {
        Some(candidate)
    } else if trimmed.len() >= 6 {
        Some(trimmed)
    } else {
        None
    }
}

fn tool_process_patterns(tool: &str) -> Vec<String> {
    let lower = tool.trim().to_ascii_lowercase();
    match lower.as_str() {
        "antigravity" | "agy" => vec!["antigravity".to_owned(), "agy".to_owned()],
        "claude" | "claude-code" => vec!["claude".to_owned()],
        "codex" => vec!["codex".to_owned()],
        "omp" => vec!["omp".to_owned()],
        "onix-deploy" => vec!["onix-deploy".to_owned()],
        other if !other.is_empty() => vec![other.to_owned()],
        _ => Vec::new(),
    }
}

fn process_matches_patterns(proc_entry: &ProcessEntry, patterns: &[String]) -> bool {
    let comm_lower = proc_entry.comm.to_ascii_lowercase();
    let args_lower = proc_entry.args.to_ascii_lowercase();
    patterns.iter().any(|pat| {
        if comm_lower == *pat || comm_lower.contains(pat.as_str()) {
            return true;
        }
        args_lower.split_whitespace().any(|tok| {
            let base = tok.rsplit('/').next().unwrap_or(tok);
            base == pat.as_str() || base.starts_with(&format!("{pat}-"))
        })
    })
}

// ---------------------------------------------------------------------------
// Rendering & exit code
// ---------------------------------------------------------------------------

#[must_use]
pub(crate) const fn exit_code_for_host(report: &HostDiagnoseReport) -> i32 {
    if report.is_ok {
        super::core::EXIT_HEALTHY
    } else {
        super::core::EXIT_DEGRADED
    }
}

#[must_use]
pub(crate) fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * 1024 * 1024;
    if bytes >= GIB {
        let scaled = (u128::from(bytes) * 100 + u128::from(GIB / 2)) / u128::from(GIB);
        format!("{}.{:02} GiB", scaled / 100, scaled % 100)
    } else if bytes >= MIB {
        let scaled = (u128::from(bytes) * 100 + u128::from(MIB / 2)) / u128::from(MIB);
        format!("{}.{:02} MiB", scaled / 100, scaled % 100)
    } else if bytes >= KIB {
        let scaled = (u128::from(bytes) * 10 + u128::from(KIB / 2)) / u128::from(KIB);
        format!("{}.{} KiB", scaled / 10, scaled % 10)
    } else {
        format!("{bytes} B")
    }
}

#[must_use]
pub(crate) fn render_host_report_text(report: &HostDiagnoseReport) -> String {
    let mut lines: Vec<String> = Vec::new();
    let host_hdr = match &report.resolved_hostname {
        Some(resolved) if !resolved.eq_ignore_ascii_case(&report.host) => {
            format!("{} ({resolved})", report.host)
        }
        _ => report.host.clone(),
    };
    let user_hdr = match (&report.target_user, report.target_uid) {
        (Some(u), Some(uid)) => format!(" user={u}({uid})"),
        (Some(u), None) => format!(" user={u}"),
        (None, Some(uid)) => format!(" uid={uid}"),
        (None, None) => String::new(),
    };
    lines.push(format!(
        "=== kiln doctor host: {host_hdr}{user_hdr} [{}] ===",
        report.overall_severity.label()
    ));

    // 1. NixOS generations & recent switch
    lines.push(format!(
        "[{}] 1. NixOS generations & switch: {}",
        report.nixos.severity.label(),
        report.nixos.summary
    ));
    if let Some(cur) = &report.nixos.current_system {
        lines.push(format!("  current-system: {cur}"));
    }
    for gen_item in &report.nixos.generations {
        let marker = if gen_item.is_current { "*" } else { " " };
        let ts = gen_item.timestamp.as_deref().unwrap_or("unknown-time");
        lines.push(format!(
            "  {marker} gen {} ({ts}) -> {}",
            gen_item.generation, gen_item.store_path
        ));
    }
    if let Some(sw) = &report.nixos.latest_switch {
        let exit_str = sw
            .exit_code
            .map_or_else(|| "-".to_owned(), |c| c.to_string());
        let res_str = sw.result.as_deref().unwrap_or("unknown");
        let ts_str = sw.timestamp.as_deref().unwrap_or("-");
        lines.push(format!(
            "  latest-switch: {} [source={}, result={}, exit={}, at={}]",
            sw.unit, sw.source, res_str, exit_str, ts_str
        ));
    }

    // 2. Enabled-but-inactive units
    lines.push(format!(
        "[{}] 2. Enabled-but-inactive units: {}",
        report.enabled_inactive.severity.label(),
        report.enabled_inactive.summary
    ));
    for unit in &report.enabled_inactive.core_inactive {
        lines.push(format!(
            "  CORE [{}] {}: {}/{} (type={}, result={}, restarts={})",
            unit.scope.label(),
            unit.unit,
            unit.active_state,
            unit.sub_state,
            unit.unit_type,
            unit.result,
            unit.n_restarts
        ));
    }
    for unit in &report.enabled_inactive.long_running_inactive {
        lines.push(format!(
            "  svc  [{}] {}: {}/{} (type={}, result={}, restarts={})",
            unit.scope.label(),
            unit.unit,
            unit.active_state,
            unit.sub_state,
            unit.unit_type,
            unit.result,
            unit.n_restarts
        ));
    }
    if !report
        .enabled_inactive
        .oneshots_and_timers_inactive
        .is_empty()
    {
        let failed_oneshots: Vec<&str> = report
            .enabled_inactive
            .oneshots_and_timers_inactive
            .iter()
            .filter(|u| u.active_state == "failed")
            .map(|u| u.unit.as_str())
            .collect();
        if failed_oneshots.is_empty() {
            lines.push(format!(
                "  idle oneshots/timers: {} (normal)",
                report.enabled_inactive.oneshots_and_timers_inactive.len()
            ));
        } else {
            lines.push(format!(
                "  idle oneshots/timers: {} (FAILED: {})",
                report.enabled_inactive.oneshots_and_timers_inactive.len(),
                failed_oneshots.join(", ")
            ));
        }
    }

    // 3. Crash loops & coredump burn
    lines.push(format!(
        "[{}] 3. Crash loops & coredumps: {}",
        report.crash_loops.severity.label(),
        report.crash_loops.summary
    ));
    for unit in &report.crash_loops.crashing_units {
        let tag = if unit.is_crash_loop { "LOOP" } else { "FAIL" };
        let exit_str = unit
            .exec_main_status
            .map_or_else(|| "-".to_owned(), |c| c.to_string());
        lines.push(format!(
            "  {tag} [{}] {}: {}/{} (restarts={}, result={}, exit={})",
            unit.scope.label(),
            unit.unit,
            unit.active_state,
            unit.sub_state,
            unit.n_restarts,
            unit.result,
            exit_str
        ));
    }
    for dump in &report.crash_loops.coredumps_by_exe {
        let sig = dump.last_signal.as_deref().unwrap_or("-");
        lines.push(format!(
            "  coredump: {} x{} ({}, last_sig={})",
            dump.exe,
            dump.count,
            format_bytes(dump.total_bytes),
            sig
        ));
    }

    // 4. Rex & OSC 7577 resume coverage
    lines.push(format!(
        "[{}] 4. Rex & OSC 7577 resume: {}",
        report.rex.severity.label(),
        report.rex.summary
    ));
    lines.push(format!(
        "  rex.service={} ({}) socket={} present={}",
        report.rex.service_active,
        report.rex.service_substate.as_deref().unwrap_or("-"),
        if report.rex.socket_path.is_empty() {
            "<unknown>"
        } else {
            &report.rex.socket_path
        },
        report.rex.socket_present
    ));
    for block in &report.rex.blocks {
        let s_lbl = block.session_label.as_deref().unwrap_or(&block.session_id);
        let b_lbl = block.block_label.as_deref().unwrap_or(&block.block_id);
        let detail = match (&block.program, &block.rule_or_reason) {
            (Some(prog), Some(info)) => format!(" program={prog} ({info})"),
            (Some(prog), None) => format!(" program={prog}"),
            (None, Some(info)) => format!(" ({info})"),
            (None, None) => String::new(),
        };
        lines.push(format!(
            "  block [{}/{}] {}: osc7577={}{detail}",
            s_lbl,
            b_lbl,
            block.block_id,
            block.osc7577_status.label()
        ));
    }

    // 5. Orphaned Kiln claims
    lines.push(format!(
        "[{}] 5. Orphaned Kiln claims: {}",
        report.orphaned_claims.severity.label(),
        report.orphaned_claims.summary
    ));
    for claim in &report.orphaned_claims.orphaned_claims {
        let fence = claim
            .fence
            .map_or_else(|| "?".to_owned(), |f| f.to_string());
        lines.push(format!(
            "  ORPHAN [fence #{fence}] {} (holder={}/{} session={}): {}",
            claim.scope, claim.holder_tool, claim.holder_host, claim.holder_session, claim.reason
        ));
    }
    for claim in &report.orphaned_claims.active_claims {
        let fence = claim
            .fence
            .map_or_else(|| "?".to_owned(), |f| f.to_string());
        lines.push(format!(
            "  active [fence #{fence}] {} (holder={}/{} session={}): {}",
            claim.scope, claim.holder_tool, claim.holder_host, claim.holder_session, claim.reason
        ));
    }

    lines.push(String::new());
    lines.push(format!(
        "summary: {} (PASS={} WARN={} CRIT={})",
        report.overall_severity.label(),
        report.summary.pass,
        report.summary.warn,
        report.summary.crit
    ));

    lines.join("\n")
}

pub(crate) fn render_host_report_json(report: &HostDiagnoseReport) -> Result<String, String> {
    serde_json::to_string_pretty(report)
        .map_err(|err| format!("failed to serialize host diagnose report: {err}"))
}

// ---------------------------------------------------------------------------
// Imperative shell
// ---------------------------------------------------------------------------

fn non_empty_trimmed(raw: Option<String>) -> Option<String> {
    raw.and_then(|value| {
        let trimmed = value.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    })
}

fn resolve_host_claims_url_with<F, R>(
    cli_override: Option<&str>,
    get_env: F,
    read_file: R,
) -> String
where
    F: Fn(&str) -> Option<String>,
    R: Fn(&std::path::Path) -> Option<String>,
{
    let cli_clean = cli_override.map(str::trim).filter(|v| !v.is_empty());
    let env_claims = non_empty_trimmed(get_env("KILN_CLAIMS_URL"));
    let env_kiln_url = non_empty_trimmed(get_env("KILN_URL"));
    let env_fleet_server = non_empty_trimmed(get_env("KILN_FLEET_SERVER"));
    let env_fleet_url = non_empty_trimmed(get_env("KILN_FLEET_URL"));
    if cli_clean.is_some()
        || env_claims.is_some()
        || env_kiln_url.is_some()
        || env_fleet_server.is_some()
        || env_fleet_url.is_some()
    {
        resolve_claims_url(
            cli_clean,
            env_claims.as_deref().or(env_kiln_url.as_deref()),
            env_fleet_server.as_deref(),
            env_fleet_url.as_deref(),
        )
    } else {
        onix_kiln_cli::ops_tools::common::resolve_kiln_claims_url_with(None, get_env, read_file)
    }
}

pub(crate) fn run_host(args: &HostArgs) -> i32 {
    let claims_url = resolve_host_claims_url_with(
        args.claims_url.as_deref(),
        |key| std::env::var(key).ok(),
        |path| {
            onix_kiln_cli::ops_tools::common::read_bounded_regular_config(
                path,
                onix_kiln_cli::ops_tools::common::MAX_COORDINATOR_CONFIG_BYTES,
            )
        },
    );

    let script = build_ssh_probe_script(args.user.as_deref());
    let probe_stdout = match execute_probe(&args.host, &script) {
        Ok(stdout) => stdout,
        Err(err) => {
            eprintln!("kiln doctor host {}: {err}", args.host);
            return super::EXIT_FAILURE;
        }
    };

    let claims_fetch = fetch_claims_json(&claims_url);
    let claims_ref = match &claims_fetch {
        Ok(body) => Ok(body.as_str()),
        Err(err) => Err(err.as_str()),
    };

    let report = match evaluate_probe_output(&args.host, &probe_stdout, &claims_url, claims_ref) {
        Ok(report) => report,
        Err(err) => {
            eprintln!("kiln doctor host {}: {err}", args.host);
            return super::EXIT_FAILURE;
        }
    };

    let rendered = if args.is_json {
        match render_host_report_json(&report) {
            Ok(json) => json,
            Err(err) => {
                eprintln!("kiln doctor host: {err}");
                return super::EXIT_FAILURE;
            }
        }
    } else {
        render_host_report_text(&report)
    };
    println!("{rendered}");
    exit_code_for_host(&report)
}

fn is_local_target(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1" {
        return true;
    }
    if host.contains('@') {
        return false;
    }
    if let Some(local) = super::read_local_hostname()
        && short_hostname(&local).eq_ignore_ascii_case(short_hostname(host))
    {
        return true;
    }
    false
}

fn execute_probe(host: &str, script: &str) -> Result<String, String> {
    let mut cmd = if is_local_target(host) {
        let mut local_cmd = Command::new("sh");
        local_cmd.arg("-s");
        local_cmd
    } else {
        let mut ssh_cmd = Command::new("ssh");
        ssh_cmd
            .arg("-o")
            .arg("BatchMode=yes")
            .arg("-o")
            .arg(format!("ConnectTimeout={SSH_CONNECT_TIMEOUT_SECS}"))
            .arg("-o")
            .arg("ServerAliveInterval=5")
            .arg("-o")
            .arg("ServerAliveCountMax=2")
            .arg("--")
            .arg(host)
            .arg("sh -s");
        ssh_cmd
    };

    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("failed to spawn probe command: {err}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(script.as_bytes())
            .map_err(|err| format!("failed to write probe script to stdin: {err}"))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|err| format!("failed waiting for probe output: {err}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if stdout.contains(SECTION_HEADER) && stdout.contains(SECTION_END) {
        return Ok(stdout);
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let status_desc = output.status.code().map_or_else(
        || "terminated by signal".to_owned(),
        |c| format!("exit {c}"),
    );
    if stderr.is_empty() {
        Err(format!(
            "probe failed ({status_desc}) with incomplete output"
        ))
    } else {
        Err(format!("probe failed ({status_desc}): {stderr}"))
    }
}

fn fetch_claims_json(url: &str) -> Result<String, String> {
    let client = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(CLAIMS_HTTP_TIMEOUT_SECS))
        .timeout_read(std::time::Duration::from_secs(CLAIMS_HTTP_TIMEOUT_SECS))
        .build();
    match client.get(url).call() {
        Ok(resp) => resp
            .into_string()
            .map_err(|err| format!("failed to read response body: {err}")),
        Err(err) => Err(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aborted_britton_desktop_probe() -> String {
        r#"===KILN_HOST_DIAG_V1===
---META---
hostname=britton-desktop
target_user=brittonr
target_uid=1000
timestamp=2026-12-09T04:15:00Z
---CURRENT_SYSTEM---
/nix/store/aaaa1111111111111111111111111111-nixos-system-britton-desktop-26.11
---GENERATIONS---
410	2026-12-07T18:10:00-0500	/nix/store/00001111111111111111111111111111-nixos-system-britton-desktop-26.11
411	2026-12-08T10:00:00-0500	/nix/store/99991111111111111111111111111111-nixos-system-britton-desktop-26.11
412	2026-12-08T21:30:00-0500	/nix/store/aaaa1111111111111111111111111111-nixos-system-britton-desktop-26.11
413	2026-12-09T04:10:02-0500	/nix/store/bbbb2222222222222222222222222222-nixos-system-britton-desktop-26.11
---SWITCH_UNITS---
clan-switch-britton-desktop-7f8a1b2c.service	loaded	failed	failed	exit-code	101	Tue 2026-12-09 04:10:15 EST
---SWITCH_JOURNAL---
2026-12-09T04:10:15-05:00 britton-desktop systemd[1]: clan-switch-britton-desktop-7f8a1b2c.service: Failed with result 'exit-code'.
2026-12-09T04:10:15-05:00 britton-desktop systemd[1]: clan-switch-britton-desktop-7f8a1b2c.service: Main process exited, code=exited, status=101/n/a
---SWITCH_RECEIPTS---
---SYSTEM_ENABLED_INACTIVE---
kiln-web-service.service	enabled	inactive	dead	simple	success	0
rex-tailscale-serve.service	enabled	inactive	dead	simple	success	0
caddy.service	enabled	inactive	dead	notify	success	0
sshd-keygen.service	enabled	inactive	dead	oneshot	success	0
nix-gc.timer	enabled	inactive	dead	timer	success	0
---USER_ENABLED_INACTIVE---
rex.service	enabled	inactive	dead	notify	success	0
---CRASHING_SYSTEM_UNITS---
qwen38-p150x2.service	activating	auto-restart	signal	47	134
---CRASHING_USER_UNITS---
---COREDUMPS---
[{"time":1796791000000000,"pid":41001,"uid":0,"gid":0,"sig":6,"corefile":"present","exe":"/nix/store/xyz-llama-cpp/bin/llama-server","size":4831838208},{"time":1796791060000000,"pid":41220,"uid":0,"gid":0,"sig":6,"corefile":"present","exe":"/nix/store/xyz-llama-cpp/bin/llama-server","size":4831838208}]
---REX_STATUS---
service_active=inactive
service_substate=dead
socket_path=/run/user/1000/rex/server.sock
socket_present=false
rex_bin_present=true
---REX_BLOCKS---
---PROCESSES---
1	0	systemd	/sbin/init
512	0	sshd	sshd: /nix/store/sshd -D
990	0	kiln-fleet	/nix/store/kiln-fleet/bin/kiln-fleet serve
===KILN_HOST_DIAG_END===
"#
        .to_owned()
    }

    fn aborted_britton_desktop_claims_json() -> String {
        r#"{
            "claims": [
                {
                    "identity": "claim-deploy-lock",
                    "fence": 4689,
                    "state": "open",
                    "scope": {
                        "target": {"machine": "britton-desktop"},
                        "path": {"path": "system"}
                    },
                    "holder": {
                        "tool": "onix-deploy",
                        "host": "britton-desktop",
                        "session": "onix-deploy-2887103"
                    },
                    "purpose": "deploy britton-desktop",
                    "expires_ms": 1796800000000
                },
                {
                    "identity": "claim-agy-workday",
                    "fence": 4674,
                    "state": "open",
                    "scope": {
                        "target": {"repository": "brittonr/workday-rs"},
                        "path": {"path": "crates/workday-cli"}
                    },
                    "extra_scopes": [
                        {
                            "target": {"repository": "brittonr/workday-rs"},
                            "path": {"path": "crates/workday-core"}
                        }
                    ],
                    "holder": {
                        "tool": "antigravity",
                        "host": "britton-desktop",
                        "session": "a5570c44"
                    },
                    "purpose": "workday refactor",
                    "expires_ms": 1796805000000
                },
                {
                    "identity": "claim-other-host",
                    "fence": 4693,
                    "state": "open",
                    "scope": {
                        "target": {"repository": "onixresearch/kiln"},
                        "path": {"path": "crates/kiln-cli"}
                    },
                    "holder": {
                        "tool": "antigravity",
                        "host": "aspen3",
                        "session": "a7ad9b55"
                    },
                    "purpose": "host-diagnose"
                }
            ]
        }"#
        .to_owned()
    }

    fn healthy_aspen3_probe() -> String {
        r#"===KILN_HOST_DIAG_V1===
---META---
hostname=aspen3
target_user=brittonr
target_uid=1000
timestamp=2026-12-09T04:50:00Z
---CURRENT_SYSTEM---
/nix/store/fw9qgrzdpgjn1yqif0a57v769bah6jvs-nixos-system-aspen3-26.11
---GENERATIONS---
211	2026-12-08T14:52:54-0500	/nix/store/6invf292q4lzphmy2dg3z0jbml2ll5cr-nixos-system-aspen3-26.11
212	2026-12-08T16:01:24-0500	/nix/store/x2jk7y4nw2l594b5lz6gdncjnasidmr7-nixos-system-aspen3-26.11
213	2026-12-08T19:20:41-0500	/nix/store/dd57wbxr61y4ih3vqsl41kdrq0xw26lg-nixos-system-aspen3-26.11
214	2026-12-08T21:27:19-0500	/nix/store/fw9qgrzdpgjn1yqif0a57v769bah6jvs-nixos-system-aspen3-26.11
---SWITCH_UNITS---
---SWITCH_JOURNAL---
2026-12-08T21:27:25-05:00 aspen3 systemd[1]: onix-deploy-switch-9c12ab34.service: Consumed 666ms CPU time.
2026-12-08T21:27:25-05:00 aspen3 systemd[1]: onix-deploy-switch-9c12ab34.service: Deactivated successfully.
---SWITCH_RECEIPTS---
---SYSTEM_ENABLED_INACTIVE---
sshd-keygen.service	enabled	inactive	dead	oneshot	success	0
nix-gc.timer	enabled	inactive	dead	timer	success	0
---USER_ENABLED_INACTIVE---
---CRASHING_SYSTEM_UNITS---
---CRASHING_USER_UNITS---
---COREDUMPS---
---REX_STATUS---
service_active=active
service_substate=running
socket_path=/run/user/1000/rex/server.sock
socket_present=true
rex_bin_present=true
---REX_BLOCKS---
SESSION	session:01a23dd6	work
BLOCK	session:01a23dd6	work	block:001	agy-main	com.superlogical.terminal	trusted	agy	agy
BLOCK	session:01a23dd6	work	block:002	shell	com.superlogical.terminal	none		
SESSION	session:01a25207	mneme
BLOCK	session:01a25207	mneme	block:003	omp-main	com.superlogical.terminal	trusted	omp	omp
---PROCESSES---
1	0	systemd	/sbin/init
2200	1000	rex	/nix/store/rex/bin/rex server
4100	1000	agy	/home/brittonr/.gemini/antigravity-cli/bin/agy --resume a7ad9b55
4200	1000	omp	/nix/store/omp/bin/omp --session s-123
===KILN_HOST_DIAG_END===
"#
        .to_owned()
    }

    fn healthy_aspen3_claims_json() -> String {
        r#"{
            "claims": [
                {
                    "identity": "claim-kiln",
                    "fence": 4693,
                    "state": "open",
                    "scope": {
                        "target": {"repository": "onixresearch/kiln"},
                        "path": {"path": "crates/kiln-cli"}
                    },
                    "holder": {
                        "tool": "antigravity",
                        "host": "aspen3",
                        "session": "a7ad9b55"
                    }
                },
                {
                    "identity": "claim-omp",
                    "fence": 4695,
                    "state": "open",
                    "scope": {
                        "target": {"repository": "onixresearch/mneme"},
                        "path": {"path": "crates/mneme-desktop"}
                    },
                    "holder": {
                        "tool": "omp",
                        "host": "aspen3",
                        "session": "omp-mneme-99999999"
                    }
                }
            ]
        }"#
        .to_owned()
    }

    #[test]
    fn parses_valid_and_invalid_host_subcommand_args() {
        assert_eq!(
            super::super::parse_args(["host", "britton-desktop"].into_iter().map(str::to_owned)),
            Ok(super::super::Action::Host(HostArgs {
                host: "britton-desktop".to_owned(),
                is_json: false,
                claims_url: None,
                user: None,
            }))
        );
        assert_eq!(
            super::super::parse_args(
                [
                    "host",
                    "--json",
                    "britton-desktop",
                    "--claims-url",
                    "http://100.110.43.11:8095",
                    "--user",
                    "brittonr",
                ]
                .into_iter()
                .map(str::to_owned)
            ),
            Ok(super::super::Action::Host(HostArgs {
                host: "britton-desktop".to_owned(),
                is_json: true,
                claims_url: Some("http://100.110.43.11:8095/v1/claims".to_owned()),
                user: Some("brittonr".to_owned()),
            }))
        );
        assert_eq!(
            super::super::parse_args(["host", "--help"].into_iter().map(str::to_owned)),
            Ok(super::super::Action::HostHelp)
        );

        for bad in [
            vec!["host"],
            vec!["host", "--json"],
            vec!["host", "a", "b"],
            vec!["host", "britton-desktop", "--json", "--json"],
            vec!["host", "britton-desktop", "--claims-url", "ftp://bad"],
            vec!["host", "britton-desktop", "--user", "bad;rm -rf"],
            vec!["host", "bad host;id"],
            vec!["host", "britton-desktop", "--unknown"],
        ] {
            assert!(
                matches!(
                    super::super::parse_args(bad.into_iter().map(str::to_owned)),
                    Err(super::super::Error::Usage(_))
                ),
                "expected usage error"
            );
        }
    }

    #[test]
    fn aborted_britton_desktop_switch_fixture_triggers_all_five_forensic_sections()
    -> Result<(), String> {
        let probe = aborted_britton_desktop_probe();
        let claims = aborted_britton_desktop_claims_json();
        let report = evaluate_probe_output(
            "britton-desktop",
            &probe,
            "http://100.110.43.11:8095/v1/claims",
            Ok(&claims),
        )?;

        assert!(!report.is_ok);
        assert_eq!(report.overall_severity, Severity::Crit);
        assert_eq!(exit_code_for_host(&report), 1);
        assert_eq!(
            report.summary,
            SeverityCounts {
                pass: 0,
                warn: 0,
                crit: 5
            }
        );

        // 1. NixOS generations & switch
        assert_eq!(report.nixos.severity, Severity::Crit);
        assert_eq!(report.nixos.generations.len(), 3);
        assert_eq!(
            report.nixos.generations.first().map(|g| g.generation),
            Some(413)
        );
        assert_eq!(report.nixos.current_generation, Some(412));
        assert_eq!(report.nixos.current_matches_latest, Some(false));
        let sw = report
            .nixos
            .latest_switch
            .as_ref()
            .ok_or("missing latest_switch")?;
        assert_eq!(sw.unit, "clan-switch-britton-desktop-7f8a1b2c.service");
        assert_eq!(sw.exit_code, Some(101));
        assert!(!sw.succeeded);

        // 2. Enabled-but-inactive units
        assert_eq!(report.enabled_inactive.severity, Severity::Crit);
        let core_names: Vec<&str> = report
            .enabled_inactive
            .core_inactive
            .iter()
            .map(|u| u.unit.as_str())
            .collect();
        assert!(core_names.contains(&"rex.service"), "{core_names:?}");
        assert!(
            core_names.contains(&"kiln-web-service.service"),
            "{core_names:?}"
        );
        assert!(
            core_names.contains(&"rex-tailscale-serve.service"),
            "{core_names:?}"
        );
        assert_eq!(report.enabled_inactive.long_running_inactive.len(), 1);
        assert_eq!(
            report
                .enabled_inactive
                .long_running_inactive
                .first()
                .map(|u| u.unit.as_str()),
            Some("caddy.service")
        );
        assert_eq!(
            report.enabled_inactive.oneshots_and_timers_inactive.len(),
            2
        );

        // 3. Crash loops & coredump burn
        assert_eq!(report.crash_loops.severity, Severity::Crit);
        assert_eq!(report.crash_loops.crashing_units.len(), 1);
        let qwen = report
            .crash_loops
            .crashing_units
            .first()
            .ok_or("missing crashing unit")?;
        assert_eq!(qwen.unit, "qwen38-p150x2.service");
        assert_eq!(qwen.n_restarts, 47);
        assert!(qwen.is_crash_loop);
        assert_eq!(report.crash_loops.coredump_count, 2);
        assert_eq!(report.crash_loops.coredump_total_bytes, 9_663_676_416);

        // 4. Rex & OSC 7577
        assert_eq!(report.rex.severity, Severity::Crit);
        assert_eq!(report.rex.service_active, "inactive");
        assert!(!report.rex.socket_present);

        // 5. Orphaned Kiln claims
        assert_eq!(report.orphaned_claims.severity, Severity::Crit);
        assert_eq!(report.orphaned_claims.host_open_claims, 2);
        assert_eq!(report.orphaned_claims.orphaned_claims.len(), 2);
        assert!(report.orphaned_claims.active_claims.is_empty());
        assert!(
            report
                .orphaned_claims
                .orphaned_claims
                .iter()
                .any(|c| c.fence == Some(4689) && c.is_system_scope)
        );
        assert!(
            report
                .orphaned_claims
                .orphaned_claims
                .iter()
                .any(|c| c.fence == Some(4674) && !c.is_system_scope)
        );

        // Render text & JSON round-trip
        let text = render_host_report_text(&report);
        assert!(
            text.contains("[CRIT] 1. NixOS generations & switch:"),
            "{text}"
        );
        assert!(text.contains("exit_code=101"), "{text}");
        assert!(text.contains("CORE [user] rex.service"), "{text}");
        assert!(
            text.contains("CORE [system] kiln-web-service.service"),
            "{text}"
        );
        assert!(
            text.contains("LOOP [system] qwen38-p150x2.service"),
            "{text}"
        );
        assert!(text.contains("9.00 GiB"), "{text}");
        assert!(text.contains("ORPHAN [fence #4689]"), "{text}");
        assert!(
            text.contains("summary: CRIT (PASS=0 WARN=0 CRIT=5)"),
            "{text}"
        );

        let json = render_host_report_json(&report)?;
        let decoded: HostDiagnoseReport =
            serde_json::from_str(&json).map_err(|err| err.to_string())?;
        assert_eq!(decoded, report);
        Ok(())
    }

    #[test]
    fn healthy_aspen3_fixture_passes_all_five_sections() -> Result<(), String> {
        let probe = healthy_aspen3_probe();
        let claims = healthy_aspen3_claims_json();
        let report = evaluate_probe_output(
            "aspen3",
            &probe,
            "http://100.110.43.11:8095/v1/claims",
            Ok(&claims),
        )?;

        assert!(report.is_ok);
        assert_eq!(report.overall_severity, Severity::Pass);
        assert_eq!(exit_code_for_host(&report), 0);
        assert_eq!(
            report.summary,
            SeverityCounts {
                pass: 5,
                warn: 0,
                crit: 0
            }
        );

        assert_eq!(report.nixos.current_generation, Some(214));
        assert_eq!(report.nixos.current_matches_latest, Some(true));
        let sw = report
            .nixos
            .latest_switch
            .as_ref()
            .ok_or("missing latest switch")?;
        assert_eq!(sw.unit, "onix-deploy-switch-9c12ab34.service");
        assert_eq!(sw.source, "journal");
        assert!(sw.succeeded);
        assert_eq!(sw.exit_code, Some(0));

        assert!(report.enabled_inactive.core_inactive.is_empty());
        assert!(report.enabled_inactive.long_running_inactive.is_empty());
        assert_eq!(
            report.enabled_inactive.oneshots_and_timers_inactive.len(),
            2
        );

        assert!(report.crash_loops.crashing_units.is_empty());
        assert_eq!(report.crash_loops.coredump_count, 0);

        assert_eq!(report.rex.service_active, "active");
        assert!(report.rex.socket_present);
        assert_eq!(report.rex.session_count, 2);
        assert_eq!(report.rex.block_count, 3);
        assert_eq!(report.rex.trusted_blocks, 2);
        assert_eq!(report.rex.untrusted_blocks, 0);
        assert_eq!(report.rex.none_blocks, 1);

        assert_eq!(report.orphaned_claims.host_open_claims, 2);
        assert!(report.orphaned_claims.orphaned_claims.is_empty());
        assert_eq!(report.orphaned_claims.active_claims.len(), 2);

        let text = render_host_report_text(&report);
        assert!(
            text.contains("summary: PASS (PASS=5 WARN=0 CRIT=0)"),
            "{text}"
        );
        let json = render_host_report_json(&report)?;
        let decoded: HostDiagnoseReport =
            serde_json::from_str(&json).map_err(|err| err.to_string())?;
        assert_eq!(decoded, report);
        Ok(())
    }

    #[test]
    fn handles_untrusted_osc7577_text_coredumps_receipt_and_claims_error() -> Result<(), String> {
        let probe = r#"===KILN_HOST_DIAG_V1===
---META---
hostname=worker1
target_user=brittonr
target_uid=1000
timestamp=2026-12-09T04:55:00Z
---CURRENT_SYSTEM---
/nix/store/1111-nixos-system-worker1
---GENERATIONS---
12	2026-12-09T04:00:00-0500	/nix/store/1111-nixos-system-worker1
---SWITCH_UNITS---
---SWITCH_JOURNAL---
---SWITCH_RECEIPTS---
abc999.rc	2026-12-09T04:05:00-0500	101
---SYSTEM_ENABLED_INACTIVE---
---USER_ENABLED_INACTIVE---
---CRASHING_SYSTEM_UNITS---
---CRASHING_USER_UNITS---
---COREDUMPS---
Tue 2026-12-08 23:39:19 EST 3717169 1555 998 SIGABRT present /nix/store/bin/lean 640.2K
Tue 2026-12-08 23:39:47 EST 3720833 1555 998 SIGXFSZ present /nix/store/bin/lean 5.1M
---REX_STATUS---
service_active=active
service_substate=running
socket_path=/run/user/1000/rex/server.sock
socket_present=true
rex_bin_present=true
---REX_BLOCKS---
SESSION	session:1	main
BLOCK	session:1	main	block:1	omp	com.superlogical.terminal	untrusted	omp	no_rule
---PROCESSES---
1	0	systemd	/sbin/init
===KILN_HOST_DIAG_END===
"#;

        let report = evaluate_probe_output(
            "worker1",
            probe,
            "http://127.0.0.1:8095/v1/claims",
            Err("connection refused"),
        )?;

        assert_eq!(report.nixos.severity, Severity::Crit);
        let sw = report
            .nixos
            .latest_switch
            .as_ref()
            .ok_or("missing receipt")?;
        assert_eq!(sw.source, "receipt");
        assert_eq!(sw.exit_code, Some(101));
        assert!(!sw.succeeded);

        assert_eq!(report.crash_loops.severity, Severity::Warn);
        assert_eq!(report.crash_loops.coredump_count, 2);
        assert!(report.crash_loops.coredump_total_bytes > 5 * 1024 * 1024);

        assert_eq!(report.rex.severity, Severity::Warn);
        assert_eq!(report.rex.untrusted_blocks, 1);

        assert_eq!(report.orphaned_claims.severity, Severity::Warn);
        assert_eq!(
            report.orphaned_claims.fetch_error.as_deref(),
            Some("connection refused")
        );
        Ok(())
    }

    #[test]
    fn ssh_probe_script_is_safe_non_autostarting_and_redacts_resume_secrets() {
        let script = build_ssh_probe_script(Some("brittonr"));
        assert!(script.contains("REQ_USER='brittonr'"));
        assert!(script.contains("--autostart=false"));
        assert!(script.contains(r#"coredumpctl list --since "1 hour ago""#));
        assert!(script.contains("com.superlogical.terminal.program_resume_records"));
        assert!(!script.contains("$c.command"));
        assert!(!script.contains("$c.env"));
        assert!(!script.contains("$c.reported_command"));
    }

    #[test]
    fn claims_url_normalization_and_human_size_parsing() {
        assert_eq!(
            normalize_claims_url("http://100.110.43.11:8095/"),
            "http://100.110.43.11:8095/v1/claims"
        );
        assert_eq!(
            normalize_claims_url("http://100.110.43.11:8095/v1/claims"),
            "http://100.110.43.11:8095/v1/claims"
        );
        assert_eq!(
            resolve_claims_url(None, None, Some("http://100.110.43.11:8095"), None),
            "http://100.110.43.11:8095/v1/claims"
        );
        assert_eq!(parse_human_size("4.5G"), Some(4_831_838_208));
        assert_eq!(parse_human_size("512K"), Some(524_288));
        assert_eq!(parse_human_size("-"), Some(0));
        assert_eq!(parse_human_size("-5G"), None);
        assert_eq!(parse_human_size("NaN"), None);
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.00 MiB");
        assert_eq!(format_bytes(4_831_838_208), "4.50 GiB");
    }

    #[test]
    fn empty_kiln_claims_url_does_not_shadow_kiln_url_or_hosts_toml() {
        let env_with_kiln_url = std::collections::BTreeMap::from([
            ("KILN_CLAIMS_URL", "   ".to_owned()),
            ("KILN_URL", "http://100.110.43.11:8095".to_owned()),
        ]);
        assert_eq!(
            resolve_host_claims_url_with(None, |k| env_with_kiln_url.get(k).cloned(), |_| None),
            "http://100.110.43.11:8095/v1/claims"
        );

        let env_empty_only = std::collections::BTreeMap::from([
            ("KILN_CLAIMS_URL", String::new()),
            ("KILN_URL", "  ".to_owned()),
            ("HOME", "/home/brittonr".to_owned()),
        ]);
        let hosts_toml =
            "default_host = \"aspen\"\n[hosts.aspen]\nurl = \"http://100.110.43.11:8095\"\n";
        assert_eq!(
            resolve_host_claims_url_with(
                None,
                |k| env_empty_only.get(k).cloned(),
                |path| {
                    if path == std::path::Path::new("/home/brittonr/.config/kiln/hosts.toml") {
                        Some(hosts_toml.to_owned())
                    } else {
                        None
                    }
                },
            ),
            "http://100.110.43.11:8095/v1/claims"
        );
    }
}
