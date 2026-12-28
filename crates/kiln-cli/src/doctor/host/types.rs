//! Data models and constants for `kiln doctor host`.

use serde::{Deserialize, Serialize};

pub(crate) const HOST_REPORT_SCHEMA_V1: &str = "kiln.doctor-host-report.v1";
pub(crate) const DEFAULT_CLAIMS_URL: &str = "http://127.0.0.1:8095/v1/claims";
pub(super) const CLAIMS_HTTP_TIMEOUT_SECS: u64 = 3;
pub(super) const SSH_CONNECT_TIMEOUT_SECS: u64 = 10;
pub(super) const COREDUMP_CRIT_BYTES: u64 = 500 * 1024 * 1024;
pub(super) const COREDUMP_CRIT_COUNT: usize = 10;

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

pub(super) const CORE_SYSTEM_UNITS: &[&str] = &[
    "kiln-fleet.service",
    "kiln-web-service.service",
    "kiln-tailnet-proxy.service",
    "kiln-web-proxy-auth.service",
    "rex-tailscale-serve.service",
    "sshd.service",
    "tailscaled.service",
];

pub(super) const CORE_USER_UNITS: &[&str] = &["rex.service"];

pub(super) const SECTION_HEADER: &str = "===KILN_HOST_DIAG_V1===";
pub(super) const SECTION_END: &str = "===KILN_HOST_DIAG_END===";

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
    pub(super) const fn label(self) -> &'static str {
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
    pub(super) const fn label(self) -> &'static str {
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
pub(super) struct ProcessEntry {
    pub(super) pid: u32,
    pub(super) uid: Option<u32>,
    pub(super) comm: String,
    pub(super) args: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct OpenClaimRecord {
    pub(super) identity: Option<String>,
    pub(super) fence: Option<i64>,
    pub(super) scope: String,
    pub(super) is_system_scope: bool,
    pub(super) holder_tool: String,
    pub(super) holder_host: String,
    pub(super) holder_session: String,
    pub(super) purpose: Option<String>,
    pub(super) expires_ms: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct CoredumpEntry {
    pub(super) exe: String,
    pub(super) size_bytes: u64,
    pub(super) signal: Option<String>,
}
