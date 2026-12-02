//! Production Kiln Factory Steering Cockpit (`/cockpit`), operator action
//! handler (`POST /cockpit/action`), and `kiln-ui-core` safety-tier evaluator
//! (`POST /api/cockpit/evaluate`).
//!
//! Zero edits to frozen `crates/kiln-web-service/src/*.js` — rendered directly
//! from Rust using Kiln's authoritative NASA-1975 `identity.css` standard,
//! pure HTML5 `<form>` operator controls (zero inline JavaScript, strict CSP
//! compliant), and backed by `kiln-ui-core::safety`.

use std::collections::{BTreeMap, BTreeSet};

use kiln_core::fleet::action_witnesses::{
    ActionBlock, CallerAuthContext, SlurmCairnDagInput, SlurmReadiness, VerifiedClaimRelease,
    VerifiedClaimRenew, VerifiedDispatchToggle, VerifiedFinalizerForceClear, VerifiedMachineDrain,
    VerifiedMachinePause, VerifiedMachineResume, VerifiedMergeTrainDequeue,
    VerifiedMergeTrainFlush, VerifiedMergeTrainPause, VerifiedMergeTrainReorder,
    VerifiedMergeTrainResume, VerifiedOperatorCapability, VerifiedProjectsSyncCairns,
    VerifiedSlurmCairnDagLaunch, prove_claim_release, prove_claim_renew, prove_dispatch_toggle,
    prove_finalizer_force_clear, prove_machine_drain, prove_machine_pause, prove_machine_resume,
    prove_merge_train_dequeue, prove_merge_train_flush, prove_merge_train_pause,
    prove_merge_train_reorder, prove_merge_train_resume, prove_operator_capability,
    prove_projects_sync_cairns, prove_slurm_cairn_dag_launch,
};
use kiln_core::fleet::cairn_dag::CairnLaunchCandidate;
use kiln_core::fleet::scheduling::FleetDisruptionBudget;
use kiln_core::fleet::wire_types::{CairnChangeId, HexIdentity, MachineLabel};
use kiln_ui_core::safety::{CONTROL_FRESHNESS_MS, RunOutcome, Verb, check_run_verb};
use serde::Deserialize;
use serde_json::Value;

use crate::engine::ApiResponse;

/// HTML entrypoint for the production Steering Cockpit.
pub const ROUTE: &str = "/cockpit";
/// Same-origin stylesheet route served under `style-src 'self'`.
pub const CSS_ROUTE: &str = "/cockpit.css";
/// Operator-authenticated HTML form action route (zero inline JS).
pub const ACTION_ROUTE: &str = "/cockpit/action";
/// Authenticated `kiln-ui-core` safety evaluator endpoint.
pub const EVALUATE_ROUTE: &str = "/api/cockpit/evaluate";
/// Strict Content-Security-Policy for `/cockpit`: zero scripts, same-origin
/// stylesheets (`/identity.css`, `/cockpit.css`), and same-origin HTML5 form
/// submission (`POST /cockpit/action`).
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'none'; style-src 'self'; connect-src 'none'; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'; form-action 'self'";
/// Maximum request body accepted by `POST /api/cockpit/evaluate` (`16 KiB`).
pub const MAX_BODY_BYTES: usize = 16_384;
/// Maximum request body accepted by `POST /cockpit/action` (`128 KiB`).
pub const MAX_ACTION_BODY_BYTES: usize = 131_072;
/// Maximum query-string length inspected when parsing `/cockpit?modules=...`.
pub const MAX_MODULES_QUERY_BYTES: usize = 512;
/// Maximum comma-separated module tokens inspected in `?modules=...`.
pub const MAX_MODULE_TOKENS: usize = 16;

const MAX_DISPLAYED_CONDITIONS: usize = 6;
const MAX_DISPLAYED_CLAIMS: usize = 12;
const MAX_DISPLAYED_SLURM_PARTITIONS: usize = 16;
const MAX_DISPLAYED_SLURM_JOBS: usize = 24;
const MAX_DISPLAYED_CAIRN_PROJECTS: usize = 24;
const MAX_DISPLAYED_CAIRN_CHANGES_PER_PROJECT: usize = 24;
const MAX_DISPLAYED_WORK_ITEMS: usize = 25;
const MAX_DISPLAYED_FAIRNESS_TENANTS: usize = 24;
const MAX_DISPLAYED_MERGE_QUEUE_PRS: usize = 32;
const MAX_DISPLAYED_MERGE_QUEUE_SKIPPED: usize = 16;
const MAX_DISPLAYED_MERGE_QUEUE_EVENTS: usize = 5;
const MAX_DISPLAYED_MERGE_QUEUE_PATHS_PER_ROW: usize = 2;
const MAX_DISPLAYED_MERGE_QUEUE_CONFLICTS_PER_EVENT: usize = 3;
const MAX_MERGE_TRAIN_REASON_BYTES: usize = 256;
const MAX_SLURM_PARTITION_BYTES: usize = 64;
const MAX_DISPLAYED_SHA_CHARS: usize = 12;

/// Same-origin CSS served at `/cockpit.css` under `style-src 'self'` after `/identity.css`.
pub const COCKPIT_CSS: &str = "\
*,*::before,*::after{box-sizing:border-box}\
body{margin:0;padding:18px;background:var(--background);color:var(--foreground);font-family:var(--sans)}\
a{color:var(--link)}\
.shell{max-width:1040px;width:100%;margin:0 auto;display:flex;flex-direction:column;gap:14px;min-width:0}\
.bar{display:flex;align-items:center;justify-content:space-between;gap:12px;border-bottom:2px solid var(--foreground);padding-bottom:10px;flex-wrap:wrap;min-width:0}\
.bar-title{min-width:0;flex:1 1 320px}\
.title{margin:0;font-size:20px}\
.modbar{display:flex;align-items:center;gap:6px;flex-wrap:wrap;min-width:0}\
.card{border:1px solid var(--frame);background:var(--secondary);padding:12px;display:flex;flex-direction:column;gap:8px;min-width:0}\
.card-title{font-family:var(--mono);font-size:12px;font-weight:700}\
.sub-title{font-family:var(--mono);font-size:12px;font-weight:700;margin-bottom:6px}\
.row{display:flex;align-items:center;justify-content:space-between;gap:10px;padding:8px 0;border-top:1px solid var(--border);flex-wrap:wrap;min-width:0}\
.row:first-child{border-top:none}\
.row-cairn{flex-direction:column;align-items:stretch;gap:6px}\
.cairn-top{display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;min-width:0}\
.cairn-controls{display:flex;align-items:center;gap:8px;flex-wrap:wrap;min-width:0}\
details.cairn-details{margin-top:4px;border-top:1px dashed var(--border);padding-top:6px;width:100%;min-width:0}\
details.cairn-details summary{cursor:pointer;font-family:var(--mono);font-size:11.5px;color:var(--muted-foreground)}\
.tenant-strip{display:flex;flex-wrap:wrap;gap:6px;min-width:0}\
.row-main{min-width:0;flex:1 1 280px;display:flex;flex-direction:column;gap:4px}\
.row-head{display:flex;align-items:center;gap:6px;flex-wrap:wrap;min-width:0}\
.row-full{width:100%;min-width:0}\
.actions{display:flex;align-items:center;gap:8px;flex-wrap:wrap;min-width:0}\
.inline-form{display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap;margin:0;max-width:100%}\
.proof-form{display:flex;flex-direction:column;gap:8px;margin:0}\
.field{padding:5px 7px;font:12px/1.2 var(--mono);border:1px solid var(--frame);background:var(--background);color:var(--foreground);max-width:100%;min-width:0}\
.field::placeholder{color:var(--muted-foreground);opacity:1}\
.check-label{display:inline-flex;align-items:center;gap:4px;white-space:nowrap;font-family:var(--mono);font-size:12px}\
.pill{display:inline-block;padding:2px 6px;border:1px solid var(--border-emphasis);background:var(--muted);font:600 11px/1.3 var(--mono);text-transform:uppercase;white-space:nowrap}\
.pill-banner{white-space:normal;overflow-wrap:anywhere}\
.pill.ok{color:var(--success);background:var(--success-background)}\
.pill.warn{color:var(--warning);background:var(--warning-background)}\
.pill.danger{color:var(--danger);background:var(--danger-background)}\
.mono{font-family:var(--mono);font-size:12px;overflow-wrap:anywhere}\
.muted{color:var(--muted-foreground);font-size:12.5px;overflow-wrap:anywhere}\
.event-list{display:flex;flex-direction:column;gap:6px}\
.event-item{display:flex;align-items:baseline;gap:6px;flex-wrap:wrap;min-width:0}\
.tbl-wrap{width:100%;max-width:100%;overflow-x:auto}\
table.tbl{width:100%;border-collapse:collapse;font:12px/1.4 var(--mono)}\
table.tbl th,table.tbl td{text-align:left;padding:5px 8px;border-top:1px solid var(--border);vertical-align:top;overflow-wrap:anywhere}\
table.tbl th{color:var(--muted-foreground);font-weight:700;text-transform:uppercase;font-size:11px;border-top:none;white-space:nowrap}\
table.tbl td.col-nowrap{white-space:nowrap}\
a.btn,button.btn{display:inline-block;padding:6px 10px;border:1px solid var(--frame);background:var(--secondary);color:var(--foreground);text-decoration:none;font:600 12px/1 var(--mono);text-transform:uppercase;cursor:pointer;white-space:nowrap}\
button.btn-sm{padding:4px 7px;font-size:11px}\
a.btn:hover,button.btn:hover{background:var(--muted)}\
a.btn.mod-on{background:var(--foreground);color:var(--background);border-color:var(--foreground)}\
a.btn.mod-on:hover{opacity:0.85}\
a.btn.mod-off{opacity:0.75;border-style:dashed}\
textarea.proof-in{width:100%;min-height:105px;padding:8px;border:1px solid var(--frame);background:var(--background);color:var(--foreground);font:12px/1.4 var(--mono)}\
pre.proof-out{margin:0;padding:10px;border:1px solid var(--border-emphasis);background:var(--background);color:var(--foreground);font:12px/1.4 var(--mono);overflow:auto}\
.cairn-change-id{min-width:13ch}\
@media(max-width:720px){body{padding:12px}table.tbl{font-size:11.5px}table.tbl th,table.tbl td{padding:4px 5px}table.tbl .field{padding:3px 5px;font-size:11px;max-width:130px}}\
";

const DEFAULT_EGGLOG_SAMPLE: &str = r#"{
  "mode": "workflow_equivalence",
  "old": { "nodes": { "gate": { "kind": "test", "depends_on": ["fmt", "lint"] } } },
  "new": { "nodes": { "gate": { "depends_on": ["lint", "fmt", "fmt"], "kind": "test" } } }
}"#;

/// Individual toggleable panels rendered inside the HTML Steering Cockpit.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum CockpitModule {
    Machines,
    Slurm,
    Cairn,
    Work,
    MergeQueue,
    Finalizers,
    Claims,
    Apis,
    Egglog,
}

impl CockpitModule {
    /// Canonical panel ordering for rendering and pure-HTML toggle links.
    pub const ALL: [Self; 9] = [
        Self::Machines,
        Self::Slurm,
        Self::Cairn,
        Self::Work,
        Self::MergeQueue,
        Self::Finalizers,
        Self::Claims,
        Self::Apis,
        Self::Egglog,
    ];

    /// Lowercase query-parameter identifier for this module.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Machines => "machines",
            Self::Slurm => "slurm",
            Self::Cairn => "cairn",
            Self::Work => "work",
            Self::MergeQueue => "merge_queue",
            Self::Finalizers => "finalizers",
            Self::Claims => "claims",
            Self::Apis => "apis",
            Self::Egglog => "egglog",
        }
    }

    /// Short operator-facing label for the module toggle bar.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Machines => "Machines",
            Self::Slurm => "Slurm",
            Self::Cairn => "Cairn",
            Self::Work => "Work",
            Self::MergeQueue => "Merge Queue",
            Self::Finalizers => "Finalizers",
            Self::Claims => "Claims",
            Self::Apis => "APIs",
            Self::Egglog => "Egglog",
        }
    }

    /// Case-insensitive parser for one module identifier token.
    #[must_use]
    pub fn from_name(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("machines") {
            Some(Self::Machines)
        } else if trimmed.eq_ignore_ascii_case("slurm") {
            Some(Self::Slurm)
        } else if trimmed.eq_ignore_ascii_case("cairn") {
            Some(Self::Cairn)
        } else if trimmed.eq_ignore_ascii_case("work") {
            Some(Self::Work)
        } else if trimmed.eq_ignore_ascii_case("merge_queue") {
            Some(Self::MergeQueue)
        } else if trimmed.eq_ignore_ascii_case("finalizers") {
            Some(Self::Finalizers)
        } else if trimmed.eq_ignore_ascii_case("claims") {
            Some(Self::Claims)
        } else if trimmed.eq_ignore_ascii_case("apis") {
            Some(Self::Apis)
        } else if trimmed.eq_ignore_ascii_case("egglog") {
            Some(Self::Egglog)
        } else {
            None
        }
    }
}

/// Panel selection for modular `/cockpit` rendering.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CockpitModules {
    machines: bool,
    slurm: bool,
    cairn: bool,
    work: bool,
    merge_queue: bool,
    finalizers: bool,
    claims: bool,
    apis: bool,
    egglog: bool,
}

impl Default for CockpitModules {
    fn default() -> Self {
        Self::default_enabled()
    }
}

impl CockpitModules {
    /// Default cockpit layout: Machines, Slurm, Cairn, Work, Merge Queue,
    /// Finalizers, Claims, and APIs enabled; Egglog Formal Proof Runner
    /// disabled by default.
    #[must_use]
    pub const fn default_enabled() -> Self {
        Self {
            machines: true,
            slurm: true,
            cairn: true,
            work: true,
            merge_queue: true,
            finalizers: true,
            claims: true,
            apis: true,
            egglog: false,
        }
    }

    const fn none() -> Self {
        Self {
            machines: false,
            slurm: false,
            cairn: false,
            work: false,
            merge_queue: false,
            finalizers: false,
            claims: false,
            apis: false,
            egglog: false,
        }
    }

    /// Parse optional `?modules=machines,claims,egglog` query parameters.
    ///
    /// Parsing is comma-separated, case-insensitive, and bounded. Unknown
    /// module names are safely ignored; an absent, empty, oversized, or
    /// entirely unrecognized `modules` value falls back to
    /// [`Self::default_enabled`].
    #[must_use]
    pub fn from_query(query: Option<&str>) -> Self {
        let Some(raw) = query else {
            return Self::default_enabled();
        };
        let raw = raw.strip_prefix('?').unwrap_or(raw);
        if raw.is_empty() || raw.len() > MAX_MODULES_QUERY_BYTES {
            return Self::default_enabled();
        }
        let mut modules_value: Option<String> = None;
        for pair in raw.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (raw_key, raw_val) = pair.split_once('=').unwrap_or((pair, ""));
            let key = percent_decode(raw_key);
            if key.eq_ignore_ascii_case("modules") {
                modules_value = Some(percent_decode(raw_val));
            }
        }
        let Some(value) = modules_value else {
            return Self::default_enabled();
        };
        Self::from_csv(&value)
    }

    /// Parse a comma-separated module list (`"slurm,cairn"`), falling back to
    /// [`Self::default_enabled`] when empty, oversized, or unrecognized.
    #[must_use]
    pub fn from_csv(value: &str) -> Self {
        if value.is_empty() || value.len() > MAX_MODULES_QUERY_BYTES {
            return Self::default_enabled();
        }
        let mut parsed = Self::none();
        let mut matched_any = false;
        for token in value.split(',').take(MAX_MODULE_TOKENS) {
            if let Some(module) = CockpitModule::from_name(token) {
                parsed = parsed.with_module(module, true);
                matched_any = true;
            }
        }
        if matched_any {
            parsed
        } else {
            Self::default_enabled()
        }
    }

    /// Return whether `module` is enabled in this layout.
    #[must_use]
    pub const fn is_enabled(&self, module: CockpitModule) -> bool {
        match module {
            CockpitModule::Machines => self.machines,
            CockpitModule::Slurm => self.slurm,
            CockpitModule::Cairn => self.cairn,
            CockpitModule::Work => self.work,
            CockpitModule::MergeQueue => self.merge_queue,
            CockpitModule::Finalizers => self.finalizers,
            CockpitModule::Claims => self.claims,
            CockpitModule::Apis => self.apis,
            CockpitModule::Egglog => self.egglog,
        }
    }

    /// Return a copy of this layout with [`CockpitModule::Egglog`] set to `enabled`.
    #[must_use]
    pub const fn with_egglog(self, enabled: bool) -> Self {
        self.with_module(CockpitModule::Egglog, enabled)
    }

    /// Return a copy of this layout with `module` set to `enabled`.
    #[must_use]
    pub const fn with_module(mut self, module: CockpitModule, enabled: bool) -> Self {
        match module {
            CockpitModule::Machines => self.machines = enabled,
            CockpitModule::Slurm => self.slurm = enabled,
            CockpitModule::Cairn => self.cairn = enabled,
            CockpitModule::Work => self.work = enabled,
            CockpitModule::MergeQueue => self.merge_queue = enabled,
            CockpitModule::Finalizers => self.finalizers = enabled,
            CockpitModule::Claims => self.claims = enabled,
            CockpitModule::Apis => self.apis = enabled,
            CockpitModule::Egglog => self.egglog = enabled,
        }
        self
    }

    const fn is_empty(&self) -> bool {
        !(self.machines
            || self.slurm
            || self.cairn
            || self.work
            || self.merge_queue
            || self.finalizers
            || self.claims
            || self.apis
            || self.egglog)
    }

    /// Return comma-separated enabled module names when non-default, for form preservation.
    #[must_use]
    pub fn to_csv_if_custom(self) -> Option<String> {
        if self == Self::default_enabled() || self.is_empty() {
            return None;
        }
        let mut names = Vec::with_capacity(CockpitModule::ALL.len());
        for module in CockpitModule::ALL {
            if self.is_enabled(module) {
                names.push(module.as_str());
            }
        }
        Some(names.join(","))
    }

    #[must_use]
    pub fn to_href(self) -> String {
        match self.to_csv_if_custom() {
            None => ROUTE.to_owned(),
            Some(csv) => format!("{ROUTE}?modules={csv}"),
        }
    }
}

/// Parsed operator action submitted via `POST /cockpit/action`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CockpitAction {
    DrainMachine {
        machine: String,
        draining: bool,
    },
    PauseMachine {
        machine: String,
        pause: bool,
    },
    FinalizerForceClear {
        attempt: String,
        key: String,
        reason: String,
    },
    ClaimRenew {
        identity: String,
        fence: u64,
    },
    ClaimRelease {
        identity: String,
        fence: u64,
    },
    DispatchPause,
    DispatchResume,
    MergeTrainPause {
        reason: Option<String>,
    },
    MergeTrainResume,
    MergeTrainFlush,
    MergeTrainDequeue {
        pr_number: u64,
        reason: Option<String>,
    },
    MergeTrainMoveTop {
        pr_number: u64,
    },
    CairnSyncAll,
    SlurmLaunchCairnDag {
        repository: String,
        root_change_id: Option<String>,
        agent_kind: String,
        partition: Option<String>,
        dry_run: bool,
    },
    EgglogVerify {
        payload: String,
    },
}

#[derive(Deserialize)]
struct EvaluateRequest {
    verb: Verb,
    #[serde(default = "default_one")]
    selected_count: usize,
    #[serde(default)]
    run_outcome: Option<RunOutcome>,
    #[serde(default)]
    snapshot_age_ms: u64,
}

const fn default_one() -> usize {
    1
}

/// Parse an `application/x-www-form-urlencoded` payload into key/value pairs.
#[must_use]
pub fn parse_form_urlencoded(body: &[u8]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(text) = std::str::from_utf8(body) else {
        return out;
    };
    for pair in text.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (raw_key, raw_val) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode(raw_key);
        let val = percent_decode(raw_val);
        out.insert(key, val);
    }
    out
}

/// Extract the preserved [`CockpitModules`] selection from a `POST /cockpit/action`
/// form body when a hidden `modules` field was submitted.
#[must_use]
pub fn parse_action_modules(body: &[u8]) -> CockpitModules {
    if body.is_empty() || body.len() > MAX_ACTION_BODY_BYTES {
        return CockpitModules::default_enabled();
    }
    let fields = parse_form_urlencoded(body);
    match fields.get("modules") {
        Some(csv) => CockpitModules::from_csv(csv),
        None => CockpitModules::default_enabled(),
    }
}

/// Parse and validate one `POST /cockpit/action` form submission.
///
/// # Errors
/// Returns a machine-readable rejection code when the body is oversized,
/// missing required fields, or carries an invalid machine label.
pub fn parse_action(body: &[u8]) -> Result<CockpitAction, &'static str> {
    if body.is_empty() || body.len() > MAX_ACTION_BODY_BYTES {
        return Err("invalid_action_body");
    }
    let fields = parse_form_urlencoded(body);
    let action = fields.get("action").map(String::as_str).unwrap_or("");
    match action {
        "drain" => {
            let machine = fields.get("machine").map(String::as_str).unwrap_or("");
            if !valid_machine_label(machine) {
                return Err("invalid_machine");
            }
            let draining = match fields.get("draining").map(String::as_str) {
                Some("true") => true,
                Some("false") => false,
                _ => return Err("invalid_draining_flag"),
            };
            Ok(CockpitAction::DrainMachine {
                machine: machine.to_owned(),
                draining,
            })
        }
        "pause" => {
            let machine = fields.get("machine").map(String::as_str).unwrap_or("");
            if !valid_machine_label(machine) {
                return Err("invalid_machine");
            }
            let pause = match fields.get("pause").map(String::as_str) {
                Some("true") => true,
                Some("false") => false,
                _ => return Err("invalid_paused_flag"),
            };
            Ok(CockpitAction::PauseMachine {
                machine: machine.to_owned(),
                pause,
            })
        }
        "finalizer_force_clear" => {
            let attempt = fields.get("attempt").map(String::as_str).unwrap_or("");
            if !valid_attempt_id(attempt) {
                return Err("invalid_attempt");
            }
            let key = fields.get("key").map(String::as_str).unwrap_or("");
            if !is_valid_finalizer_key(key) {
                return Err("invalid_finalizer_key");
            }
            let reason = fields.get("reason").map(|r| r.trim()).unwrap_or("");
            if reason.is_empty() || reason.len() > 256 || reason.chars().any(char::is_control) {
                return Err("invalid_force_clear_reason");
            }
            Ok(CockpitAction::FinalizerForceClear {
                attempt: attempt.to_owned(),
                key: key.to_owned(),
                reason: reason.to_owned(),
            })
        }
        "claim_renew" => {
            let identity = parse_claim_identity(fields.get("identity").map(String::as_str))?;
            let fence = parse_positive_fence(fields.get("fence").map(String::as_str))?;
            Ok(CockpitAction::ClaimRenew { identity, fence })
        }
        "claim_release" => {
            let identity = parse_claim_identity(fields.get("identity").map(String::as_str))?;
            let fence = parse_positive_fence(fields.get("fence").map(String::as_str))?;
            Ok(CockpitAction::ClaimRelease { identity, fence })
        }
        "dispatch_pause" => Ok(CockpitAction::DispatchPause),
        "dispatch_resume" => Ok(CockpitAction::DispatchResume),
        "merge_train_pause" => {
            let reason =
                parse_optional_merge_train_reason(fields.get("reason").map(String::as_str))?;
            Ok(CockpitAction::MergeTrainPause { reason })
        }
        "merge_train_resume" => Ok(CockpitAction::MergeTrainResume),
        "merge_train_flush" => Ok(CockpitAction::MergeTrainFlush),
        "merge_train_dequeue" => {
            let pr_number = parse_positive_pr_number(fields.get("pr_number").map(String::as_str))?;
            let reason =
                parse_optional_merge_train_reason(fields.get("reason").map(String::as_str))?;
            Ok(CockpitAction::MergeTrainDequeue { pr_number, reason })
        }
        "merge_train_move_top" => {
            let pr_number = parse_positive_pr_number(fields.get("pr_number").map(String::as_str))?;
            Ok(CockpitAction::MergeTrainMoveTop { pr_number })
        }
        "cairn_sync_all" => Ok(CockpitAction::CairnSyncAll),
        "slurm_launch_cairn_dag" => {
            let raw_repo = fields.get("repository").map(String::as_str).unwrap_or("");
            let repository = kiln_core::fleet::wire_types::RepoSlug::parse(raw_repo)
                .map(kiln_core::fleet::wire_types::RepoSlug::into_inner)
                .map_err(|_| "invalid_repository")?;
            let root_change_id =
                parse_optional_change_id(fields.get("root_change_id").map(String::as_str))?;
            let agent_kind = match fields.get("agent_kind").map(String::as_str) {
                None => "omp",
                Some(kind @ ("omp" | "claude" | "codex" | "agy")) => kind,
                Some(_) => return Err("invalid_agent_kind"),
            }
            .to_owned();
            let partition =
                parse_optional_slurm_partition(fields.get("partition").map(String::as_str))?;
            let dry_run = match fields.get("dry_run").map(String::as_str) {
                None | Some("" | "false" | "0") => false,
                Some("true" | "1" | "on") => true,
                Some(_) => return Err("invalid_dry_run_flag"),
            };
            Ok(CockpitAction::SlurmLaunchCairnDag {
                repository,
                root_change_id,
                agent_kind,
                partition,
                dry_run,
            })
        }
        "egglog_verify" => {
            let payload = fields.get("payload").cloned().unwrap_or_default();
            if payload.trim().is_empty() {
                return Err("empty_egglog_payload");
            }
            if payload.len() > crate::egglog_verify::MAX_BODY_BYTES {
                return Err("egglog_payload_too_large");
            }
            Ok(CockpitAction::EgglogVerify { payload })
        }
        _ => Err("unknown_action"),
    }
}

fn valid_claim_identity(value: &str) -> bool {
    HexIdentity::parse(value).is_ok()
}

fn parse_claim_identity(raw: Option<&str>) -> Result<String, &'static str> {
    let value = raw.map(str::trim).unwrap_or("");
    if !valid_claim_identity(value) {
        return Err("invalid_claim_identity");
    }
    Ok(value.to_owned())
}

fn parse_positive_fence(raw: Option<&str>) -> Result<u64, &'static str> {
    let value = raw.map(str::trim).unwrap_or("");
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("invalid_fence");
    }
    match value.parse::<u64>() {
        Ok(fence) if fence > 0 => Ok(fence),
        _ => Err("invalid_fence"),
    }
}

fn parse_optional_change_id(raw: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    CairnChangeId::parse(trimmed)
        .map(|cid| Some(cid.into_inner()))
        .map_err(|_| "invalid_root_change_id")
}

fn parse_positive_pr_number(raw: Option<&str>) -> Result<u64, &'static str> {
    let value = raw.map(str::trim).unwrap_or("");
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("invalid_pr_number");
    }
    match value.parse::<u64>() {
        Ok(pr) if pr > 0 => Ok(pr),
        _ => Err("invalid_pr_number"),
    }
}

fn parse_optional_merge_train_reason(raw: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_MERGE_TRAIN_REASON_BYTES || trimmed.chars().any(char::is_control) {
        return Err("invalid_merge_train_reason");
    }
    Ok(Some(trimmed.to_owned()))
}

fn parse_optional_slurm_partition(raw: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_SLURM_PARTITION_BYTES
        || trimmed.contains("..")
        || !trimmed
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        || !trimmed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err("invalid_partition");
    }
    Ok(Some(trimmed.to_owned()))
}

/// Build a `303 See Other` redirect back to `/cockpit`.
#[must_use]
pub fn redirect_to_cockpit() -> ApiResponse {
    redirect_to_cockpit_with_modules(&CockpitModules::default_enabled())
}

/// Build a `303 See Other` redirect back to `/cockpit` preserving custom `?modules=...`.
#[must_use]
pub fn redirect_to_cockpit_with_modules(modules: &CockpitModules) -> ApiResponse {
    redirect_to_cockpit_with_modules_and_notice(modules, None)
}

/// Build a `303 See Other` redirect back to `/cockpit` preserving custom
/// `?modules=...` and an optional server-generated 16-hex notice token.
#[must_use]
pub fn redirect_to_cockpit_with_modules_and_notice(
    modules: &CockpitModules,
    notice_token: Option<&str>,
) -> ApiResponse {
    let mut location = modules.to_href();
    if let Some(tok) = notice_token.filter(|t| is_valid_notice_token(t)) {
        let sep = if location.contains('?') { '&' } else { '?' };
        location.push(sep);
        location.push_str("notice=");
        location.push_str(tok);
    }
    ApiResponse {
        status: 303,
        content_type: "text/plain; charset=utf-8",
        body: b"redirecting to /cockpit\n".to_vec(),
        download_name: None,
        headers: vec![("Location", location)],
    }
}

/// Extract a validated 16-hex-character `notice` token from a `/cockpit` query string.
#[must_use]
pub fn extract_notice_token(query: Option<&str>) -> Option<&str> {
    let raw = query?;
    if raw.len() > MAX_MODULES_QUERY_BYTES {
        return None;
    }
    for pair in raw.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "notice"
            && is_valid_notice_token(v)
        {
            return Some(v);
        }
    }
    None
}

fn is_valid_notice_token(token: &str) -> bool {
    token.len() == 16
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn notice_pill_class(msg: &str) -> &'static str {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("rejected")
        || lower.contains("unavailable")
        || lower.contains("failed")
        || lower.contains("refused")
        || lower.starts_with("invalid_")
        || lower.starts_with("unknown_")
        || lower.starts_with("missing_")
        || lower.starts_with("empty_")
    {
        "pill danger pill-banner"
    } else if lower.contains("dry_run") || lower.contains("409") {
        "pill warn pill-banner"
    } else if lower.contains("complete")
        || lower.contains("submitted")
        || lower.contains("accepted")
    {
        "pill ok pill-banner"
    } else {
        "pill warn pill-banner"
    }
}

/// Evaluate an operator verb against `kiln-ui-core`'s 4-tier safety ladder,
/// multi-select batch whitelist, `Unknown` run fail-closed guard, and 30s
/// freshness window.
#[must_use]
pub fn evaluate_response(method: &str, body: &[u8]) -> ApiResponse {
    if method != "POST" {
        return json_response(405, serde_json::json!({ "error": "method_not_allowed" }));
    }
    if body.is_empty() || body.len() > MAX_BODY_BYTES {
        return json_response(
            400,
            serde_json::json!({ "error": "invalid_body_size", "max_bytes": MAX_BODY_BYTES }),
        );
    }
    let req: EvaluateRequest = match serde_json::from_slice(body) {
        Ok(parsed) => parsed,
        Err(error) => {
            return json_response(
                400,
                serde_json::json!({ "error": "invalid_request", "detail": error.to_string() }),
            );
        }
    };

    if !req.verb.is_read_only() && req.snapshot_age_ms > CONTROL_FRESHNESS_MS {
        return json_response(
            200,
            serde_json::json!({
                "allowed": false,
                "safety_tier": req.verb.effective_tier(req.selected_count),
                "block_reason": "stale_snapshot",
                "freshness_limit_ms": CONTROL_FRESHNESS_MS,
            }),
        );
    }

    let Some(tier) = req.verb.effective_tier(req.selected_count) else {
        return json_response(
            200,
            serde_json::json!({
                "allowed": false,
                "safety_tier": null,
                "block_reason": "forbidden_on_multi_select",
                "freshness_limit_ms": CONTROL_FRESHNESS_MS,
            }),
        );
    };

    if let Some(outcome) = req.run_outcome
        && let Err(reason) = check_run_verb(outcome, req.verb)
    {
        return json_response(
            200,
            serde_json::json!({
                "allowed": false,
                "safety_tier": tier,
                "block_reason": reason,
                "freshness_limit_ms": CONTROL_FRESHNESS_MS,
            }),
        );
    }

    json_response(
        200,
        serde_json::json!({
            "allowed": true,
            "safety_tier": tier,
            "block_reason": null,
            "freshness_limit_ms": CONTROL_FRESHNESS_MS,
        }),
    )
}

/// Render the live NASA-1975 `identity.css` Kiln Factory Steering Cockpit page
/// (pure Rust SSR, zero inline scripts, strict CSP compliant, interactive
/// HTML5 `<form>` operator controls).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn render_html(
    service_label: &str,
    machines_json: Option<&Value>,
    claims_json: Option<&Value>,
    dispatch_json: Option<&Value>,
    run_count: usize,
    notice: Option<&str>,
    egglog_result: Option<&str>,
) -> ApiResponse {
    render_html_with_control_plane(
        service_label,
        machines_json,
        claims_json,
        dispatch_json,
        None,
        None,
        0,
        run_count,
        notice,
        egglog_result,
    )
}

/// Full Steering Cockpit SSR including live machine drift, pauses/taints,
/// watch `head_rv`, and lifecycle finalizers with operator force-clear forms.
///
/// Uses [`CockpitModules::default_enabled`] (Egglog disabled unless
/// `egglog_result` is `Some(_)`).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn render_html_with_control_plane(
    service_label: &str,
    machines_json: Option<&Value>,
    claims_json: Option<&Value>,
    dispatch_json: Option<&Value>,
    drift_json: Option<&Value>,
    finalizers_json: Option<&Value>,
    head_rv: u64,
    run_count: usize,
    notice: Option<&str>,
    egglog_result: Option<&str>,
) -> ApiResponse {
    render_html_with_modules(
        service_label,
        machines_json,
        claims_json,
        dispatch_json,
        drift_json,
        finalizers_json,
        None,
        None,
        None,
        head_rv,
        run_count,
        notice,
        egglog_result,
        &CockpitModules::default_enabled(),
    )
}

/// Live fleet & cockpit telemetry bundle passed into [`render_html_full`].
#[derive(Debug, Default)]
pub struct CockpitRenderData<'a> {
    pub service_label: &'a str,
    pub can_mutate: bool,
    pub observed_ms: u64,
    pub machines_json: Option<&'a Value>,
    pub claims_json: Option<&'a Value>,
    pub dispatch_json: Option<&'a Value>,
    pub drift_json: Option<&'a Value>,
    pub scheduling_json: Option<&'a Value>,
    pub finalizers_json: Option<&'a Value>,
    pub slurm_json: Option<&'a Value>,
    pub cairn_json: Option<&'a Value>,
    pub work_json: Option<&'a Value>,
    pub fairness_json: Option<&'a Value>,
    pub merge_train_json: Option<&'a Value>,
    pub head_rv: u64,
    pub run_count: usize,
    pub notice: Option<&'a str>,
    pub egglog_payload: Option<&'a str>,
    pub egglog_result: Option<&'a str>,
}

/// Modular Steering Cockpit SSR rendering only the selected [`CockpitModules`]
/// panels. When `egglog_result` is `Some(_)`, [`CockpitModule::Egglog`] is
/// enabled automatically so proof output renders cleanly.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn render_html_with_modules(
    service_label: &str,
    machines_json: Option<&Value>,
    claims_json: Option<&Value>,
    dispatch_json: Option<&Value>,
    drift_json: Option<&Value>,
    finalizers_json: Option<&Value>,
    slurm_json: Option<&Value>,
    cairn_json: Option<&Value>,
    merge_train_json: Option<&Value>,
    head_rv: u64,
    run_count: usize,
    notice: Option<&str>,
    egglog_result: Option<&str>,
    modules: &CockpitModules,
) -> ApiResponse {
    let data = CockpitRenderData {
        service_label,
        can_mutate: true,
        observed_ms: 0,
        machines_json,
        claims_json,
        dispatch_json,
        drift_json,
        scheduling_json: None,
        finalizers_json,
        slurm_json,
        cairn_json,
        work_json: None,
        fairness_json: None,
        merge_train_json,
        head_rv,
        run_count,
        notice,
        egglog_payload: None,
        egglog_result,
    };
    render_html_full(&data, modules)
}

/// Full Steering Cockpit SSR rendering all live fleet telemetry panels
/// (machines + scheduling pauses/taints + slots, Slurm partitions/jobs, Cairn
/// projects + collapsible per-change launch tables, Work Queue + Fair-Share,
/// Merge Queue, Finalizers, Claims with path + renew/release, Egglog, and APIs).
#[must_use]
pub fn render_html_full(data: &CockpitRenderData<'_>, modules: &CockpitModules) -> ApiResponse {
    let effective_modules = if data.egglog_result.is_some() {
        modules.with_egglog(true)
    } else {
        *modules
    };
    let hidden_modules_input = effective_modules
        .to_csv_if_custom()
        .map(|csv| {
            format!(
                "<input type=\"hidden\" name=\"modules\" value=\"{}\">",
                escape_html(&csv)
            )
        })
        .unwrap_or_default();
    let machines = data
        .machines_json
        .and_then(|v| v.get("machines"))
        .and_then(Value::as_array)
        .map(Vec::as_slice);
    let claims = data
        .claims_json
        .and_then(|v| v.get("claims"))
        .and_then(Value::as_array)
        .map(Vec::as_slice);
    let claim_count = claims.map_or(0, <[Value]>::len);
    let work_count = data
        .work_json
        .and_then(|v| {
            v.get("total_ranked")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .or_else(|| v.get("ranked").and_then(Value::as_array).map(Vec::len))
        })
        .unwrap_or(0);
    let open_cairn_changes = data
        .cairn_json
        .and_then(|v| v.get("changes"))
        .and_then(Value::as_array)
        .map_or(0, |arr| {
            arr.iter()
                .filter(|c| !c.get("archived").and_then(Value::as_bool).unwrap_or(false))
                .count()
        });
    let op_cap = prove_operator_capability(data.can_mutate, true).ok();
    let web_auth = CallerAuthContext::peer_operator("web-operator", "web-service");

    let dispatch_state = data
        .dispatch_json
        .and_then(|v| v.get("state"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let dispatch_paused = dispatch_state == "paused";

    let dispatch_pill_cls = if dispatch_paused {
        "pill warn"
    } else if dispatch_state == "running" {
        "pill ok"
    } else {
        "pill"
    };
    let dispatch_form = match op_cap.as_ref() {
        Some(cap) => match prove_dispatch_toggle(&web_auth, dispatch_state, !dispatch_paused) {
            Ok(witness) => render_dispatch_toggle_form(cap, &witness, &hidden_modules_input),
            Err(block) => render_action_block_badge(&block),
        },
        None => String::new(),
    };

    let module_bar_html = render_module_bar(&effective_modules);

    let notice_html = data
        .notice
        .map(|msg| {
            let cls = notice_pill_class(msg);
            format!(
                "<section class=\"card\"><div class=\"{cls}\">{}</div></section>\n",
                escape_html(msg)
            )
        })
        .unwrap_or_default();

    let slurm_readiness = extract_slurm_readiness(data.slurm_json);
    let slurm_partitions = extract_slurm_partition_names(data.slurm_json);

    let mut sections_html = String::new();
    if effective_modules.is_enabled(CockpitModule::Machines) {
        sections_html.push_str(&render_machines_section(
            op_cap.as_ref(),
            machines,
            data.drift_json,
            data.scheduling_json,
            &hidden_modules_input,
        ));
        sections_html.push('\n');
    }
    if effective_modules.is_enabled(CockpitModule::Slurm) {
        sections_html.push_str(&render_slurm_section(data.slurm_json));
        sections_html.push('\n');
    }
    if effective_modules.is_enabled(CockpitModule::Cairn) {
        sections_html.push_str(&render_cairn_section_with_options(
            op_cap.as_ref(),
            data.cairn_json,
            slurm_readiness.as_ref(),
            &slurm_partitions,
            &hidden_modules_input,
        ));
        sections_html.push('\n');
    }
    if effective_modules.is_enabled(CockpitModule::Work) {
        sections_html.push_str(&render_work_section(data.work_json, data.fairness_json));
        sections_html.push('\n');
    }
    if effective_modules.is_enabled(CockpitModule::MergeQueue) {
        sections_html.push_str(&render_merge_queue_section_with_hidden(
            op_cap.as_ref(),
            data.merge_train_json,
            &hidden_modules_input,
        ));
        sections_html.push('\n');
    }
    if effective_modules.is_enabled(CockpitModule::Finalizers) {
        sections_html.push_str(&render_finalizers_section(
            op_cap.as_ref(),
            data.finalizers_json,
            &hidden_modules_input,
        ));
        sections_html.push('\n');
    }
    if effective_modules.is_enabled(CockpitModule::Claims) {
        sections_html.push_str(&render_claims_section(
            op_cap.as_ref(),
            claims,
            data.observed_ms,
            &hidden_modules_input,
        ));
        sections_html.push('\n');
    }
    if effective_modules.is_enabled(CockpitModule::Egglog) {
        sections_html.push_str(&render_egglog_section(
            op_cap.as_ref(),
            data.egglog_payload,
            data.egglog_result,
            &hidden_modules_input,
        ));
        sections_html.push('\n');
    }
    if effective_modules.is_enabled(CockpitModule::Apis) {
        sections_html.push_str(&render_apis_section(
            effective_modules.is_enabled(CockpitModule::Egglog),
        ));
        sections_html.push('\n');
    }

    let extra_counts = match (work_count > 0, open_cairn_changes > 0) {
        (true, true) => format!(" · {work_count} work · {open_cairn_changes} cairns"),
        (true, false) => format!(" · {work_count} work"),
        (false, true) => format!(" · {open_cairn_changes} cairns"),
        (false, false) => String::new(),
    };

    let html = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n<meta name=\"color-scheme\" content=\"light dark\">\n<title>Kiln Factory Steering Cockpit</title>\n<link rel=\"icon\" type=\"image/svg+xml\" href=\"/favicon.svg\">\n<link rel=\"stylesheet\" href=\"/identity.css\">\n<link rel=\"stylesheet\" href=\"{CSS_ROUTE}\">\n</head>\n<body>\n<main class=\"shell\">\n<header class=\"bar\">\n<div class=\"bar-title\"><h1 class=\"title\">Kiln Factory Steering Cockpit</h1><div class=\"muted mono\">{} · RV:{} · kiln-ui-core 4-tier safety · freshness &le; {}ms · {} runs · {} claims{extra_counts}</div></div>\n<div class=\"actions\"><span class=\"{dispatch_pill_cls}\">DISPATCH: {}</span>{dispatch_form}<a class=\"btn\" href=\"/\">Legacy Console</a><a class=\"btn\" href=\"/api/fleet/snapshot\">Snapshot JSON</a></div>\n</header>\n{module_bar_html}\n{notice_html}{sections_html}</main>\n</body>\n</html>\n",
        escape_html(data.service_label),
        data.head_rv,
        CONTROL_FRESHNESS_MS,
        data.run_count,
        claim_count,
        escape_html(dispatch_state),
    );

    ApiResponse {
        status: 200,
        content_type: "text/html; charset=utf-8",
        body: html.into_bytes(),
        download_name: None,
        headers: vec![(
            "Content-Security-Policy",
            CONTENT_SECURITY_POLICY.to_owned(),
        )],
    }
}

fn render_action_block_badge(block: &ActionBlock) -> String {
    let cls = match block {
        ActionBlock::CairnDag(
            kiln_core::fleet::cairn_dag::CairnDagLaunchability::AllTasksCompleted { .. },
        )
        | ActionBlock::CairnTasksAlreadyCompleted => "pill ok",
        ActionBlock::MachineDegradedCannotResume
        | ActionBlock::CairnDag(
            kiln_core::fleet::cairn_dag::CairnDagLaunchability::DependencyCycle,
        )
        | ActionBlock::CairnDependencyCycle => "pill danger",
        _ => "pill warn",
    };
    format!(
        "<span class=\"{cls}\" title=\"{}\">{}</span>",
        escape_html(&block.reason()),
        escape_html(block.badge_label()),
    )
}

fn render_dispatch_toggle_form(
    _cap: &VerifiedOperatorCapability,
    witness: &VerifiedDispatchToggle,
    hidden_modules_input: &str,
) -> String {
    let (action, label) = if witness.as_inner().pause {
        ("dispatch_pause", "Pause Dispatch")
    } else {
        ("dispatch_resume", "Resume Dispatch")
    };
    format!(
        "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"{action}\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">{label}</button></form>"
    )
}

fn render_machine_pause_form(
    _cap: &VerifiedOperatorCapability,
    witness: &VerifiedMachinePause,
    hidden_modules_input: &str,
) -> String {
    let escaped_name = escape_html(witness.as_inner().machine.as_str());
    format!(
        "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"pause\"><input type=\"hidden\" name=\"machine\" value=\"{escaped_name}\"><input type=\"hidden\" name=\"pause\" value=\"true\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">Pause</button></form>"
    )
}

fn render_machine_resume_form(
    _cap: &VerifiedOperatorCapability,
    witness: &VerifiedMachineResume,
    hidden_modules_input: &str,
) -> String {
    let escaped_name = escape_html(witness.as_inner().machine.as_str());
    format!(
        "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"pause\"><input type=\"hidden\" name=\"machine\" value=\"{escaped_name}\"><input type=\"hidden\" name=\"pause\" value=\"false\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">Resume</button></form>"
    )
}

fn render_machine_drain_form(
    _cap: &VerifiedOperatorCapability,
    witness: &VerifiedMachineDrain,
    hidden_modules_input: &str,
) -> String {
    let inner = witness.as_inner();
    let escaped_name = escape_html(inner.machine.as_str());
    let next_drain = if inner.draining { "true" } else { "false" };
    let drain_label = if inner.draining { "Drain" } else { "Undrain" };
    format!(
        "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"drain\"><input type=\"hidden\" name=\"machine\" value=\"{escaped_name}\"><input type=\"hidden\" name=\"draining\" value=\"{next_drain}\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">{drain_label}</button></form>"
    )
}

fn render_cairn_sync_all_form(
    _cap: &VerifiedOperatorCapability,
    _witness: &VerifiedProjectsSyncCairns,
    hidden_modules_input: &str,
) -> String {
    format!(
        "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"cairn_sync_all\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">Sync All Enrolled Cairns</button></form>"
    )
}

fn render_slurm_cairn_dag_form(
    _cap: &VerifiedOperatorCapability,
    witness: &VerifiedSlurmCairnDagLaunch,
    partition_select: &str,
    hidden_modules_input: &str,
    compact: bool,
) -> String {
    let inner = witness.as_inner();
    let escaped_repo = escape_html(inner.repository.as_str());
    if let Some(root) = &inner.root_change_id {
        let escaped_cid = escape_html(root.as_str());
        let (btn_cls, dry_label, btn_label) = if compact {
            ("btn btn-sm", "dry", "Launch")
        } else {
            ("btn", "dry_run", "Launch Slurm DAG")
        };
        format!(
            "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"slurm_launch_cairn_dag\"><input type=\"hidden\" name=\"repository\" value=\"{escaped_repo}\"><input type=\"hidden\" name=\"root_change_id\" value=\"{escaped_cid}\">{hidden_modules_input}<select name=\"agent_kind\" aria-label=\"Agent kind for {escaped_cid}\" class=\"field\"><option value=\"omp\" selected>omp</option><option value=\"claude\">claude</option><option value=\"codex\">codex</option><option value=\"agy\">agy</option></select>{partition_select}<label class=\"check-label\"><input type=\"checkbox\" name=\"dry_run\" value=\"true\">{dry_label}</label><button class=\"{btn_cls}\" type=\"submit\">{btn_label}</button></form>"
        )
    } else {
        format!(
            "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"slurm_launch_cairn_dag\"><input type=\"hidden\" name=\"repository\" value=\"{escaped_repo}\">{hidden_modules_input}<select name=\"agent_kind\" aria-label=\"Agent kind\" class=\"field\"><option value=\"omp\" selected>omp</option><option value=\"claude\">claude</option><option value=\"codex\">codex</option><option value=\"agy\">agy</option></select>{partition_select}<label class=\"check-label\"><input type=\"checkbox\" name=\"dry_run\" value=\"true\">dry_run</label><button class=\"btn\" type=\"submit\">Launch Slurm DAG</button></form>"
        )
    }
}

fn render_merge_train_pause_form(
    _cap: &VerifiedOperatorCapability,
    _witness: &VerifiedMergeTrainPause,
    hidden_modules_input: &str,
) -> String {
    format!(
        "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"merge_train_pause\">{hidden_modules_input}<input type=\"text\" name=\"reason\" placeholder=\"pause reason\" class=\"field\"><button class=\"btn\" type=\"submit\">Pause Queue</button></form>"
    )
}

fn render_merge_train_resume_form(
    _cap: &VerifiedOperatorCapability,
    _witness: &VerifiedMergeTrainResume,
    hidden_modules_input: &str,
) -> String {
    format!(
        "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"merge_train_resume\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">Resume Queue</button></form>"
    )
}

fn render_merge_train_flush_form(
    _cap: &VerifiedOperatorCapability,
    _witness: &VerifiedMergeTrainFlush,
    hidden_modules_input: &str,
) -> String {
    format!(
        "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"merge_train_flush\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">Flush Batch</button></form>"
    )
}

fn render_merge_train_move_top_form(
    _cap: &VerifiedOperatorCapability,
    witness: &VerifiedMergeTrainReorder,
    hidden_modules_input: &str,
) -> String {
    let pr = witness.as_inner().pr_number;
    format!(
        "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"merge_train_move_top\"><input type=\"hidden\" name=\"pr_number\" value=\"{pr}\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">Move Top</button></form>"
    )
}

fn render_merge_train_dequeue_form(
    _cap: &VerifiedOperatorCapability,
    witness: &VerifiedMergeTrainDequeue,
    hidden_modules_input: &str,
) -> String {
    let pr = witness.as_inner().pr_number;
    format!(
        "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"merge_train_dequeue\"><input type=\"hidden\" name=\"pr_number\" value=\"{pr}\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">Dequeue</button></form>"
    )
}

fn render_finalizer_force_clear_form(
    _cap: &VerifiedOperatorCapability,
    witness: &VerifiedFinalizerForceClear,
    raw_key: &str,
    hidden_modules_input: &str,
) -> String {
    let escaped_attempt = escape_html(&witness.as_inner().attempt_id);
    let ek = escape_html(raw_key);
    format!(
        "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"finalizer_force_clear\"><input type=\"hidden\" name=\"attempt\" value=\"{escaped_attempt}\"><input type=\"hidden\" name=\"key\" value=\"{ek}\">{hidden_modules_input}<input type=\"text\" name=\"reason\" placeholder=\"operator reason\" class=\"field\" required><button class=\"btn\" type=\"submit\">Force Clear {ek}</button></form>"
    )
}

fn render_claim_renew_form(
    _cap: &VerifiedOperatorCapability,
    witness: &VerifiedClaimRenew,
    hidden_modules_input: &str,
) -> String {
    let inner = witness.as_inner();
    let eid = escape_html(inner.identity.as_str());
    let fence = inner.fence;
    format!(
        "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"claim_renew\"><input type=\"hidden\" name=\"identity\" value=\"{eid}\"><input type=\"hidden\" name=\"fence\" value=\"{fence}\">{hidden_modules_input}<button class=\"btn btn-sm\" type=\"submit\">Renew +30m</button></form>"
    )
}

fn render_claim_release_form(
    _cap: &VerifiedOperatorCapability,
    witness: &VerifiedClaimRelease,
    hidden_modules_input: &str,
) -> String {
    let inner = witness.as_inner();
    let eid = escape_html(inner.identity.as_str());
    let fence = inner.fence;
    format!(
        "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"claim_release\"><input type=\"hidden\" name=\"identity\" value=\"{eid}\"><input type=\"hidden\" name=\"fence\" value=\"{fence}\">{hidden_modules_input}<button class=\"btn btn-sm\" type=\"submit\">Release</button></form>"
    )
}

fn render_egglog_verify_form(
    _cap: &VerifiedOperatorCapability,
    payload_value: &str,
    hidden_modules_input: &str,
) -> String {
    let max_bytes = crate::egglog_verify::MAX_BODY_BYTES;
    format!(
        "<form method=\"post\" action=\"{ACTION_ROUTE}\" class=\"proof-form\"><input type=\"hidden\" name=\"action\" value=\"egglog_verify\">{hidden_modules_input}<textarea class=\"proof-in\" name=\"payload\" maxlength=\"{max_bytes}\">{}</textarea><div><button class=\"btn\" type=\"submit\">Run Formal Proof</button></div></form>",
        escape_html(payload_value),
    )
}

fn extract_slurm_partition_names(slurm_json: Option<&Value>) -> Vec<String> {
    let Some(slurm) = slurm_json.and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(allowed) = slurm.get("allowed_partitions").and_then(Value::as_array) {
        for item in allowed.iter().take(MAX_DISPLAYED_SLURM_PARTITIONS) {
            if let Some(name) = item.as_str()
                && parse_optional_slurm_partition(Some(name))
                    .ok()
                    .flatten()
                    .is_some()
                && !out.iter().any(|existing: &String| existing == name)
            {
                out.push(name.to_owned());
            }
        }
    }
    out
}

fn extract_slurm_readiness(slurm_json: Option<&Value>) -> Option<SlurmReadiness> {
    let slurm = slurm_json?.as_object()?;
    let configured = slurm
        .get("configured")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let enabled = slurm
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let active_jobs = slurm
        .get("active_jobs")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or_else(|| {
            slurm
                .get("jobs")
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        });
    let max_in_flight = slurm
        .get("max_in_flight")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(0);
    let allowed_partitions = extract_slurm_partition_names(slurm_json);
    let default_partition = slurm
        .get("default_partition")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| allowed_partitions.first().cloned())
        .unwrap_or_default();
    let max_cpus = slurm
        .get("max_cpus")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0);
    let max_gpus = slurm
        .get("max_gpus")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0);
    let max_memory_mb = slurm
        .get("max_memory_mb")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let max_time_limit_minutes = slurm
        .get("max_time_limit_minutes")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0);
    Some(SlurmReadiness {
        configured,
        enabled,
        active_jobs,
        max_in_flight,
        default_partition,
        allowed_partitions,
        max_cpus,
        max_gpus,
        max_memory_mb,
        max_time_limit_minutes,
    })
}

fn extract_disruption_context(
    machines: Option<&[Value]>,
    scheduling_json: Option<&Value>,
) -> (Vec<FleetDisruptionBudget>, BTreeSet<String>) {
    let budgets: Vec<FleetDisruptionBudget> = scheduling_json
        .and_then(|s| s.get("disruption_budgets"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    serde_json::from_value::<FleetDisruptionBudget>(item.clone()).ok()
                })
                .collect()
        })
        .unwrap_or_default();
    let mut unavailable = BTreeSet::new();
    if let Some(pauses) = scheduling_json
        .and_then(|s| s.get("pauses"))
        .and_then(Value::as_object)
    {
        for (host, val) in pauses {
            if val.get("Paused").is_some() {
                unavailable.insert(host.clone());
            }
        }
    }
    if let Some(rows) = machines {
        for m in rows {
            let Some(name) = m.get("machine").and_then(Value::as_str) else {
                continue;
            };
            let draining = m.get("draining").and_then(Value::as_bool).unwrap_or(false);
            let health = m.get("health").and_then(Value::as_str).unwrap_or("unknown");
            let paused = m.pointer("/pause/Paused").is_some();
            if paused || draining || health != "available" {
                unavailable.insert(name.to_owned());
            }
        }
    }
    (budgets, unavailable)
}

fn render_module_bar(modules: &CockpitModules) -> String {
    let mut links = String::new();
    for module in CockpitModule::ALL {
        let enabled = modules.is_enabled(module);
        let href = modules.with_module(module, !enabled).to_href();
        let (cls, prefix) = if enabled {
            ("btn mod-on", "")
        } else {
            ("btn mod-off", "+ ")
        };
        links.push_str(&format!(
            "<a class=\"{cls}\" href=\"{href}\">{prefix}{}</a>",
            module.label(),
        ));
    }
    if *modules != CockpitModules::default_enabled() {
        links.push_str(&format!("<a class=\"btn\" href=\"{ROUTE}\">Default</a>"));
    }
    format!(
        "<nav class=\"modbar\" aria-label=\"Cockpit modules\"><span class=\"muted mono\">MODULES:</span>{links}</nav>"
    )
}

fn render_machines_section(
    op_cap: Option<&VerifiedOperatorCapability>,
    machines: Option<&[Value]>,
    drift_json: Option<&Value>,
    scheduling_json: Option<&Value>,
    hidden_modules_input: &str,
) -> String {
    let web_auth = CallerAuthContext::peer_operator("web-operator", "web-service");
    let (budgets, unavailable_hosts) = extract_disruption_context(machines, scheduling_json);
    let mut machines_html = String::new();
    if let Some(rows) = machines {
        for m in rows {
            let name = m
                .get("machine")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let health = m.get("health").and_then(Value::as_str).unwrap_or("unknown");
            let draining = m.get("draining").and_then(Value::as_bool).unwrap_or(false);
            let pressure_badge = match m.get("pressure").and_then(Value::as_object) {
                Some(p) => {
                    let cpu = p.get("cpu_permille").and_then(Value::as_u64).unwrap_or(0) / 10;
                    let mem = p
                        .get("memory_permille")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                        / 10;
                    let gpu = p
                        .get("gpu_permille")
                        .and_then(Value::as_u64)
                        .map(|g| format!(" · GPU {}%", g / 10))
                        .unwrap_or_default();
                    let overloaded = p
                        .get("overloaded")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let cls = if overloaded || cpu >= 95 || mem >= 95 {
                        "pill danger"
                    } else if cpu >= 85 || mem >= 85 {
                        "pill warn"
                    } else {
                        "pill ok"
                    };
                    format!("<span class=\"{cls}\">CPU {cpu}% · RAM {mem}%{gpu}</span>")
                }
                None => "<span class=\"pill\">no pressure sample</span>".to_owned(),
            };
            let slots_badges = m
                .get("slots")
                .and_then(Value::as_object)
                .map(|slots_map| {
                    let mut out = String::new();
                    for (agent, info) in slots_map {
                        let free = info.get("free").and_then(Value::as_u64).unwrap_or(0);
                        let cap = info.get("capacity").and_then(Value::as_u64).unwrap_or(0);
                        let cls = if free > 0 { "pill ok" } else { "pill warn" };
                        out.push_str(&format!(
                            " <span class=\"{cls}\">{}: {free}/{cap} FREE</span>",
                            escape_html(agent),
                        ));
                    }
                    out
                })
                .unwrap_or_default();
            let state_cls = if draining || health != "available" {
                "pill warn"
            } else {
                "pill ok"
            };
            let state_txt = if draining { "draining" } else { health };
            let drift_state = m
                .pointer("/drift/state")
                .or_else(|| {
                    drift_json
                        .and_then(|d| d.get(name))
                        .and_then(|entry| entry.pointer("/drift/state"))
                })
                .and_then(Value::as_str);
            let drift_badge = match drift_state {
                Some("in_sync") => " <span class=\"pill ok\">IN_SYNC</span>".to_owned(),
                Some("drifted") => " <span class=\"pill warn\">DRIFTED</span>".to_owned(),
                Some("degraded") => " <span class=\"pill danger\">DEGRADED</span>".to_owned(),
                Some(other) => format!(" <span class=\"pill\">DRIFT:{}</span>", escape_html(other)),
                None => String::new(),
            };
            let sched_pause = scheduling_json
                .and_then(|s| s.get("pauses"))
                .and_then(|p| p.get(name));
            let paused = m.pointer("/pause/Paused").is_some()
                || sched_pause.and_then(|v| v.get("Paused")).is_some();
            let pause_badge = if paused {
                " <span class=\"pill warn\">PAUSED</span>"
            } else {
                ""
            };
            let taint_count = m
                .get("taints")
                .and_then(Value::as_array)
                .map(Vec::len)
                .filter(|&n| n > 0)
                .or_else(|| {
                    scheduling_json
                        .and_then(|s| s.get("taints"))
                        .and_then(|t| t.get(name))
                        .and_then(Value::as_array)
                        .map(Vec::len)
                })
                .unwrap_or(0);
            let taint_badge = if taint_count > 0 {
                format!(" <span class=\"pill\">TAINTS:{taint_count}</span>")
            } else {
                String::new()
            };
            let conditions_badges = m
                .pointer("/status/conditions")
                .or_else(|| m.get("conditions"))
                .or_else(|| {
                    drift_json
                        .and_then(|d| d.get(name))
                        .and_then(|entry| entry.pointer("/status/conditions"))
                })
                .and_then(Value::as_array)
                .map(|conds| {
                    let mut out = String::new();
                    for cond in conds.iter().take(MAX_DISPLAYED_CONDITIONS) {
                        let kind = cond
                            .get("kind")
                            .or_else(|| cond.get("type"))
                            .and_then(Value::as_str)
                            .unwrap_or("condition");
                        let status = cond
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown");
                        let cls = match status.to_ascii_lowercase().as_str() {
                            "true" | "ok" => "pill ok",
                            "false" | "degraded" | "failed" => "pill danger",
                            _ => "pill warn",
                        };
                        out.push_str(&format!(
                            " <span class=\"{cls}\">{}:{}</span>",
                            escape_html(kind),
                            escape_html(status),
                        ));
                    }
                    out
                })
                .unwrap_or_default();
            let escaped_name = escape_html(name);
            let is_degraded = drift_state == Some("degraded");
            let control_forms = if let Some(cap) = op_cap {
                let pause_or_resume_html = if paused {
                    match prove_machine_resume(&web_auth, name, is_degraded) {
                        Ok(w) => render_machine_resume_form(cap, &w, hidden_modules_input),
                        Err(ActionBlock::InvalidMachineLabel) => String::new(),
                        Err(block) => render_action_block_badge(&block),
                    }
                } else {
                    match prove_machine_pause(&web_auth, name, &budgets, &unavailable_hosts) {
                        Ok(w) => render_machine_pause_form(cap, &w, hidden_modules_input),
                        Err(ActionBlock::InvalidMachineLabel) => String::new(),
                        Err(block) => render_action_block_badge(&block),
                    }
                };
                let drain_html = match prove_machine_drain(&web_auth, name, !draining) {
                    Ok(w) => render_machine_drain_form(cap, &w, hidden_modules_input),
                    Err(_) => String::new(),
                };
                format!("{pause_or_resume_html}{drain_html}")
            } else {
                String::new()
            };
            machines_html.push_str(&format!(
                "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><strong>{escaped_name}</strong><span class=\"{state_cls}\">{}</span>{drift_badge}{pause_badge}{taint_badge}{slots_badges}{conditions_badges}</div></div><div class=\"actions\">{pressure_badge}{control_forms}</div></div>",
                escape_html(state_txt),
            ));
        }
        if rows.is_empty() {
            machines_html.push_str("<div class=\"muted\">No enrolled machines reported.</div>");
        }
    } else {
        machines_html.push_str("<div class=\"muted\">Fleet machine census unavailable.</div>");
    }
    format!(
        "<section class=\"card\"><div class=\"card-title\">ENROLLED MACHINES, DRIFT &amp; LIVE RESOURCE PRESSURE</div>{machines_html}</section>"
    )
}

/// Render the Slurm Cluster & Queue cockpit panel (pure HTML, strict escaping,
/// zero inline JS).
#[must_use]
pub fn render_slurm_section(slurm_json: Option<&Value>) -> String {
    let Some(slurm) = slurm_json.and_then(Value::as_object) else {
        return "<section class=\"card\"><div class=\"card-title\">SLURM CLUSTER &amp; QUEUE</div><div class=\"muted\">Slurm cluster not configured.</div></section>".to_owned();
    };
    let configured = slurm
        .get("configured")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !configured {
        return "<section class=\"card\"><div class=\"card-title\">SLURM CLUSTER &amp; QUEUE</div><div class=\"row\"><div class=\"row-head\"><span class=\"pill\">UNCONFIGURED</span></div></div><div class=\"muted\">Slurm cluster not configured.</div></section>".to_owned();
    }

    let cluster = slurm
        .get("cluster")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("slurm");
    let enabled = slurm
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let enabled_cls = if enabled { "pill ok" } else { "pill warn" };
    let enabled_txt = if enabled { "ENABLED" } else { "DISABLED" };
    let default_partition_badge = slurm
        .get("default_partition")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|p| format!(" <span class=\"pill\">DEFAULT: {}</span>", escape_html(p)))
        .unwrap_or_default();

    let jobs = slurm.get("jobs").and_then(Value::as_array);
    let active_jobs = slurm
        .get("active_jobs")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| jobs.map_or(0, |arr| arr.len() as u64));
    let max_in_flight = slurm
        .get("max_in_flight")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let jobs_cls = if max_in_flight > 0 && active_jobs >= max_in_flight {
        "pill warn"
    } else {
        "pill ok"
    };
    let capacity_badge = if max_in_flight > 0 {
        format!("<span class=\"{jobs_cls}\">ACTIVE JOBS {active_jobs}/{max_in_flight}</span>")
    } else {
        format!("<span class=\"{jobs_cls}\">ACTIVE JOBS {active_jobs}</span>")
    };

    let error_html = slurm
        .get("error")
        .and_then(Value::as_str)
        .filter(|e| !e.trim().is_empty())
        .map(|err| {
            format!(
                "<div class=\"pill danger pill-banner\">{}</div>",
                escape_html(err)
            )
        })
        .unwrap_or_default();

    let mut body = format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><strong>{}</strong><span class=\"pill ok\">CONFIGURED</span><span class=\"{enabled_cls}\">{enabled_txt}</span>{default_partition_badge}</div></div><div class=\"actions\">{capacity_badge}</div></div>{error_html}",
        escape_html(cluster),
    );

    if let Some(partitions) = slurm.get("partitions").and_then(Value::as_array)
        && !partitions.is_empty()
    {
        body.push_str(
            "<div class=\"tbl-wrap\"><table class=\"tbl\"><thead><tr><th>Partition</th><th>State</th><th>Nodes</th><th>CPUs</th><th>GPUs</th></tr></thead><tbody>",
        );
        for part in partitions.iter().take(MAX_DISPLAYED_SLURM_PARTITIONS) {
            let pname = part
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let pstate = part
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let pstate_cls = slurm_partition_state_class(pstate);
            let nodes_txt = format_slurm_nodes(part);
            let cpus_txt = format_slurm_resource_pair(part, "cpus_idle", "cpus_total", "cpus");
            let gpus_txt = format_slurm_resource_pair(part, "gpus_idle", "gpus_total", "gpus");
            body.push_str(&format!(
                "<tr><td><strong>{}</strong></td><td><span class=\"{pstate_cls}\">{}</span></td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape_html(pname),
                escape_html(pstate),
                escape_html(&nodes_txt),
                escape_html(&cpus_txt),
                escape_html(&gpus_txt),
            ));
        }
        body.push_str("</tbody></table></div>");
    } else {
        body.push_str("<div class=\"muted\">No Slurm partitions reported.</div>");
    }

    if let Some(job_rows) = jobs
        && !job_rows.is_empty()
    {
        body.push_str(
            "<div class=\"tbl-wrap\"><table class=\"tbl\"><thead><tr><th>Job ID</th><th>Name</th><th>Partition</th><th>State</th><th>User</th><th>Elapsed / Limit</th></tr></thead><tbody>",
        );
        for job in job_rows.iter().take(MAX_DISPLAYED_SLURM_JOBS) {
            let job_id = json_id_string(
                job.get("external_ref")
                    .or_else(|| job.get("job_id"))
                    .or_else(|| job.get("id")),
            );
            let jname = job.get("name").and_then(Value::as_str).unwrap_or("-");
            let jpart = job.get("partition").and_then(Value::as_str).unwrap_or("-");
            let jstate = job
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let jstate_cls = slurm_job_state_class(jstate);
            let juser = job
                .get("user")
                .or_else(|| job.get("tenant"))
                .and_then(Value::as_str)
                .unwrap_or("-");
            let elapsed = format_slurm_elapsed(job);
            let limit = format_slurm_time_limit(job);
            body.push_str(&format!(
                "<tr><td class=\"col-nowrap\">{}</td><td>{}</td><td>{}</td><td class=\"col-nowrap\"><span class=\"{jstate_cls}\">{}</span></td><td class=\"col-nowrap\">{}</td><td class=\"col-nowrap\">{} / {}</td></tr>",
                escape_html(&job_id),
                escape_html(jname),
                escape_html(jpart),
                escape_html(jstate),
                escape_html(juser),
                escape_html(&elapsed),
                escape_html(&limit),
            ));
        }
        body.push_str("</tbody></table></div>");
    } else {
        body.push_str("<div class=\"muted\">No active or recent Slurm jobs.</div>");
    }

    format!(
        "<section class=\"card\"><div class=\"card-title\">SLURM CLUSTER &amp; QUEUE</div>{body}</section>"
    )
}

/// Render the Cairn Projects cockpit panel (pure HTML, strict escaping, zero
/// inline JS).
#[must_use]
pub fn render_cairn_section(cairn_json: Option<&Value>) -> String {
    let op_cap = prove_operator_capability(true, true).ok();
    render_cairn_section_with_options(op_cap.as_ref(), cairn_json, None, &[], "")
}

fn render_partition_select(slurm_partitions: &[String]) -> String {
    if slurm_partitions.is_empty() {
        return String::new();
    }
    let mut opts = String::from("<option value=\"\" selected>partition: default</option>");
    for part in slurm_partitions {
        let ep = escape_html(part);
        opts.push_str(&format!("<option value=\"{ep}\">{ep}</option>"));
    }
    format!(
        "<select name=\"partition\" aria-label=\"Slurm partition\" class=\"field\">{opts}</select>"
    )
}

fn build_cairn_candidates(
    all_changes: Option<&[Value]>,
) -> Vec<(String, String, bool, u32, u32, Vec<String>)> {
    let Some(changes) = all_changes else {
        return Vec::new();
    };
    changes
        .iter()
        .filter_map(|c| {
            let repo = c.get("repository").and_then(Value::as_str)?;
            let cid = c.get("change_id").and_then(Value::as_str)?;
            let archived = c.get("archived").and_then(Value::as_bool).unwrap_or(false);
            let done = u32::try_from(c.get("task_done").and_then(Value::as_u64).unwrap_or(0))
                .unwrap_or(u32::MAX);
            let total = u32::try_from(c.get("task_total").and_then(Value::as_u64).unwrap_or(0))
                .unwrap_or(u32::MAX);
            let deps: Vec<String> = c
                .get("depends_on")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            Some((repo.to_owned(), cid.to_owned(), archived, done, total, deps))
        })
        .collect()
}

fn render_cairn_section_with_options(
    op_cap: Option<&VerifiedOperatorCapability>,
    cairn_json: Option<&Value>,
    slurm_readiness: Option<&SlurmReadiness>,
    slurm_partitions: &[String],
    hidden_modules_input: &str,
) -> String {
    let web_auth = CallerAuthContext::peer_operator("web-operator", "web-service");
    let projects: Option<&[Value]> = cairn_json.and_then(|v| {
        v.get("projects")
            .and_then(Value::as_array)
            .or_else(|| v.as_array())
            .map(Vec::as_slice)
    });
    let changes: Option<&[Value]> = cairn_json
        .and_then(|v| v.get("changes"))
        .and_then(Value::as_array)
        .map(Vec::as_slice);

    let enrolled_count = projects.map_or(0, <[Value]>::len);
    let sync_all_form = match op_cap {
        Some(cap) => match prove_projects_sync_cairns(&web_auth, enrolled_count, None) {
            Ok(w) => render_cairn_sync_all_form(cap, &w, hidden_modules_input),
            Err(ActionBlock::NoEnrolledProjects) => String::new(),
            Err(block) => render_action_block_badge(&block),
        },
        None => String::new(),
    };

    let Some(rows) = projects.filter(|arr| !arr.is_empty()) else {
        let empty_msg = if cairn_json.is_some() {
            "No Cairn projects reported."
        } else {
            "Cairn projects telemetry unavailable."
        };
        return format!(
            "<section class=\"card\"><div class=\"row\"><div class=\"card-title\">CAIRN PROJECTS (0)</div><div class=\"actions\">{sync_all_form}</div></div><div class=\"muted\">{empty_msg}</div></section>"
        );
    };

    let project_count = rows.len();
    let total_open_changes = changes.map_or(0usize, |arr| {
        arr.iter()
            .filter(|c| !c.get("archived").and_then(Value::as_bool).unwrap_or(false))
            .count()
    });
    let total_changes_badge = if total_open_changes > 0 {
        format!(" <span class=\"pill ok\">{total_open_changes} OPEN CHANGES</span>")
    } else {
        String::new()
    };
    let partition_select = render_partition_select(slurm_partitions);
    let owned_candidates = build_cairn_candidates(changes);
    let candidates: Vec<CairnLaunchCandidate<'_>> = owned_candidates
        .iter()
        .map(
            |(repo, cid, archived, done, total, deps)| CairnLaunchCandidate {
                repository: repo.as_str(),
                change_id: cid.as_str(),
                archived: *archived,
                task_done: *done,
                task_total: *total,
                depends_on: deps.as_slice(),
            },
        )
        .collect();

    let mut projects_html = String::new();
    for proj in rows.iter().take(MAX_DISPLAYED_CAIRN_PROJECTS) {
        let repository = proj
            .get("repository")
            .or_else(|| proj.get("repo"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let project_has_checkout = proj
            .get("checkout")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        let name = proj
            .get("project")
            .or_else(|| proj.get("name"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(if repository.is_empty() {
                "project"
            } else {
                repository
            });
        let mode_badge = proj
            .get("mode")
            .and_then(Value::as_str)
            .map(|mode| {
                let cls = if mode.eq_ignore_ascii_case("dispatchable") {
                    "pill ok"
                } else {
                    "pill"
                };
                format!(" <span class=\"{cls}\">{}</span>", escape_html(mode))
            })
            .unwrap_or_default();

        let (open_changes, spec_count, tasks_done, tasks_total) =
            summarize_cairn_project(proj, repository, changes);
        let open_cls = if open_changes > 0 { "pill ok" } else { "pill" };
        let open_label = if open_changes == 1 {
            "1 OPEN CHANGE".to_owned()
        } else {
            format!("{open_changes} OPEN CHANGES")
        };

        let progress_txt = proj
            .get("progress_summary")
            .or_else(|| proj.get("progress"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format_cairn_progress(spec_count, tasks_done, tasks_total));

        let repo_html = if !repository.is_empty() && repository != name {
            format!(
                " <span class=\"muted mono\">{}</span>",
                escape_html(repository)
            )
        } else {
            String::new()
        };

        let launch_form = if kiln_core::fleet::wire_types::RepoSlug::parse(repository).is_err() {
            String::new()
        } else if open_changes == 0 {
            "<span class=\"muted mono\">No open Cairn changes to launch.</span>".to_owned()
        } else if let Some(cap) = op_cap {
            let dag_input = SlurmCairnDagInput {
                candidates: &candidates,
                repository,
                root_change_id: None,
                project_has_checkout,
                agent_kind: Some("omp"),
                partition: None,
                cpus: None,
                memory_mb: None,
                time_limit_minutes: None,
                slurm: slurm_readiness,
            };
            match prove_slurm_cairn_dag_launch(&web_auth, &dag_input) {
                Ok(witness) => render_slurm_cairn_dag_form(
                    cap,
                    &witness,
                    &partition_select,
                    hidden_modules_input,
                    false,
                ),
                Err(block) => format!(
                    "{} <span class=\"muted mono\">{}</span>",
                    render_action_block_badge(&block),
                    escape_html(&block.reason()),
                ),
            }
        } else {
            String::new()
        };

        let changes_details_html = render_project_cairn_changes_details(
            op_cap,
            repository,
            project_has_checkout,
            changes,
            &candidates,
            slurm_readiness,
            &partition_select,
            hidden_modules_input,
        );

        projects_html.push_str(&format!(
            "<div class=\"row row-cairn\"><div class=\"cairn-top\"><div class=\"row-head\"><strong>{}</strong>{repo_html}{mode_badge}</div><div class=\"actions\"><span class=\"{open_cls}\">{open_label}</span><span class=\"pill\">{}</span></div></div><div class=\"cairn-controls\">{launch_form}</div>{changes_details_html}</div>",
            escape_html(name),
            escape_html(&progress_txt),
        ));
    }

    if project_count > MAX_DISPLAYED_CAIRN_PROJECTS {
        projects_html.push_str(&format!(
            "<div class=\"muted mono\">Showing {MAX_DISPLAYED_CAIRN_PROJECTS} of {project_count} enrolled projects.</div>"
        ));
    }

    format!(
        "<section class=\"card\"><div class=\"row\"><div class=\"row-head\"><div class=\"card-title\">CAIRN PROJECTS ({project_count})</div>{total_changes_badge}</div><div class=\"actions\">{sync_all_form}</div></div>{projects_html}</section>"
    )
}

#[allow(clippy::too_many_arguments)]
fn render_project_cairn_changes_details(
    op_cap: Option<&VerifiedOperatorCapability>,
    repository: &str,
    project_has_checkout: bool,
    all_changes: Option<&[Value]>,
    candidates: &[CairnLaunchCandidate<'_>],
    slurm_readiness: Option<&SlurmReadiness>,
    partition_select: &str,
    hidden_modules_input: &str,
) -> String {
    let web_auth = CallerAuthContext::peer_operator("web-operator", "web-service");
    let Some(changes) = all_changes else {
        return String::new();
    };
    if repository.is_empty() {
        return String::new();
    }
    let matching: Vec<&Value> = changes
        .iter()
        .filter(|c| {
            !c.get("archived").and_then(Value::as_bool).unwrap_or(false)
                && c.get("repository")
                    .and_then(Value::as_str)
                    .is_some_and(|r| r.eq_ignore_ascii_case(repository))
        })
        .collect();
    if matching.is_empty() {
        return String::new();
    }

    let mut rows_html = String::new();
    for ch in matching
        .iter()
        .take(MAX_DISPLAYED_CAIRN_CHANGES_PER_PROJECT)
    {
        let change_id = ch.get("change_id").and_then(Value::as_str).unwrap_or("");
        if change_id.is_empty() {
            continue;
        }
        let stage = ch.get("stage").and_then(Value::as_str).unwrap_or("open");
        let stage_cls = match stage {
            "ready" | "verified" => "pill ok",
            "blocked" | "failed" => "pill danger",
            _ => "pill warn",
        };
        let done = ch.get("task_done").and_then(Value::as_u64).unwrap_or(0);
        let total = ch.get("task_total").and_then(Value::as_u64).unwrap_or(0);
        let deps = ch
            .get("depends_on")
            .and_then(Value::as_array)
            .map(|arr| {
                let items: Vec<String> = arr
                    .iter()
                    .take(2)
                    .filter_map(Value::as_str)
                    .map(escape_html)
                    .collect();
                let extra = arr.len().saturating_sub(items.len());
                if items.is_empty() {
                    "-".to_owned()
                } else if extra > 0 {
                    format!("{}, +{extra}", items.join(", "))
                } else {
                    items.join(", ")
                }
            })
            .unwrap_or_else(|| "-".to_owned());

        let escaped_cid = escape_html(change_id);
        let launch_cell = if let Some(cap) = op_cap {
            let dag_input = SlurmCairnDagInput {
                candidates,
                repository,
                root_change_id: Some(change_id),
                project_has_checkout,
                agent_kind: Some("omp"),
                partition: None,
                cpus: None,
                memory_mb: None,
                time_limit_minutes: None,
                slurm: slurm_readiness,
            };
            match prove_slurm_cairn_dag_launch(&web_auth, &dag_input) {
                Ok(witness) => render_slurm_cairn_dag_form(
                    cap,
                    &witness,
                    partition_select,
                    hidden_modules_input,
                    true,
                ),
                Err(ActionBlock::InvalidInput { .. }) => String::new(),
                Err(block) => render_action_block_badge(&block),
            }
        } else {
            String::new()
        };

        rows_html.push_str(&format!(
            "<tr><td class=\"cairn-change-id\"><strong>{escaped_cid}</strong></td><td class=\"col-nowrap\"><span class=\"{stage_cls}\">{}</span></td><td class=\"col-nowrap\">{done}/{total}</td><td>{deps}</td><td>{launch_cell}</td></tr>",
            escape_html(stage),
        ));
    }
    let overflow_note = if matching.len() > MAX_DISPLAYED_CAIRN_CHANGES_PER_PROJECT {
        format!(
            "<div class=\"muted mono\">Showing {MAX_DISPLAYED_CAIRN_CHANGES_PER_PROJECT} of {} open changes.</div>",
            matching.len()
        )
    } else {
        String::new()
    };
    format!(
        "<details class=\"cairn-details\"><summary>Inspect {} open Cairn change(s) &amp; launch single change</summary><div class=\"tbl-wrap\"><table class=\"tbl\"><thead><tr><th>Change ID</th><th>Stage</th><th>Tasks</th><th>Depends On</th><th>Launch Change</th></tr></thead><tbody>{rows_html}</tbody></table></div>{overflow_note}</details>",
        matching.len()
    )
}

/// Render the Work Queue & Fair-Share cockpit panel (pure HTML, bounded to
/// [`MAX_DISPLAYED_WORK_ITEMS`] rows and [`MAX_DISPLAYED_FAIRNESS_TENANTS`]
/// tenant pills, strict escaping, zero inline JS).
#[must_use]
pub fn render_work_section(work_json: Option<&Value>, fairness_json: Option<&Value>) -> String {
    let ranked = work_json
        .and_then(|v| v.get("ranked"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let blocked = work_json
        .and_then(|v| v.get("blocked"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let total_ranked = work_json
        .and_then(|v| v.get("total_ranked"))
        .and_then(Value::as_u64)
        .unwrap_or(ranked.len() as u64);
    let total_blocked = work_json
        .and_then(|v| v.get("total_blocked"))
        .and_then(Value::as_u64)
        .unwrap_or(blocked.len() as u64);
    let ready_unclaimed = work_json
        .and_then(|v| v.get("ready_unclaimed"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let mut body = String::new();
    if let Some(fair) = fairness_json.and_then(Value::as_object) {
        let active_slots = fair
            .get("active_attempts")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let total_slots = fair
            .get("total_attempt_slots")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let active_gpus = fair
            .get("active_gpu_slots")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let total_gpus = fair
            .get("total_gpu_slots")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let gpu_pill = if total_gpus > 0 || active_gpus > 0 {
            format!(" <span class=\"pill\">GPU SLOTS {active_gpus}/{total_gpus}</span>")
        } else {
            String::new()
        };
        let tenants = fair
            .get("tenants")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut tenant_pills = String::new();
        for tenant in tenants.iter().take(MAX_DISPLAYED_FAIRNESS_TENANTS) {
            let tname = tenant
                .get("tenant")
                .and_then(Value::as_str)
                .unwrap_or("tenant");
            let active = tenant
                .get("active_attempts")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let max_active = tenant
                .get("max_active_attempts")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let queued = tenant
                .get("queued_work")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let share = tenant
                .get("dominant_share_pct")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let cls = if max_active > 0 && active >= max_active {
                "pill warn"
            } else if active > 0 {
                "pill ok"
            } else {
                "pill"
            };
            let share_txt = if share > 0 {
                format!(" · {share}%")
            } else {
                String::new()
            };
            tenant_pills.push_str(&format!(
                "<span class=\"{cls}\">{} · {active}/{max_active} · {queued}q{share_txt}</span>",
                escape_html(tname),
            ));
        }
        let tenants_html = if tenant_pills.is_empty() {
            String::new()
        } else {
            format!("<div class=\"tenant-strip\">{tenant_pills}</div>")
        };
        body.push_str(&format!(
            "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><span class=\"sub-title\">FAIR-SHARE</span><span class=\"pill ok\">SLOTS {active_slots}/{total_slots}</span>{gpu_pill}<span class=\"pill\">{} TENANTS</span></div>{tenants_html}</div></div>",
            tenants.len(),
        ));
    }

    if ranked.is_empty() && blocked.is_empty() {
        let empty_msg = if work_json.is_some() {
            "Work queue is empty."
        } else {
            "Work queue telemetry unavailable."
        };
        body.push_str(&format!("<div class=\"muted\">{empty_msg}</div>"));
    } else {
        let mut rows_html = String::new();
        let mut displayed_rows = 0usize;
        for (item, from_blocked) in ranked
            .iter()
            .map(|i| (i, false))
            .chain(blocked.iter().map(|i| (i, true)))
            .take(MAX_DISPLAYED_WORK_ITEMS)
        {
            displayed_rows += 1;
            let pri = item.get("priority").and_then(Value::as_u64).unwrap_or(0);
            let repo = item
                .get("repository")
                .and_then(Value::as_str)
                .unwrap_or("-");
            let title = item.get("title").and_then(Value::as_str).unwrap_or("-");
            let is_blocked = from_blocked
                || item
                    .get("blocked")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            let is_exhausted = item
                .get("exhausted")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let is_interactive = item
                .get("interactive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let deferral = item
                .get("deferral_reason")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty());
            let target = item
                .get("dispatch_target")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("fleet");

            let (status_cls, status_txt) = if is_blocked {
                ("pill danger", "BLOCKED")
            } else if is_exhausted {
                ("pill danger", "EXHAUSTED")
            } else if deferral.is_some() {
                ("pill warn", "DEFERRED")
            } else if is_interactive {
                ("pill", "INTERACT")
            } else {
                ("pill ok", "READY")
            };
            let detail = if is_blocked {
                let reasons = item
                    .get("reasons")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .take(3)
                            .filter_map(|r| {
                                r.as_str().map(str::to_owned).or_else(|| {
                                    r.get("state").and_then(Value::as_str).map(str::to_owned)
                                })
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                if !reasons.is_empty() {
                    format!("{target} · {reasons}")
                } else if let Some(reason) = deferral {
                    format!("{target} · {reason}")
                } else {
                    target.to_owned()
                }
            } else {
                match deferral {
                    Some(reason) => format!("{target} · {reason}"),
                    None => target.to_owned(),
                }
            };
            let source_badge = item
                .get("source_kind")
                .and_then(Value::as_str)
                .or_else(|| {
                    item.get("sources")
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.first())
                        .and_then(|s| s.get("kind"))
                        .and_then(Value::as_str)
                })
                .filter(|kind| !kind.trim().is_empty())
                .map(|kind| {
                    let label = match kind {
                        "linear_issue" => "Linear",
                        "github_issue" => "GitHub",
                        "cairn_task" => "Cairn",
                        "cairn_artifact" => "Cairn artifact",
                        other => other,
                    };
                    let native_id = item
                        .get("sources")
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.first())
                        .and_then(|s| s.get("native_id"))
                        .and_then(Value::as_str)
                        .filter(|id| !id.trim().is_empty());
                    match native_id {
                        Some(id) if kind == "linear_issue" => {
                            format!(" <span class=\"pill\">{label}: {}</span>", escape_html(id))
                        }
                        _ => format!(" <span class=\"pill\">{}</span>", escape_html(label)),
                    }
                })
                .unwrap_or_default();
            rows_html.push_str(&format!(
                "<tr><td class=\"col-nowrap\">p{pri}</td><td class=\"col-nowrap\"><span class=\"{status_cls}\">{status_txt}</span></td><td>{}</td><td><strong>{}</strong>{source_badge}</td><td class=\"muted\">{}</td></tr>",
                escape_html(repo),
                escape_html(title),
                escape_html(&detail),
            ));
        }
        let total_items = total_ranked.saturating_add(total_blocked);
        let overflow_note = if total_items > displayed_rows as u64 {
            format!(
                "<div class=\"muted mono\">Showing {displayed_rows} of {total_items} work items.</div>"
            )
        } else {
            String::new()
        };
        body.push_str(&format!(
            "<div class=\"tbl-wrap\"><table class=\"tbl\"><thead><tr><th>Pri</th><th>State</th><th>Repository</th><th>Title</th><th>Target / Deferral</th></tr></thead><tbody>{rows_html}</tbody></table></div>{overflow_note}"
        ));
    }

    format!(
        "<section class=\"card\"><div class=\"row\"><div class=\"row-head\"><div class=\"card-title\">WORK QUEUE &amp; FAIR-SHARE ({total_ranked})</div><span class=\"pill ok\">READY UNCLAIMED: {ready_unclaimed}</span><span class=\"pill\">BLOCKED: {total_blocked}</span></div></div>{body}</section>"
    )
}

/// Render the Merge Queue cockpit panel (pure HTML, strict escaping, bounded
/// display limits, zero inline JS).
#[must_use]
pub fn render_merge_queue_section(merge_train_json: Option<&Value>) -> String {
    let op_cap = prove_operator_capability(true, true).ok();
    render_merge_queue_section_with_hidden(op_cap.as_ref(), merge_train_json, "")
}

fn render_merge_queue_section_with_hidden(
    op_cap: Option<&VerifiedOperatorCapability>,
    merge_train_json: Option<&Value>,
    hidden_modules_input: &str,
) -> String {
    let web_auth = CallerAuthContext::peer_operator("web-operator", "web-service");
    let Some(mt) = merge_train_json.and_then(Value::as_object) else {
        return "<section class=\"card\"><div class=\"card-title\">MERGE QUEUE</div><div class=\"muted\">Merge train status unavailable.</div></section>".to_owned();
    };

    let repository = mt
        .get("repository")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("(unbound)");
    let target_branch = mt
        .get("target_branch")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("dev");
    let has_target_base_sha = mt
        .get("target_base_sha")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let base_sha = mt
        .get("target_base_sha")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(truncate_sha)
        .unwrap_or_else(|| "none".to_owned());

    let paused = mt.get("paused").and_then(Value::as_bool).unwrap_or(false);
    let status_badge = if paused {
        "<span class=\"pill warn\">PAUSED</span>"
    } else {
        "<span class=\"pill ok\">ACTIVE</span>"
    };

    let grouping_mode = mt
        .get("policy")
        .and_then(|p| p.get("grouping_mode"))
        .and_then(Value::as_str)
        .unwrap_or("strict_fifo");
    let grouping_badge = if grouping_mode.eq_ignore_ascii_case("conflict_aware") {
        "<span class=\"pill ok\">CONFLICT-AWARE</span>".to_owned()
    } else if grouping_mode.is_empty() || grouping_mode.eq_ignore_ascii_case("strict_fifo") {
        "<span class=\"pill\">STRICT FIFO</span>".to_owned()
    } else {
        format!("<span class=\"pill\">{}</span>", escape_html(grouping_mode))
    };

    let active_batch = mt.get("active_batch").and_then(Value::as_object);
    let bisect = mt.get("bisect").and_then(Value::as_object);
    let mut phase_badges = String::new();
    if let Some(bisect_obj) = bisect {
        let phase_kind = bisect_obj
            .get("phase")
            .and_then(|p| p.get("kind"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("bisecting");
        phase_badges.push_str(&format!(
            " <span class=\"pill danger\">BISECT: {}</span>",
            escape_html(phase_kind),
        ));
    }
    if let Some(batch_obj) = active_batch {
        let batch_id = batch_obj
            .get("batch_id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("active");
        let batch_count = batch_obj
            .get("entries")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let is_probe = batch_obj
            .get("is_bisect_probe")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let (cls, label) = if is_probe {
            ("pill warn", "PROBE BATCH")
        } else {
            ("pill ok", "ACTIVE BATCH")
        };
        phase_badges.push_str(&format!(
            " <span class=\"{cls}\">{label} {} ({batch_count} PRs)</span>",
            escape_html(batch_id),
        ));
    } else if bisect.is_none() {
        phase_badges.push_str(" <span class=\"pill\">IDLE</span>");
    }

    let paused_note = if paused {
        let paused_by = mt
            .get("paused_by")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let paused_reason = mt
            .get("paused_reason")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        match (paused_by, paused_reason) {
            (Some(by), Some(reason)) => format!(
                "<div class=\"muted mono\">paused by {} · {}</div>",
                escape_html(by),
                escape_html(reason),
            ),
            (Some(by), None) => {
                format!(
                    "<div class=\"muted mono\">paused by {}</div>",
                    escape_html(by)
                )
            }
            (None, Some(reason)) => {
                format!(
                    "<div class=\"muted mono\">paused: {}</div>",
                    escape_html(reason)
                )
            }
            (None, None) => String::new(),
        }
    } else {
        String::new()
    };

    let queued_len = mt
        .get("queue")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let pause_resume_form = match op_cap {
        Some(cap) => {
            if paused {
                match prove_merge_train_resume(&web_auth, "web-operator", paused) {
                    Ok(w) => render_merge_train_resume_form(cap, &w, hidden_modules_input),
                    Err(block) => render_action_block_badge(&block),
                }
            } else {
                match prove_merge_train_pause(&web_auth, "web-operator", paused) {
                    Ok(w) => render_merge_train_pause_form(cap, &w, hidden_modules_input),
                    Err(block) => render_action_block_badge(&block),
                }
            }
        }
        None => String::new(),
    };
    let flush_form = match op_cap {
        Some(cap) => match prove_merge_train_flush(
            &web_auth,
            paused,
            active_batch.is_some(),
            bisect.is_some(),
            queued_len,
            has_target_base_sha,
        ) {
            Ok(w) => render_merge_train_flush_form(cap, &w, hidden_modules_input),
            Err(ActionBlock::MergeTrainEmpty) => String::new(),
            Err(block) => render_action_block_badge(&block),
        },
        None => String::new(),
    };

    let mut body = format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><strong class=\"mono\">{} -&gt; {} @ {}</strong>{status_badge}{grouping_badge}{phase_badges}</div>{paused_note}</div><div class=\"actions\">{pause_resume_form}{flush_form}</div></div>",
        escape_html(repository),
        escape_html(target_branch),
        escape_html(&base_sha),
    );

    let barrier_pr = mt
        .get("next_batch_preview")
        .and_then(|p| p.get("barrier_pr"))
        .and_then(Value::as_u64);
    if let Some(preview) = mt.get("next_batch_preview").and_then(Value::as_object) {
        body.push_str(&render_merge_queue_preview(preview));
    }

    body.push_str(&render_merge_queue_metrics(mt));
    body.push_str(&render_merge_queue_table(
        op_cap,
        mt,
        active_batch,
        barrier_pr,
        hidden_modules_input,
    ));
    body.push_str(&render_merge_queue_events(mt));

    format!("<section class=\"card\"><div class=\"card-title\">MERGE QUEUE</div>{body}</section>")
}

fn truncate_sha(sha: &str) -> String {
    sha.chars().take(MAX_DISPLAYED_SHA_CHARS).collect()
}

fn format_pr_list(prs: &[Value]) -> String {
    let items: Vec<String> = prs
        .iter()
        .filter_map(Value::as_u64)
        .map(|pr| format!("#{pr}"))
        .collect();
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(", ")
    }
}

fn format_touched_paths_summary(paths: Option<&[Value]>) -> String {
    let Some(paths) = paths else {
        return "0".to_owned();
    };
    let total = paths.len();
    if total == 0 {
        return "0".to_owned();
    }
    let sample: Vec<String> = paths
        .iter()
        .take(MAX_DISPLAYED_MERGE_QUEUE_PATHS_PER_ROW)
        .filter_map(Value::as_str)
        .map(escape_html)
        .collect();
    if sample.is_empty() {
        return format!("{total}");
    }
    let remainder = total.saturating_sub(sample.len());
    if remainder > 0 {
        format!("{total} ({}, +{remainder})", sample.join(", "))
    } else {
        format!("{total} ({})", sample.join(", "))
    }
}

fn render_merge_queue_preview(preview: &serde_json::Map<String, Value>) -> String {
    let planned_txt = preview
        .get("planned_prs")
        .and_then(Value::as_array)
        .map_or_else(|| "none".to_owned(), |arr| format_pr_list(arr));
    let skipped = preview
        .get("skipped_prs")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let barrier_badge = preview
        .get("barrier_pr")
        .and_then(Value::as_u64)
        .map(|pr| format!(" <span class=\"pill warn\">BARRIER: #{pr}</span>"))
        .unwrap_or_default();
    let flush_ready = preview
        .get("flush_ready")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let wait_ms = preview
        .get("wait_remaining_ms")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let readiness_badge = if flush_ready {
        "<span class=\"pill ok\">FLUSH READY</span>".to_owned()
    } else if wait_ms > 0 {
        let secs = wait_ms.div_ceil(1_000);
        format!("<span class=\"pill\">WAIT {secs}s</span>")
    } else {
        String::new()
    };

    let skipped_html = if skipped.is_empty() {
        String::new()
    } else {
        let mut items = Vec::new();
        for item in skipped.iter().take(MAX_DISPLAYED_MERGE_QUEUE_SKIPPED) {
            let pr = item.get("pr_number").and_then(Value::as_u64).unwrap_or(0);
            let skips = item.get("fifo_skips").and_then(Value::as_u64).unwrap_or(0);
            let paths = item
                .get("overlapping_paths")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .take(MAX_DISPLAYED_MERGE_QUEUE_PATHS_PER_ROW)
                        .filter_map(Value::as_str)
                        .map(escape_html)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            if paths.is_empty() {
                items.push(format!("#{pr} (skips:{skips})"));
            } else {
                items.push(format!("#{pr} (skips:{skips}, overlap: {paths})"));
            }
        }
        format!(
            "<div class=\"muted mono\">skipped ({}): {}</div>",
            skipped.len(),
            items.join(" · "),
        )
    };

    format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><span class=\"card-title\">NEXT BATCH PREVIEW</span><span class=\"mono\">planned: {planned_txt}</span>{barrier_badge}</div>{skipped_html}</div><div class=\"actions\">{readiness_badge}</div></div>"
    )
}

fn render_merge_queue_metrics(mt: &serde_json::Map<String, Value>) -> String {
    let m = mt.get("metrics").and_then(Value::as_object);
    let metric = |key: &str| -> u64 {
        m.and_then(|obj| obj.get(key))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    let enqueued = metric("enqueued_total");
    let landed = metric("landed_total");
    let ci_runs = metric("batch_ci_runs_total");
    let reorders = metric("conflict_aware_reorders_total");
    let autofix = metric("mechanical_autofix_total");
    let kickbacks = metric("logic_kickback_total");
    let ejected =
        metric("bisect_ejected_total").saturating_add(metric("interacting_pair_ejected_total"));
    let drift = metric("target_drift_invalidations_total");

    let policy_note = mt
        .get("policy")
        .and_then(Value::as_object)
        .map(|pol| {
            let max_batch = pol
                .get("max_batch_size")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let max_skips = pol
                .get("max_fifo_skips")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let allowlist = pol
                .get("allowlist_rules_count")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            format!(" · max_batch:{max_batch} · max_skips:{max_skips} · allowlist:{allowlist}")
        })
        .unwrap_or_default();

    format!(
        "<div class=\"row\"><div class=\"muted mono\">METRICS: enqueued:{enqueued} · landed:{landed} · ci_runs:{ci_runs} · reorders:{reorders} · autofix:{autofix} · kickbacks:{kickbacks} · ejected:{ejected} · drift:{drift}{policy_note}</div></div>"
    )
}

fn render_merge_queue_table(
    op_cap: Option<&VerifiedOperatorCapability>,
    mt: &serde_json::Map<String, Value>,
    active_batch: Option<&serde_json::Map<String, Value>>,
    barrier_pr: Option<u64>,
    hidden_modules_input: &str,
) -> String {
    let web_auth = CallerAuthContext::peer_operator("web-operator", "web-service");
    let mut rows_html = String::new();
    let mut displayed = 0usize;

    if let Some(batch) = active_batch
        && let Some(entries) = batch.get("entries").and_then(Value::as_array)
    {
        let is_probe = batch
            .get("is_bisect_probe")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let state_badge = if is_probe {
            "<span class=\"pill warn\">BISECTING</span>"
        } else {
            "<span class=\"pill ok\">IN-FLIGHT</span>"
        };
        for entry in entries {
            if displayed >= MAX_DISPLAYED_MERGE_QUEUE_PRS {
                break;
            }
            displayed += 1;
            let pr = entry.get("pr_number").and_then(Value::as_u64).unwrap_or(0);
            let author = entry
                .get("author")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let skips = entry.get("fifo_skips").and_then(Value::as_u64).unwrap_or(0);
            let paths = format_touched_paths_summary(
                entry
                    .get("touched_paths")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice),
            );
            let dequeue_form = op_cap
                .and_then(|cap| {
                    prove_merge_train_dequeue(&web_auth, "web-operator", pr)
                        .ok()
                        .map(|w| render_merge_train_dequeue_form(cap, &w, hidden_modules_input))
                })
                .unwrap_or_default();
            rows_html.push_str(&format!(
                "<tr><td class=\"col-nowrap\">{state_badge}</td><td class=\"col-nowrap\">-</td><td class=\"col-nowrap\"><strong>#{pr}</strong></td><td>{}</td><td class=\"col-nowrap\">{skips}</td><td>{paths}</td><td><div class=\"actions\">{dequeue_form}</div></td></tr>",
                escape_html(author),
            ));
        }
    }

    if let Some(queue) = mt.get("queue").and_then(Value::as_array) {
        let queue_len = queue.len();
        for item in queue {
            if displayed >= MAX_DISPLAYED_MERGE_QUEUE_PRS {
                break;
            }
            let pos = item.get("position").and_then(Value::as_u64).unwrap_or(0);
            let entry = item.get("entry").unwrap_or(item);
            let pr = entry.get("pr_number").and_then(Value::as_u64).unwrap_or(0);
            let author = entry
                .get("author")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let skips = entry.get("fifo_skips").and_then(Value::as_u64).unwrap_or(0);
            let paths = format_touched_paths_summary(
                entry
                    .get("touched_paths")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice),
            );
            let state_badge = if barrier_pr == Some(pr) && pr > 0 {
                "<span class=\"pill warn\">BARRIER</span>"
            } else {
                "<span class=\"pill\">QUEUED</span>"
            };
            let skips_html = if skips > 0 {
                format!("<span class=\"pill warn\">{skips}</span>")
            } else {
                "0".to_owned()
            };
            let current_pos = usize::try_from(pos).ok().filter(|&p| p > 0);
            let move_top_form = op_cap
                .and_then(|cap| {
                    prove_merge_train_reorder(
                        &web_auth,
                        "web-operator",
                        pr,
                        current_pos,
                        1,
                        queue_len,
                    )
                    .ok()
                    .map(|w| render_merge_train_move_top_form(cap, &w, hidden_modules_input))
                })
                .unwrap_or_default();
            let dequeue_form = op_cap
                .and_then(|cap| {
                    prove_merge_train_dequeue(&web_auth, "web-operator", pr)
                        .ok()
                        .map(|w| render_merge_train_dequeue_form(cap, &w, hidden_modules_input))
                })
                .unwrap_or_default();
            displayed += 1;
            rows_html.push_str(&format!(
                "<tr><td class=\"col-nowrap\">{state_badge}</td><td class=\"col-nowrap\">{pos}</td><td class=\"col-nowrap\"><strong>#{pr}</strong></td><td>{}</td><td class=\"col-nowrap\">{skips_html}</td><td>{paths}</td><td><div class=\"actions\">{move_top_form}{dequeue_form}</div></td></tr>",
                escape_html(author),
            ));
        }
    }

    if rows_html.is_empty() {
        "<div class=\"muted\">Merge queue is empty.</div>".to_owned()
    } else {
        format!(
            "<div class=\"tbl-wrap\"><table class=\"tbl\"><thead><tr><th>State</th><th>Pos</th><th>PR</th><th>Author</th><th>Skips</th><th>Paths</th><th>Actions</th></tr></thead><tbody>{rows_html}</tbody></table></div>"
        )
    }
}

fn merge_train_event_class(kind: &str) -> &'static str {
    match kind {
        "batch_landed" | "resumed" | "mechanical_regenerated" => "pill ok",
        "paused" | "batch_planned" | "target_moved" | "auto_dequeued" | "dequeued" => "pill warn",
        "batch_failed_bisecting" | "culprit_ejected" | "logic_conflict_kickback" => "pill danger",
        _ => "pill",
    }
}

fn render_merge_queue_events(mt: &serde_json::Map<String, Value>) -> String {
    let Some(events) = mt.get("recent_events").and_then(Value::as_array) else {
        return "<div class=\"muted\">No recent merge train events.</div>".to_owned();
    };
    if events.is_empty() {
        return "<div class=\"muted\">No recent merge train events.</div>".to_owned();
    }
    let mut rows = String::new();
    for event in events.iter().rev().take(MAX_DISPLAYED_MERGE_QUEUE_EVENTS) {
        let kind = event.get("kind").and_then(Value::as_str).unwrap_or("event");
        let cls = merge_train_event_class(kind);
        let prs = event
            .get("pr_numbers")
            .and_then(Value::as_array)
            .filter(|arr| !arr.is_empty())
            .map(|arr| format!(" {}", format_pr_list(arr)))
            .unwrap_or_default();
        let actor = event
            .get("actor")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(|a| format!(" · by {}", escape_html(a)))
            .unwrap_or_default();
        let details = event
            .get("details")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(|d| format!(" · {}", escape_html(d)))
            .unwrap_or_default();
        let conflicts = event
            .get("conflicts")
            .and_then(Value::as_array)
            .filter(|arr| !arr.is_empty())
            .map(|arr| {
                let items: Vec<String> = arr
                    .iter()
                    .take(MAX_DISPLAYED_MERGE_QUEUE_CONFLICTS_PER_EVENT)
                    .filter_map(|c| {
                        let path = c.get("path").and_then(Value::as_str)?;
                        let escaped = escape_html(path);
                        match c.get("line").and_then(Value::as_u64) {
                            Some(line) => Some(format!("{escaped}:{line}")),
                            None => Some(escaped),
                        }
                    })
                    .collect();
                if items.is_empty() {
                    String::new()
                } else {
                    format!(" · conflicts: {}", items.join(", "))
                }
            })
            .unwrap_or_default();
        rows.push_str(&format!(
            "<div class=\"muted mono event-item\"><span class=\"{cls}\">{}</span><span>{prs}{actor}{details}{conflicts}</span></div>",
            escape_html(kind),
        ));
    }
    format!(
        "<div class=\"row\"><div class=\"row-full\"><div class=\"sub-title\">RECENT EVENTS (LAST {})</div><div class=\"event-list\">{rows}</div></div></div>",
        events.len().min(MAX_DISPLAYED_MERGE_QUEUE_EVENTS),
    )
}

fn slurm_partition_state_class(state: &str) -> &'static str {
    let lower = state.to_ascii_lowercase();
    if lower.starts_with("up")
        || lower.starts_with("idle")
        || lower.starts_with("alloc")
        || lower.starts_with("mix")
    {
        "pill ok"
    } else if lower.contains("down") || lower.contains("drain") || lower.contains("fail") {
        "pill danger"
    } else {
        "pill warn"
    }
}

fn slurm_job_state_class(state: &str) -> &'static str {
    let upper = state.to_ascii_uppercase();
    if upper.starts_with("RUN") || upper.starts_with("COMPLET") {
        "pill ok"
    } else if upper.starts_with("PEND") || upper.starts_with("CONFIG") {
        "pill warn"
    } else if upper.starts_with("FAIL")
        || upper.starts_with("CANCEL")
        || upper.starts_with("TIME")
        || upper.starts_with("NODE_FAIL")
    {
        "pill danger"
    } else {
        "pill"
    }
}

fn format_slurm_nodes(part: &Value) -> String {
    let idle = part.get("nodes_idle").and_then(Value::as_u64);
    let allocated = part.get("nodes_allocated").and_then(Value::as_u64);
    let total = part.get("nodes_total").and_then(Value::as_u64);
    match (idle, allocated, total) {
        (Some(i), Some(a), Some(t)) => format!("{i} idle / {a} alloc / {t} total"),
        (Some(i), None, Some(t)) => format!("{i}/{t} idle"),
        (None, None, Some(t)) => format!("{t} total"),
        _ => part
            .get("nodes")
            .and_then(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .unwrap_or_else(|| "-".to_owned()),
    }
}

fn format_slurm_resource_pair(
    part: &Value,
    idle_key: &str,
    total_key: &str,
    fallback_key: &str,
) -> String {
    let idle = part.get(idle_key).and_then(Value::as_u64);
    let total = part.get(total_key).and_then(Value::as_u64);
    match (idle, total) {
        (Some(i), Some(t)) => format!("{i}/{t} idle"),
        (None, Some(t)) => format!("{t}"),
        _ => part
            .get(fallback_key)
            .and_then(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .unwrap_or_else(|| "-".to_owned()),
    }
}

fn json_id_string(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => "-".to_owned(),
    }
}

fn format_slurm_elapsed(job: &Value) -> String {
    if let Some(raw) = job.get("elapsed").and_then(Value::as_str)
        && !raw.is_empty()
    {
        return raw.to_owned();
    }
    if let Some(secs) = job.get("elapsed_secs").and_then(Value::as_u64) {
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        let rem = secs % 60;
        return format!("{hours:02}:{mins:02}:{rem:02}");
    }
    "-".to_owned()
}

fn format_slurm_time_limit(job: &Value) -> String {
    if let Some(raw) = job.get("time_limit").and_then(Value::as_str)
        && !raw.is_empty()
    {
        return raw.to_owned();
    }
    if let Some(mins) = job.get("time_limit_minutes").and_then(Value::as_u64) {
        let hours = mins / 60;
        let rem = mins % 60;
        return format!("{hours:02}:{rem:02}:00");
    }
    "-".to_owned()
}

fn summarize_cairn_project(
    proj: &Value,
    repository: &str,
    top_changes: Option<&[Value]>,
) -> (u64, Option<u64>, Option<u64>, Option<u64>) {
    let direct_open = proj
        .get("open_changes")
        .or_else(|| proj.get("open_change_count"))
        .or_else(|| proj.get("active_changes"))
        .and_then(Value::as_u64)
        .or_else(|| {
            proj.get("changes").and_then(Value::as_array).map(|arr| {
                arr.iter()
                    .filter(|c| !c.get("archived").and_then(Value::as_bool).unwrap_or(false))
                    .count() as u64
            })
        });

    let direct_specs = proj
        .get("spec_count")
        .or_else(|| proj.get("specs_count"))
        .and_then(Value::as_u64)
        .or_else(|| {
            proj.get("specs").and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_array().map(|arr| arr.len() as u64))
            })
        });

    let direct_done = proj
        .get("tasks_done")
        .or_else(|| proj.get("task_done"))
        .and_then(Value::as_u64);
    let direct_total = proj
        .get("tasks_total")
        .or_else(|| proj.get("task_total"))
        .and_then(Value::as_u64);

    if direct_open.is_some() || direct_specs.is_some() || direct_total.is_some() {
        return (
            direct_open.unwrap_or(0),
            direct_specs,
            direct_done,
            direct_total,
        );
    }

    if let Some(all_changes) = top_changes
        && !repository.is_empty()
    {
        let mut open = 0u64;
        let mut specs = 0u64;
        let mut done = 0u64;
        let mut total = 0u64;
        for ch in all_changes {
            let repo_matches = ch
                .get("repository")
                .and_then(Value::as_str)
                .is_some_and(|r| r.eq_ignore_ascii_case(repository));
            if !repo_matches {
                continue;
            }
            if ch.get("archived").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            open = open.saturating_add(1);
            if ch
                .get("has_proposal")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || ch
                    .get("has_design")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                specs = specs.saturating_add(1);
            }
            done = done.saturating_add(ch.get("task_done").and_then(Value::as_u64).unwrap_or(0));
            total = total.saturating_add(ch.get("task_total").and_then(Value::as_u64).unwrap_or(0));
        }
        return (open, Some(specs), Some(done), Some(total));
    }

    (0, None, None, None)
}

fn format_cairn_progress(
    spec_count: Option<u64>,
    tasks_done: Option<u64>,
    tasks_total: Option<u64>,
) -> String {
    let mut parts = Vec::new();
    if let Some(specs) = spec_count {
        parts.push(if specs == 1 {
            "1 spec".to_owned()
        } else {
            format!("{specs} specs")
        });
    }
    match (tasks_done, tasks_total) {
        (Some(done), Some(total)) if total > 0 => {
            let pct = done.saturating_mul(100) / total;
            parts.push(format!("{done}/{total} tasks ({pct}%)"));
        }
        (Some(done), Some(total)) => {
            parts.push(format!("{done}/{total} tasks"));
        }
        (None, Some(total)) => {
            parts.push(format!("0/{total} tasks"));
        }
        _ => {}
    }
    if parts.is_empty() {
        "no tasks reported".to_owned()
    } else {
        parts.join(" · ")
    }
}

fn render_finalizers_section(
    op_cap: Option<&VerifiedOperatorCapability>,
    finalizers_json: Option<&Value>,
    hidden_modules_input: &str,
) -> String {
    let web_auth = CallerAuthContext::peer_operator("web-operator", "web-service");
    let mut finalizers_html = String::new();
    let mut active_finalizer_count = 0usize;
    if let Some(map) = finalizers_json.and_then(Value::as_object) {
        for (attempt_id, state) in map {
            let phase = state
                .pointer("/phase/phase")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            if phase == "terminal" {
                continue;
            }
            active_finalizer_count += 1;
            let phase_cls = if phase == "finalizer_stuck" {
                "pill danger"
            } else {
                "pill warn"
            };
            let pending_keys: Vec<&str> = state
                .get("pending")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let err_note = state
                .pointer("/phase/last_error")
                .and_then(Value::as_str)
                .map(|e| format!(" · {}", escape_html(e)))
                .unwrap_or_default();
            let escaped_attempt = escape_html(attempt_id);
            let force_form = if let Some(cap) = op_cap
                && valid_attempt_id(attempt_id)
            {
                pending_keys
                    .iter()
                    .copied()
                    .find(|k| is_valid_finalizer_key(k))
                    .map(|first_key| {
                        match prove_finalizer_force_clear(
                            &web_auth,
                            attempt_id,
                            phase,
                            &pending_keys,
                            first_key,
                            "operator reason",
                        ) {
                            Ok(witness) => render_finalizer_force_clear_form(
                                cap,
                                &witness,
                                first_key,
                                hidden_modules_input,
                            ),
                            Err(block) => render_action_block_badge(&block),
                        }
                    })
                    .unwrap_or_default()
            } else {
                String::new()
            };
            finalizers_html.push_str(&format!(
                "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><strong class=\"mono\">{escaped_attempt}</strong><span class=\"{phase_cls}\">{}</span></div><div class=\"muted mono\">pending: {}{err_note}</div></div><div class=\"actions\">{force_form}</div></div>",
                escape_html(phase),
                escape_html(&pending_keys.join(", ")),
            ));
        }
    }
    if finalizers_html.is_empty() {
        finalizers_html
            .push_str("<div class=\"muted\">No pending or stuck lifecycle finalizers.</div>");
    }
    format!(
        "<section class=\"card\"><div class=\"card-title\">LIFECYCLE FINALIZERS ({active_finalizer_count} ACTIVE)</div>{finalizers_html}</section>"
    )
}

fn format_claim_scope(c: &Value) -> String {
    let target = c
        .pointer("/scope/target/repository")
        .or_else(|| c.pointer("/scope/target/machine"))
        .and_then(Value::as_str)
        .unwrap_or("scope");
    let path = c
        .pointer("/scope/path/path")
        .or_else(|| c.pointer("/scope/path"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match path {
        Some("whole") => format!("{target} ."),
        Some(p) => format!("{target} {p}"),
        None => target.to_owned(),
    }
}

fn claim_json_is_open(c: &Value) -> bool {
    match c.get("state") {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.eq_ignore_ascii_case("open"),
        Some(Value::Object(map)) => map.contains_key("open") || map.contains_key("Open"),
        _ => false,
    }
}

fn render_claims_section(
    op_cap: Option<&VerifiedOperatorCapability>,
    claims: Option<&[Value]>,
    observed_ms: u64,
    hidden_modules_input: &str,
) -> String {
    let web_auth = CallerAuthContext::peer_operator("web-operator", "web-service");
    let claim_count = claims.map_or(0, <[Value]>::len);
    let mut claims_html = String::new();
    if let Some(rows) = claims {
        for c in rows.iter().take(MAX_DISPLAYED_CLAIMS) {
            let scope = format_claim_scope(c);
            let tool = c
                .pointer("/holder/tool")
                .and_then(Value::as_str)
                .unwrap_or("agent");
            let host = c
                .pointer("/holder/host")
                .and_then(Value::as_str)
                .unwrap_or("host");
            let session_note = c
                .pointer("/holder/session")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(|s| format!(" · {}", escape_html(s)))
                .unwrap_or_default();
            let fence = c.get("fence").and_then(Value::as_u64).unwrap_or(0);
            let purpose = c.get("purpose").and_then(Value::as_str).unwrap_or("");
            let identity = c.get("identity").and_then(Value::as_str).unwrap_or("");
            let is_open = claim_json_is_open(c);
            let expires_ms = c.get("expires_ms").and_then(Value::as_u64);
            let actions_html = if let Some(cap) = op_cap {
                let renew_html = match prove_claim_renew(
                    &web_auth,
                    identity,
                    fence,
                    is_open,
                    expires_ms,
                    observed_ms,
                    None,
                ) {
                    Ok(w) => render_claim_renew_form(cap, &w, hidden_modules_input),
                    Err(ActionBlock::ClaimExpired) => {
                        render_action_block_badge(&ActionBlock::ClaimExpired)
                    }
                    Err(_) => String::new(),
                };
                let release_html =
                    match prove_claim_release(&web_auth, identity, fence, is_open, None) {
                        Ok(w) => render_claim_release_form(cap, &w, hidden_modules_input),
                        Err(_) => String::new(),
                    };
                if renew_html.is_empty() && release_html.is_empty() {
                    String::new()
                } else {
                    format!("<div class=\"actions\">{renew_html}{release_html}</div>")
                }
            } else {
                String::new()
            };
            claims_html.push_str(&format!(
                "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><strong class=\"mono\">{}</strong><span class=\"muted mono\">{}@{}{session_note} · fence {}</span></div><div class=\"muted\">{}</div></div>{actions_html}</div>",
                escape_html(&scope),
                escape_html(tool),
                escape_html(host),
                fence,
                escape_html(purpose),
            ));
        }
    }
    if claim_count > MAX_DISPLAYED_CLAIMS {
        claims_html.push_str(&format!(
            "<div class=\"muted mono\">Showing {MAX_DISPLAYED_CLAIMS} of {claim_count} active claims.</div>"
        ));
    }
    if claims_html.is_empty() {
        let empty_msg = if claims.is_some() {
            "No active claims reported."
        } else {
            "Fleet claims unavailable."
        };
        claims_html.push_str(&format!("<div class=\"muted\">{empty_msg}</div>"));
    }
    format!(
        "<section class=\"card\"><div class=\"card-title\">ACTIVE FLEET CLAIMS ({claim_count})</div>{claims_html}</section>"
    )
}

fn render_egglog_section(
    op_cap: Option<&VerifiedOperatorCapability>,
    egglog_payload: Option<&str>,
    egglog_result: Option<&str>,
    hidden_modules_input: &str,
) -> String {
    let payload_value = egglog_payload
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_EGGLOG_SAMPLE);
    let egglog_output_html = egglog_result
        .map(|res| format!("<pre class=\"proof-out\">{}</pre>", escape_html(res)))
        .unwrap_or_default();
    let form_html = match op_cap {
        Some(cap) => render_egglog_verify_form(cap, payload_value, hidden_modules_input),
        None => format!(
            "<div class=\"muted\">{}</div>",
            escape_html(&ActionBlock::OperatorRoleRequired.reason())
        ),
    };
    format!(
        "<section class=\"card\"><div class=\"card-title\">EGGLOG FORMAL PROOF RUNNER (WORKFLOW EQUIVALENCE &amp; 4-VERSION MERGE)</div>{form_html}{egglog_output_html}</section>",
    )
}

fn render_apis_section(egglog_enabled: bool) -> String {
    if egglog_enabled {
        "<section class=\"card\"><div class=\"card-title\">LIVE CONTROL &amp; FORMAL VERIFICATION APIS</div><div class=\"muted mono\">POST /cockpit/action (pause/drain/dispatch/finalizer/claim/merge-train/cairn/slurm/egglog) · POST /api/verify/egglog · GET /api/fleet/merge-train/status · GET /api/fleet/fairness · GET /api/fleet/watch?since=0 · GET /api/fleet/machines/drift · POST /api/cockpit/evaluate</div></section>".to_owned()
    } else {
        "<section class=\"card\"><div class=\"card-title\">LIVE CONTROL APIS</div><div class=\"muted mono\">POST /cockpit/action (pause/drain/dispatch/finalizer/claim/merge-train/cairn/slurm) · GET /api/fleet/merge-train/status · GET /api/fleet/fairness · GET /api/fleet/watch?since=0 · GET /api/fleet/machines/drift · POST /api/cockpit/evaluate</div></section>".to_owned()
    }
}

fn valid_attempt_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn is_valid_finalizer_key(key: &str) -> bool {
    matches!(
        key,
        "worktree_pruned"
            | "claim_released"
            | "herdr_pane_closed"
            | "guest_stopped"
            | "artifact_flushed"
    )
}

fn valid_machine_label(value: &str) -> bool {
    !value.eq_ignore_ascii_case("unknown") && MachineLabel::parse(value).is_ok()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'+' {
            out.push(b' ');
            i += 1;
        } else if b == b'%'
            && let (Some(&hi), Some(&lo)) = (bytes.get(i + 1), bytes.get(i + 2))
            && let (Some(h), Some(l)) = (hex_nibble(hi), hex_nibble(lo))
        {
            out.push((h << 4) | l);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn json_response(status: u16, payload: Value) -> ApiResponse {
    ApiResponse {
        status,
        content_type: "application/json",
        body: payload.to_string().into_bytes(),
        download_name: None,
        headers: Vec::new(),
    }
}

fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cockpit_evaluator_enforces_unknown_rerun_stale_and_multi_select_guards() {
        let body = serde_json::json!({
            "verb": "rerun_exact",
            "selected_count": 1,
            "run_outcome": "unknown",
            "snapshot_age_ms": 1_000
        })
        .to_string();
        let resp = evaluate_response("POST", body.as_bytes());
        assert_eq!(resp.status, 200);
        let v: Value = serde_json::from_slice(&resp.body).unwrap_or_default();
        assert_eq!(v["allowed"], false);

        let stale = serde_json::json!({
            "verb": "renew_claim30m",
            "selected_count": 1,
            "snapshot_age_ms": 45_000
        })
        .to_string();
        let s_resp = evaluate_response("POST", stale.as_bytes());
        let sv: Value = serde_json::from_slice(&s_resp.body).unwrap_or_default();
        assert_eq!(sv["allowed"], false);
        assert_eq!(sv["block_reason"], "stale_snapshot");

        let batch = serde_json::json!({
            "verb": "renew_claim30m",
            "selected_count": 3,
            "snapshot_age_ms": 500
        })
        .to_string();
        let b_resp = evaluate_response("POST", batch.as_bytes());
        let bv: Value = serde_json::from_slice(&b_resp.body).unwrap_or_default();
        assert_eq!(bv["allowed"], true);
        assert_eq!(bv["safety_tier"], "tier2b_inline_confirm");
    }

    #[test]
    fn cockpit_action_parser_validates_drain_pause_egglog_and_rejects_traversal() {
        assert_eq!(
            parse_action(b"action=drain&machine=aspen3&draining=true"),
            Ok(CockpitAction::DrainMachine {
                machine: "aspen3".to_owned(),
                draining: true,
            })
        );
        assert_eq!(
            parse_action(b"action=dispatch_pause"),
            Ok(CockpitAction::DispatchPause)
        );
        assert_eq!(
            parse_action(b"action=dispatch_resume"),
            Ok(CockpitAction::DispatchResume)
        );
        assert_eq!(
            parse_action(
                b"action=egglog_verify&payload=%7B%22mode%22%3A%22workflow_equivalence%22%7D"
            ),
            Ok(CockpitAction::EgglogVerify {
                payload: "{\"mode\":\"workflow_equivalence\"}".to_owned(),
            })
        );
        // Reject path traversal in machine name
        assert_eq!(
            parse_action(b"action=drain&machine=..%2Fdispatch&draining=true"),
            Err("invalid_machine")
        );
        assert_eq!(parse_action(b"action=bogus"), Err("unknown_action"));
    }

    #[test]
    fn cockpit_html_renders_live_pressure_controls_and_escapes_untrusted_text() {
        let machines = serde_json::json!({
            "machines": [{
                "machine": "britton-desktop",
                "health": "available",
                "draining": false,
                "pressure": { "cpu_permille": 485, "memory_permille": 883, "overloaded": false }
            }]
        });
        let claims = serde_json::json!({
            "claims": [{
                "scope": { "target": { "repository": "onixresearch/kiln" } },
                "holder": { "tool": "antigravity", "host": "britton-desktop" },
                "fence": 1200,
                "purpose": "<script>alert(1)</script>"
            }]
        });
        let dispatch = serde_json::json!({ "state": "running" });
        let page = render_html(
            "kiln-desktop",
            Some(&machines),
            Some(&claims),
            Some(&dispatch),
            28,
            None,
            Some("{\"verdict\":\"Verified\"}"),
        );
        assert_eq!(page.status, 200);
        let text = String::from_utf8(page.body).unwrap_or_default();
        assert!(text.contains("CPU 48%"));
        assert!(text.contains("RAM 88%"));
        assert!(text.contains("action=\"/cockpit/action\""));
        assert!(text.contains("Pause Dispatch"));
        assert!(text.contains("Run Formal Proof"));
        assert!(!text.contains("<script>alert(1)</script>"));
        assert!(text.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    }

    #[test]
    fn cockpit_renders_drift_pause_finalizers_and_parses_control_plane_actions() {
        assert_eq!(
            parse_action(b"action=pause&machine=aspen3&pause=true"),
            Ok(CockpitAction::PauseMachine {
                machine: "aspen3".to_owned(),
                pause: true,
            })
        );
        assert_eq!(
            parse_action(
                b"action=finalizer_force_clear&attempt=att-1&key=worktree_pruned&reason=verified+clean"
            ),
            Ok(CockpitAction::FinalizerForceClear {
                attempt: "att-1".to_owned(),
                key: "worktree_pruned".to_owned(),
                reason: "verified clean".to_owned(),
            })
        );
        assert_eq!(
            parse_action(b"action=finalizer_force_clear&attempt=att-1&key=bogus&reason=ok"),
            Err("invalid_finalizer_key")
        );

        let machines = serde_json::json!({
            "machines": [{
                "machine": "aspen3",
                "health": "available",
                "draining": true,
                "pause": { "Paused": { "reason": "deploy", "since_ms": 1, "drain_deadline_ms": 2 } },
                "taints": [{ "key": "gpu", "value": "rocm", "effect": "NoSchedule" }]
            }]
        });
        let drift = serde_json::json!({
            "aspen3": {
                "drift": { "state": "drifted" },
                "status": {
                    "conditions": [
                        { "kind": "Ready", "status": "true" },
                        { "kind": "SmokePassed", "status": "false" }
                    ]
                }
            }
        });
        let finalizers = serde_json::json!({
            "att-1": {
                "phase": { "phase": "finalizer_stuck", "stuck_key": "worktree_pruned", "last_error": "dirty tree" },
                "pending": ["worktree_pruned"]
            }
        });
        let page = render_html_with_control_plane(
            "kiln-desktop",
            Some(&machines),
            None,
            None,
            Some(&drift),
            Some(&finalizers),
            42,
            3,
            None,
            None,
        );
        assert_eq!(page.status, 200);
        let text = String::from_utf8(page.body).unwrap_or_default();
        assert!(text.contains("RV:42"), "{text}");
        assert!(text.contains("DRIFTED"), "{text}");
        assert!(text.contains("Ready:true"), "{text}");
        assert!(text.contains("SmokePassed:false"), "{text}");
        assert!(text.contains("PAUSED"), "{text}");
        assert!(text.contains("TAINTS:1"), "{text}");
        assert!(text.contains("Resume"), "{text}");
        assert!(text.contains("finalizer_stuck"), "{text}");
        assert!(text.contains("Force Clear worktree_pruned"), "{text}");
        assert!(!text.contains("EGGLOG FORMAL PROOF RUNNER"), "{text}");
    }

    #[test]
    fn cockpit_default_html_includes_core_panels_and_excludes_egglog() {
        let machines = serde_json::json!({
            "machines": [{
                "machine": "aspen2",
                "health": "available",
                "draining": false
            }]
        });
        let claims = serde_json::json!({
            "claims": [{
                "scope": { "target": { "repository": "onixresearch/kiln" } },
                "holder": { "tool": "antigravity", "host": "britton-desktop" },
                "fence": 1826,
                "purpose": "modular cockpit"
            }]
        });
        let finalizers = serde_json::json!({
            "att-9": {
                "phase": { "phase": "draining" },
                "pending": ["claim_released"]
            }
        });
        let page = render_html_with_control_plane(
            "kiln-desktop",
            Some(&machines),
            Some(&claims),
            None,
            None,
            Some(&finalizers),
            99,
            5,
            None,
            None,
        );
        assert_eq!(page.status, 200);
        let text = String::from_utf8(page.body).unwrap_or_default();
        assert!(text.contains("ENROLLED MACHINES, DRIFT &amp; LIVE RESOURCE PRESSURE"));
        assert!(text.contains("SLURM CLUSTER &amp; QUEUE"));
        assert!(text.contains("CAIRN PROJECTS (0)"));
        assert!(text.contains("WORK QUEUE &amp; FAIR-SHARE (0)"));
        assert!(text.contains("MERGE QUEUE"));
        assert!(text.contains("LIFECYCLE FINALIZERS (1 ACTIVE)"));
        assert!(text.contains("ACTIVE FLEET CLAIMS (1)"));
        assert!(text.contains("LIVE CONTROL APIS"));
        assert!(!text.contains("EGGLOG FORMAL PROOF RUNNER"));
        assert!(!text.contains("Run Formal Proof"));
        assert!(!text.contains("FORMAL VERIFICATION APIS"));
        assert!(!text.contains("pause/drain/pause/finalizer/egglog"));
        assert!(text.contains(
            "/cockpit?modules=machines,slurm,cairn,work,merge_queue,finalizers,claims,apis,egglog"
        ));
        assert!(!text.contains("<script"));
    }

    #[test]
    fn cockpit_modules_query_renders_only_requested_panels() {
        let modules = CockpitModules::from_query(Some("modules=MACHINES,egglog"));
        assert!(modules.is_enabled(CockpitModule::Machines));
        assert!(modules.is_enabled(CockpitModule::Egglog));
        assert!(!modules.is_enabled(CockpitModule::Slurm));
        assert!(!modules.is_enabled(CockpitModule::Cairn));
        assert!(!modules.is_enabled(CockpitModule::MergeQueue));
        assert!(!modules.is_enabled(CockpitModule::Finalizers));
        assert!(!modules.is_enabled(CockpitModule::Claims));
        assert!(!modules.is_enabled(CockpitModule::Apis));
        assert_eq!(
            CockpitModules::from_query(Some("?foo=1&modules=machines%2Cegglog&bar=2")),
            modules
        );

        let machines = serde_json::json!({
            "machines": [{ "machine": "aspen3", "health": "available", "draining": false }]
        });
        let claims = serde_json::json!({
            "claims": [{
                "scope": { "target": { "repository": "onixresearch/kiln" } },
                "holder": { "tool": "antigravity", "host": "britton-desktop" },
                "fence": 1826,
                "purpose": "hidden claim"
            }]
        });
        let finalizers = serde_json::json!({
            "att-hidden": {
                "phase": { "phase": "finalizer_stuck" },
                "pending": ["worktree_pruned"]
            }
        });
        let page = render_html_with_modules(
            "kiln-desktop",
            Some(&machines),
            Some(&claims),
            None,
            None,
            Some(&finalizers),
            None,
            None,
            None,
            7,
            1,
            None,
            None,
            &modules,
        );
        assert_eq!(page.status, 200);
        let text = String::from_utf8(page.body).unwrap_or_default();
        assert!(text.contains("ENROLLED MACHINES, DRIFT &amp; LIVE RESOURCE PRESSURE"));
        assert!(text.contains("aspen3"));
        assert!(text.contains("EGGLOG FORMAL PROOF RUNNER"));
        assert!(text.contains("Run Formal Proof"));
        assert!(!text.contains("SLURM CLUSTER &amp; QUEUE"));
        assert!(!text.contains("CAIRN PROJECTS"));
        assert!(!text.contains("MERGE QUEUE"));
        assert!(!text.contains("LIFECYCLE FINALIZERS"));
        assert!(!text.contains("att-hidden"));
        assert!(!text.contains("ACTIVE FLEET CLAIMS"));
        assert!(!text.contains("hidden claim"));
        assert!(!text.contains("LIVE CONTROL APIS"));
        assert!(!text.contains("LIVE CONTROL &amp; FORMAL VERIFICATION APIS"));
        assert!(text.contains("href=\"/cockpit\">Default</a>"));
    }

    #[test]
    fn cockpit_modules_query_invalid_empty_and_oversized_fall_back_to_default() {
        let default = CockpitModules::default_enabled();
        assert!(default.is_enabled(CockpitModule::Machines));
        assert!(default.is_enabled(CockpitModule::Slurm));
        assert!(default.is_enabled(CockpitModule::Cairn));
        assert!(default.is_enabled(CockpitModule::MergeQueue));
        assert!(default.is_enabled(CockpitModule::Finalizers));
        assert!(default.is_enabled(CockpitModule::Claims));
        assert!(default.is_enabled(CockpitModule::Apis));
        assert!(!default.is_enabled(CockpitModule::Egglog));

        assert_eq!(CockpitModules::from_query(None), default);
        assert_eq!(CockpitModules::from_query(Some("")), default);
        assert_eq!(CockpitModules::from_query(Some("modules=")), default);
        assert_eq!(CockpitModules::from_query(Some("other=1")), default);
        assert_eq!(
            CockpitModules::from_query(Some("modules=invalid,unknown")),
            default
        );
        assert_eq!(
            CockpitModules::from_query(Some("?modules=invalid,unknown")),
            default
        );
        let oversized = format!("modules=machines,{}", "a".repeat(MAX_MODULES_QUERY_BYTES));
        assert_eq!(CockpitModules::from_query(Some(&oversized)), default);

        // Mixed valid + unknown ignores unknown safely while honoring valid entries.
        let mixed = CockpitModules::from_query(Some("modules=claims,unknown"));
        assert!(mixed.is_enabled(CockpitModule::Claims));
        assert!(!mixed.is_enabled(CockpitModule::Machines));
        assert!(!mixed.is_enabled(CockpitModule::Slurm));
        assert!(!mixed.is_enabled(CockpitModule::Cairn));
        assert!(!mixed.is_enabled(CockpitModule::MergeQueue));
        assert!(!mixed.is_enabled(CockpitModule::Egglog));

        let fallback = CockpitModules::from_query(Some("modules=invalid,unknown"));
        let page = render_html_with_modules(
            "kiln-desktop",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            1,
            0,
            None,
            None,
            &fallback,
        );
        let text = String::from_utf8(page.body).unwrap_or_default();
        assert!(text.contains("ENROLLED MACHINES, DRIFT &amp; LIVE RESOURCE PRESSURE"));
        assert!(text.contains("SLURM CLUSTER &amp; QUEUE"));
        assert!(text.contains("CAIRN PROJECTS (0)"));
        assert!(text.contains("MERGE QUEUE"));
        assert!(text.contains("LIFECYCLE FINALIZERS (0 ACTIVE)"));
        assert!(text.contains("ACTIVE FLEET CLAIMS (0)"));
        assert!(text.contains("LIVE CONTROL APIS"));
        assert!(!text.contains("EGGLOG FORMAL PROOF RUNNER"));
    }

    #[test]
    fn cockpit_explicit_egglog_result_and_with_egglog_helper_render_cleanly() {
        let with_egglog = CockpitModules::default_enabled().with_egglog(true);
        assert!(with_egglog.is_enabled(CockpitModule::Egglog));
        assert!(
            !with_egglog
                .with_egglog(false)
                .is_enabled(CockpitModule::Egglog)
        );

        let page_from_result = render_html_with_modules(
            "kiln-desktop",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            12,
            2,
            None,
            Some("{\"verdict\":\"Equivalent\",\"note\":\"<ok>\"}"),
            &CockpitModules::default_enabled(),
        );
        assert_eq!(page_from_result.status, 200);
        let text = String::from_utf8(page_from_result.body).unwrap_or_default();
        assert!(text.contains("EGGLOG FORMAL PROOF RUNNER"));
        assert!(text.contains("Run Formal Proof"));
        assert!(text.contains("Equivalent"));
        assert!(text.contains("&lt;ok&gt;"));
        assert!(text.contains("LIVE CONTROL &amp; FORMAL VERIFICATION APIS"));
        assert!(text.contains("POST /api/verify/egglog"));
    }

    #[test]
    fn cockpit_slurm_and_cairn_only_subset_renders_and_escapes_xss() {
        let modules = CockpitModules::from_query(Some("modules=slurm,cairn"));
        assert!(modules.is_enabled(CockpitModule::Slurm));
        assert!(modules.is_enabled(CockpitModule::Cairn));
        assert!(!modules.is_enabled(CockpitModule::Machines));
        assert!(!modules.is_enabled(CockpitModule::MergeQueue));
        assert!(!modules.is_enabled(CockpitModule::Finalizers));
        assert!(!modules.is_enabled(CockpitModule::Claims));
        assert!(!modules.is_enabled(CockpitModule::Apis));
        assert!(!modules.is_enabled(CockpitModule::Egglog));

        let machines = serde_json::json!({
            "machines": [{ "machine": "hidden-host", "health": "available", "draining": false }]
        });
        let claims = serde_json::json!({
            "claims": [{
                "scope": { "target": { "repository": "hidden/repo" } },
                "holder": { "tool": "antigravity", "host": "hidden-host" },
                "fence": 77,
                "purpose": "hidden-claim"
            }]
        });
        let finalizers = serde_json::json!({
            "att-hidden": {
                "phase": { "phase": "finalizer_stuck" },
                "pending": ["worktree_pruned"]
            }
        });
        let slurm = serde_json::json!({
            "configured": true,
            "enabled": true,
            "cluster": "onix-fleet",
            "default_partition": "batch",
            "active_jobs": 2,
            "max_in_flight": 16,
            "partitions": [
                {
                    "name": "batch<script>alert('p')</script>",
                    "state": "UP",
                    "nodes_idle": 2,
                    "nodes_allocated": 1,
                    "nodes_total": 3,
                    "cpus_idle": 48,
                    "cpus_total": 64,
                    "gpus_idle": 1,
                    "gpus_total": 2
                }
            ],
            "jobs": [
                {
                    "external_ref": "4201",
                    "name": "train<script>alert('j')</script>",
                    "partition": "batch",
                    "state": "RUNNING",
                    "tenant": "brittonr",
                    "elapsed_secs": 3725,
                    "time_limit_minutes": 120
                }
            ]
        });
        let cairn = serde_json::json!({
            "projects": [
                {
                    "project": "kiln<script>alert('c')</script>",
                    "repository": "onixresearch/kiln",
                    "open_changes": 3,
                    "spec_count": 2,
                    "tasks_done": 5,
                    "tasks_total": 10
                },
                {
                    "project": "onix-core",
                    "repository": "onixcomputer/onix-core",
                    "mode": "dispatchable"
                }
            ],
            "changes": [
                {
                    "repository": "onixcomputer/onix-core",
                    "change_id": "slurm-rollout",
                    "archived": false,
                    "has_proposal": true,
                    "has_design": true,
                    "task_done": 2,
                    "task_total": 4
                },
                {
                    "repository": "onixcomputer/onix-core",
                    "change_id": "old-done",
                    "archived": true,
                    "has_proposal": true,
                    "task_done": 3,
                    "task_total": 3
                }
            ]
        });

        let page = render_html_with_modules(
            "kiln-desktop",
            Some(&machines),
            Some(&claims),
            None,
            None,
            Some(&finalizers),
            Some(&slurm),
            Some(&cairn),
            None,
            88,
            4,
            None,
            None,
            &modules,
        );
        assert_eq!(page.status, 200);
        let text = String::from_utf8(page.body).unwrap_or_default();

        // Only Slurm and Cairn panels rendered.
        assert!(text.contains("SLURM CLUSTER &amp; QUEUE"));
        assert!(text.contains("onix-fleet"));
        assert!(text.contains("CONFIGURED"));
        assert!(text.contains("ENABLED"));
        assert!(text.contains("ACTIVE JOBS 2/16"));
        assert!(text.contains("2 idle / 1 alloc / 3 total"));
        assert!(text.contains("48/64 idle"));
        assert!(text.contains("1/2 idle"));
        assert!(text.contains("4201"));
        assert!(text.contains("RUNNING"));
        assert!(text.contains("brittonr"));
        assert!(text.contains("01:02:05 / 02:00:00"));

        assert!(text.contains("CAIRN PROJECTS (2)"));
        assert!(text.contains("onixresearch/kiln"));
        assert!(text.contains("3 OPEN CHANGES"));
        assert!(text.contains("2 specs · 5/10 tasks (50%)"));
        assert!(text.contains("onix-core"));
        assert!(text.contains("1 OPEN CHANGE"));
        assert!(text.contains("1 spec · 2/4 tasks (50%)"));

        // Omitted modules are strictly absent.
        assert!(!text.contains("ENROLLED MACHINES"));
        assert!(!text.contains("hidden-host"));
        assert!(!text.contains("LIFECYCLE FINALIZERS"));
        assert!(!text.contains("att-hidden"));
        assert!(!text.contains("ACTIVE FLEET CLAIMS"));
        assert!(!text.contains("hidden-claim"));
        assert!(!text.contains("LIVE CONTROL APIS"));
        assert!(!text.contains("EGGLOG FORMAL PROOF RUNNER"));

        // XSS payloads strictly escaped and zero raw `<script` tags anywhere.
        assert!(!text.contains("<script"));
        assert!(text.contains("batch&lt;script&gt;alert(&#x27;p&#x27;)&lt;/script&gt;"));
        assert!(text.contains("train&lt;script&gt;alert(&#x27;j&#x27;)&lt;/script&gt;"));
        assert!(text.contains("kiln&lt;script&gt;alert(&#x27;c&#x27;)&lt;/script&gt;"));
    }

    #[test]
    fn cockpit_slurm_unconfigured_and_empty_cairn_render_cleanly() {
        let unconfigured = serde_json::json!({
            "configured": false,
            "enabled": false,
            "active_jobs": 0,
            "max_in_flight": 0,
            "partitions": [],
            "jobs": []
        });
        let slurm_html = render_slurm_section(Some(&unconfigured));
        assert!(slurm_html.contains("SLURM CLUSTER &amp; QUEUE"));
        assert!(slurm_html.contains("Slurm cluster not configured"));
        assert!(slurm_html.contains("UNCONFIGURED"));

        let slurm_none_html = render_slurm_section(None);
        assert!(slurm_none_html.contains("Slurm cluster not configured"));

        // Malformed Slurm payload does not panic.
        let slurm_malformed = serde_json::json!({
            "configured": true,
            "partitions": "not-an-array",
            "jobs": 12345
        });
        let slurm_malformed_html = render_slurm_section(Some(&slurm_malformed));
        assert!(slurm_malformed_html.contains("No Slurm partitions reported."));
        assert!(slurm_malformed_html.contains("No active or recent Slurm jobs."));

        let cairn_empty = serde_json::json!({ "projects": [] });
        let cairn_empty_html = render_cairn_section(Some(&cairn_empty));
        assert!(cairn_empty_html.contains("CAIRN PROJECTS (0)"));
        assert!(cairn_empty_html.contains("No Cairn projects reported"));

        let cairn_none_html = render_cairn_section(None);
        assert!(cairn_none_html.contains("Cairn projects telemetry unavailable."));

        // Malformed Cairn payload does not panic.
        let cairn_bad = serde_json::json!("not-an-object");
        assert!(render_cairn_section(Some(&cairn_bad)).contains("No Cairn projects reported"));
    }

    #[test]
    fn cockpit_merge_queue_only_subset_renders_rich_status_and_escapes_xss() {
        let modules = CockpitModules::from_query(Some("modules=merge_queue"));
        assert!(modules.is_enabled(CockpitModule::MergeQueue));
        assert!(!modules.is_enabled(CockpitModule::Machines));
        assert!(!modules.is_enabled(CockpitModule::Slurm));
        assert!(!modules.is_enabled(CockpitModule::Cairn));
        assert!(!modules.is_enabled(CockpitModule::Finalizers));
        assert!(!modules.is_enabled(CockpitModule::Claims));
        assert!(!modules.is_enabled(CockpitModule::Apis));
        assert!(!modules.is_enabled(CockpitModule::Egglog));

        let machines = serde_json::json!({
            "machines": [{ "machine": "hidden-host", "health": "available", "draining": false }]
        });
        let merge_train = serde_json::json!({
            "schema_version": 1,
            "repository": "onixresearch/kiln",
            "target_branch": "dev",
            "target_base_sha": "0123456789abcdef9999",
            "paused": true,
            "paused_by": "ops<script>alert('by')</script>",
            "paused_reason": "deploy<script>alert('reason')</script>",
            "paused_at_ms": 12345,
            "active_batch": {
                "batch_id": "mtb-42",
                "repository": "onixresearch/kiln",
                "target_branch": "dev",
                "base_sha": "0123456789abcdef",
                "is_bisect_probe": true,
                "conflict_iterations": 1,
                "entries": [
                    {
                        "pr_number": 99,
                        "author": "alice<script>alert('inflight')</script>",
                        "fifo_skips": 0,
                        "touched_paths": ["crates/a/<script>x</script>.rs"]
                    }
                ]
            },
            "bisect": {
                "root_batch_id": "mtb-41",
                "base_sha": "0123456789abcdef",
                "phase": { "kind": "probing_left" },
                "deferred": []
            },
            "queue": [
                {
                    "position": 1,
                    "entry": {
                        "pr_number": 101,
                        "author": "bob<script>alert('author')</script>",
                        "fifo_skips": 0,
                        "touched_paths": ["Cargo.lock", "crates/foo/src/<script>path</script>.rs", "README.md"]
                    }
                },
                {
                    "position": 2,
                    "entry": {
                        "pr_number": 102,
                        "author": "carol",
                        "fifo_skips": 3,
                        "touched_paths": ["crates/bar/src/lib.rs"]
                    }
                }
            ],
            "metrics": {
                "enqueued_total": 14,
                "landed_total": 9,
                "batch_ci_runs_total": 6,
                "conflict_aware_reorders_total": 4,
                "mechanical_autofix_total": 2,
                "logic_kickback_total": 1,
                "bisect_ejected_total": 1,
                "interacting_pair_ejected_total": 1,
                "target_drift_invalidations_total": 3
            },
            "policy": {
                "grouping_mode": "conflict_aware",
                "max_batch_size": 5,
                "max_fifo_skips": 3,
                "allowlist_rules_count": 2
            },
            "next_batch_preview": {
                "planned_prs": [101, 103],
                "skipped_prs": [
                    {
                        "pr_number": 102,
                        "overlapping_paths": ["crates/<script>overlap</script>.rs"],
                        "overlapping_prs": [101],
                        "fifo_skips": 3,
                        "is_barrier": true
                    }
                ],
                "barrier_pr": 102,
                "wait_remaining_ms": 0,
                "flush_ready": true
            },
            "recent_events": [
                { "kind": "enqueued", "pr_numbers": [90], "details": "event-1-dropped" },
                { "kind": "enqueued", "pr_numbers": [91], "details": "event-2-kept" },
                { "kind": "batch_planned", "pr_numbers": [99], "details": "event-3-kept" },
                { "kind": "paused", "actor": "ops", "details": "event-4-kept" },
                { "kind": "batch_landed", "pr_numbers": [95], "details": "event-5-kept" },
                {
                    "kind": "logic_conflict_kickback",
                    "pr_numbers": [101, 102],
                    "actor": "kiln-fleet",
                    "details": "conflict<script>alert('ev')</script>",
                    "conflicts": [{ "path": "src/<script>c</script>.rs", "line": 42 }]
                }
            ]
        });

        let page = render_html_with_modules(
            "kiln-desktop",
            Some(&machines),
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&merge_train),
            77,
            2,
            None,
            None,
            &modules,
        );
        assert_eq!(page.status, 200);
        let text = String::from_utf8(page.body).unwrap_or_default();

        // Only Merge Queue panel rendered.
        assert!(text.contains("MERGE QUEUE"));
        assert!(text.contains("onixresearch/kiln -&gt; dev @ 0123456789ab"));
        assert!(text.contains("PAUSED"));
        assert!(text.contains("CONFLICT-AWARE"));
        assert!(text.contains("BISECT: probing_left"));
        assert!(text.contains("PROBE BATCH mtb-42 (1 PRs)"));
        assert!(text.contains("NEXT BATCH PREVIEW"));
        assert!(text.contains("planned: #101, #103"));
        assert!(text.contains("BARRIER: #102"));
        assert!(text.contains("FLUSH READY"));
        assert!(text.contains("enqueued:14 · landed:9 · ci_runs:6 · reorders:4"));
        assert!(text.contains("ejected:2 · drift:3"));
        assert!(text.contains("BISECTING"));
        assert!(text.contains("#99"));
        assert!(text.contains("#101"));
        assert!(text.contains("#102"));
        assert!(
            text.contains(
                "3 (Cargo.lock, crates/foo/src/&lt;script&gt;path&lt;/script&gt;.rs, +1)"
            )
        );
        assert!(text.contains("value=\"merge_train_resume\""));
        assert!(!text.contains("value=\"merge_train_flush\""));
        assert!(text.contains("TRAIN PAUSED"));
        assert!(text.contains("value=\"merge_train_dequeue\""));
        assert!(text.contains("value=\"merge_train_move_top\""));

        // Bounded recent events: last 5 kept, 6th oldest omitted.
        assert!(text.contains("RECENT EVENTS (LAST 5)"));
        assert!(text.contains("event-2-kept"));
        assert!(text.contains("event-5-kept"));
        assert!(!text.contains("event-1-dropped"));

        // Omitted modules are strictly absent.
        assert!(!text.contains("ENROLLED MACHINES"));
        assert!(!text.contains("hidden-host"));
        assert!(!text.contains("SLURM CLUSTER &amp; QUEUE"));
        assert!(!text.contains("CAIRN PROJECTS"));
        assert!(!text.contains("LIFECYCLE FINALIZERS"));
        assert!(!text.contains("ACTIVE FLEET CLAIMS"));
        assert!(!text.contains("LIVE CONTROL APIS"));
        assert!(!text.contains("EGGLOG FORMAL PROOF RUNNER"));

        // XSS payloads strictly escaped and zero raw `<script` tags anywhere.
        assert!(!text.contains("<script"));
        assert!(text.contains("ops&lt;script&gt;alert(&#x27;by&#x27;)&lt;/script&gt;"));
        assert!(text.contains("deploy&lt;script&gt;alert(&#x27;reason&#x27;)&lt;/script&gt;"));
        assert!(text.contains("alice&lt;script&gt;alert(&#x27;inflight&#x27;)&lt;/script&gt;"));
        assert!(text.contains("bob&lt;script&gt;alert(&#x27;author&#x27;)&lt;/script&gt;"));
        assert!(text.contains("crates/&lt;script&gt;overlap&lt;/script&gt;.rs"));
        assert!(text.contains("conflict&lt;script&gt;alert(&#x27;ev&#x27;)&lt;/script&gt;"));
        assert!(text.contains("src/&lt;script&gt;c&lt;/script&gt;.rs:42"));
    }

    #[test]
    fn cockpit_merge_queue_active_strict_fifo_empty_and_malformed_render_cleanly() {
        let active_empty = serde_json::json!({
            "repository": "onixresearch/kiln",
            "target_branch": "dev",
            "target_base_sha": null,
            "paused": false,
            "active_batch": null,
            "bisect": null,
            "queue": [],
            "metrics": {},
            "policy": { "grouping_mode": "strict_fifo", "max_batch_size": 4, "max_fifo_skips": 2 },
            "recent_events": []
        });
        let html = render_merge_queue_section(Some(&active_empty));
        assert!(html.contains("MERGE QUEUE"));
        assert!(html.contains("ACTIVE"));
        assert!(html.contains("STRICT FIFO"));
        assert!(html.contains("IDLE"));
        assert!(html.contains("value=\"merge_train_pause\""));
        assert!(!html.contains("value=\"merge_train_flush\""));
        assert!(html.contains("Merge queue is empty."));
        assert!(html.contains("No recent merge train events."));

        assert!(render_merge_queue_section(None).contains("Merge train status unavailable."));
        let malformed = serde_json::json!("not-an-object");
        assert!(
            render_merge_queue_section(Some(&malformed))
                .contains("Merge train status unavailable.")
        );
    }

    #[test]
    fn cockpit_action_parser_validates_merge_train_actions_and_rejects_invalid_inputs() {
        assert_eq!(
            parse_action(b"action=merge_train_pause&reason=release+cut"),
            Ok(CockpitAction::MergeTrainPause {
                reason: Some("release cut".to_owned()),
            })
        );
        assert_eq!(
            parse_action(b"action=merge_train_pause"),
            Ok(CockpitAction::MergeTrainPause { reason: None })
        );
        assert_eq!(
            parse_action(b"action=merge_train_resume"),
            Ok(CockpitAction::MergeTrainResume)
        );
        assert_eq!(
            parse_action(b"action=merge_train_flush"),
            Ok(CockpitAction::MergeTrainFlush)
        );
        assert_eq!(
            parse_action(b"action=merge_train_dequeue&pr_number=101&reason=flaky+test"),
            Ok(CockpitAction::MergeTrainDequeue {
                pr_number: 101,
                reason: Some("flaky test".to_owned()),
            })
        );
        assert_eq!(
            parse_action(b"action=merge_train_dequeue&pr_number=42"),
            Ok(CockpitAction::MergeTrainDequeue {
                pr_number: 42,
                reason: None,
            })
        );
        assert_eq!(
            parse_action(b"action=merge_train_move_top&pr_number=102"),
            Ok(CockpitAction::MergeTrainMoveTop { pr_number: 102 })
        );

        // Negative: invalid PR numbers (0, missing, negative, non-numeric)
        for bad in [
            "action=merge_train_dequeue&pr_number=0",
            "action=merge_train_dequeue",
            "action=merge_train_dequeue&pr_number=-5",
            "action=merge_train_dequeue&pr_number=abc",
            "action=merge_train_move_top&pr_number=0",
            "action=merge_train_move_top",
            "action=merge_train_move_top&pr_number=12x",
        ] {
            assert_eq!(
                parse_action(bad.as_bytes()),
                Err("invalid_pr_number"),
                "expected invalid_pr_number for {bad:?}"
            );
        }

        // Negative: oversized reasons or control characters
        let oversized_reason = "r".repeat(MAX_MERGE_TRAIN_REASON_BYTES + 1);
        let pause_oversized = format!("action=merge_train_pause&reason={oversized_reason}");
        assert_eq!(
            parse_action(pause_oversized.as_bytes()),
            Err("invalid_merge_train_reason")
        );
        let dequeue_oversized =
            format!("action=merge_train_dequeue&pr_number=101&reason={oversized_reason}");
        assert_eq!(
            parse_action(dequeue_oversized.as_bytes()),
            Err("invalid_merge_train_reason")
        );
        assert_eq!(
            parse_action(b"action=merge_train_pause&reason=bad%0Aline"),
            Err("invalid_merge_train_reason")
        );
    }

    #[test]
    fn cockpit_action_parser_validates_cairn_sync_and_slurm_dag_launch_and_rejects_invalid() {
        assert_eq!(
            parse_action(b"action=cairn_sync_all"),
            Ok(CockpitAction::CairnSyncAll)
        );

        // Positive: default agent_kind (`omp`), no partition, dry_run omitted.
        assert_eq!(
            parse_action(b"action=slurm_launch_cairn_dag&repository=OnixResearch%2FKiln"),
            Ok(CockpitAction::SlurmLaunchCairnDag {
                repository: "onixresearch/kiln".to_owned(),
                root_change_id: None,
                agent_kind: "omp".to_owned(),
                partition: None,
                dry_run: false,
            })
        );

        // Positive: all allowlisted agent kinds, optional partition, dry_run variants.
        for (agent, dry_raw, dry_expected, partition_raw, partition_expected) in [
            ("omp", "true", true, "gpu-a100", Some("gpu-a100")),
            ("claude", "on", true, "compute_01", Some("compute_01")),
            ("codex", "1", true, "", None),
            ("agy", "false", false, "batch.1", Some("batch.1")),
        ] {
            let body = format!(
                "action=slurm_launch_cairn_dag&repository=onixresearch%2Fkiln&root_change_id=add-fast-path&agent_kind={agent}&partition={partition_raw}&dry_run={dry_raw}"
            );
            assert_eq!(
                parse_action(body.as_bytes()),
                Ok(CockpitAction::SlurmLaunchCairnDag {
                    repository: "onixresearch/kiln".to_owned(),
                    root_change_id: Some("add-fast-path".to_owned()),
                    agent_kind: agent.to_owned(),
                    partition: partition_expected.map(str::to_owned),
                    dry_run: dry_expected,
                }),
                "expected valid parse for {body:?}"
            );
        }

        // Negative: invalid root_change_id (traversal, slash, leading dot, control chars).
        for bad_cid in ["../evil", "a/b", ".hidden", "foo..bar", "bad%0Aid"] {
            let body = format!(
                "action=slurm_launch_cairn_dag&repository=onixresearch%2Fkiln&root_change_id={bad_cid}"
            );
            assert_eq!(
                parse_action(body.as_bytes()),
                Err("invalid_root_change_id"),
                "expected invalid_root_change_id for {bad_cid:?}"
            );
        }

        // Negative: invalid repository slugs (missing, traversal, multi-slash, control chars, oversized).
        let oversized_repo = format!("onixresearch/{}", "r".repeat(130));
        let oversized_repo_body =
            format!("action=slurm_launch_cairn_dag&repository={oversized_repo}&agent_kind=omp");
        for bad in [
            "action=slurm_launch_cairn_dag&agent_kind=omp",
            "action=slurm_launch_cairn_dag&repository=&agent_kind=omp",
            "action=slurm_launch_cairn_dag&repository=only-one-segment&agent_kind=omp",
            "action=slurm_launch_cairn_dag&repository=a/b/c&agent_kind=omp",
            "action=slurm_launch_cairn_dag&repository=..%2Fkiln&agent_kind=omp",
            "action=slurm_launch_cairn_dag&repository=onix%2F..&agent_kind=omp",
            "action=slurm_launch_cairn_dag&repository=onix%2Fkiln..bad&agent_kind=omp",
            "action=slurm_launch_cairn_dag&repository=onix%5Ckiln&agent_kind=omp",
            "action=slurm_launch_cairn_dag&repository=onix%2Fkiln%20space&agent_kind=omp",
            "action=slurm_launch_cairn_dag&repository=onix%2Fkiln%0Anewline&agent_kind=omp",
            oversized_repo_body.as_str(),
        ] {
            assert_eq!(
                parse_action(bad.as_bytes()),
                Err("invalid_repository"),
                "expected invalid_repository for {bad:?}"
            );
        }

        // Negative: disallowed agent kinds.
        for bad_agent in ["", "bash", "OMP", "sh", "../omp", "gpt", "claude\n"] {
            let body = format!(
                "action=slurm_launch_cairn_dag&repository=onixresearch%2Fkiln&agent_kind={bad_agent}"
            );
            assert_eq!(
                parse_action(body.as_bytes()),
                Err("invalid_agent_kind"),
                "expected invalid_agent_kind for {bad_agent:?}"
            );
        }

        // Negative: invalid Slurm partition names (traversal, leading punctuation, slash, space, oversized).
        let oversized_part = "p".repeat(MAX_SLURM_PARTITION_BYTES + 1);
        for bad_part in [
            "../gpu",
            "gpu..1",
            "-gpu",
            ".gpu",
            "gpu/a100",
            "gpu a100",
            "gpu%0Aa100",
            oversized_part.as_str(),
        ] {
            let body = format!(
                "action=slurm_launch_cairn_dag&repository=onixresearch%2Fkiln&agent_kind=omp&partition={bad_part}"
            );
            assert_eq!(
                parse_action(body.as_bytes()),
                Err("invalid_partition"),
                "expected invalid_partition for {bad_part:?}"
            );
        }

        // Negative: invalid dry_run flag.
        assert_eq!(
            parse_action(
                b"action=slurm_launch_cairn_dag&repository=onixresearch%2Fkiln&agent_kind=omp&dry_run=maybe"
            ),
            Err("invalid_dry_run_flag")
        );
    }

    #[test]
    fn cockpit_cairn_section_renders_sync_and_slurm_dag_forms_safely_escaped() {
        let cairn = serde_json::json!({
            "projects": [
                {
                    "repository": "onixresearch/kiln",
                    "name": "kiln",
                    "checkout": "/srv/kiln",
                    "mode": "dispatchable",
                    "open_changes": 2
                },
                {
                    "repository": "evil/repo\"<script>alert('xss')</script>",
                    "name": "evil",
                    "checkout": "/srv/evil",
                    "mode": "manual",
                    "open_changes": 1
                }
            ],
            "changes": [
                {
                    "repository": "onixresearch/kiln",
                    "change_id": "open-task",
                    "stage": "ready",
                    "archived": false,
                    "task_done": 1,
                    "task_total": 3,
                    "depends_on": []
                }
            ]
        });
        let slurm = serde_json::json!({
            "configured": true,
            "enabled": true,
            "default_partition": "cpu",
            "allowed_partitions": ["cpu"],
            "active_jobs": 0,
            "max_in_flight": 4
        });
        let op_cap = prove_operator_capability(true, true).ok();
        let slurm_ready = extract_slurm_readiness(Some(&slurm));
        let slurm_parts = extract_slurm_partition_names(Some(&slurm));

        let html = render_cairn_section_with_options(
            op_cap.as_ref(),
            Some(&cairn),
            slurm_ready.as_ref(),
            &slurm_parts,
            "",
        );

        // Sync All Enrolled Cairns pure-HTML form.
        assert!(html.contains("<form method=\"post\" action=\"/cockpit/action\""));
        assert!(html.contains("name=\"action\" value=\"cairn_sync_all\""));
        assert!(html.contains("Sync All Enrolled Cairns"));

        // Per-project Launch Slurm DAG form with allowlisted agent_kind options & dry_run checkbox.
        assert!(html.contains("name=\"action\" value=\"slurm_launch_cairn_dag\""));
        assert!(html.contains("name=\"repository\" value=\"onixresearch/kiln\""));
        assert!(html.contains("name=\"agent_kind\""));
        assert!(html.contains("<option value=\"omp\" selected>omp</option>"));
        assert!(html.contains("<option value=\"claude\">claude</option>"));
        assert!(html.contains("<option value=\"codex\">codex</option>"));
        assert!(html.contains("<option value=\"agy\">agy</option>"));
        assert!(html.contains("type=\"checkbox\" name=\"dry_run\" value=\"true\""));
        assert!(html.contains("Launch Slurm DAG"));
        assert!(!html.contains("Launch Slurm DAG (omp)"));

        // XSS strictly escaped in text, and invalid repository slug omits the dead launch form.
        assert!(!html.contains("<script"));
        assert!(!html.contains("onclick"));
        assert!(!html.contains("onchange"));
        assert!(!html.contains("javascript:"));
        assert!(
            html.contains("evil/repo&quot;&lt;script&gt;alert(&#x27;xss&#x27;)&lt;/script&gt;")
        );
        assert!(!html.contains("name=\"repository\" value=\"evil/"));

        // Empty/unavailable state omits both Sync All and Launch Slurm DAG forms (W10).
        let empty_html = render_cairn_section(None);
        assert!(!empty_html.contains("name=\"action\" value=\"cairn_sync_all\""));
        assert!(!empty_html.contains("slurm_launch_cairn_dag"));

        // Egglog remains off by default when rendering the full cockpit page.
        assert!(!CockpitModules::default_enabled().is_enabled(CockpitModule::Egglog));

        // All-completed open Cairn project must NEVER render a live Launch Slurm DAG form.
        let all_done = serde_json::json!({
            "projects": [{
                "name": "onix-core",
                "repository": "onixcomputer/onix-core",
                "checkout": "/srv/onix-core",
                "mode": "dispatchable",
                "open_changes": 1,
                "tasks_done": 60,
                "tasks_total": 60
            }],
            "changes": [{
                "repository": "onixcomputer/onix-core",
                "change_id": "done-only",
                "stage": "ready",
                "archived": false,
                "task_done": 60,
                "task_total": 60,
                "depends_on": []
            }]
        });
        let done_html = render_cairn_section_with_options(
            op_cap.as_ref(),
            Some(&all_done),
            slurm_ready.as_ref(),
            &slurm_parts,
            "",
        );
        assert!(
            !done_html.contains("slurm_launch_cairn_dag"),
            "all-completed project must not expose Launch Slurm DAG form:\n{done_html}"
        );
        assert!(done_html.contains("ALL TASKS DONE"), "{done_html}");
    }

    #[test]
    fn cockpit_html_is_strict_csp_compliant_with_external_css_favicon_and_clean_vocabulary() {
        let all_modules = CockpitModules::default_enabled().with_egglog(true);
        let machines = serde_json::json!({
            "machines": [{
                "machine": "aspen3",
                "health": "available",
                "draining": false,
                "pause": { "Paused": { "reason": "deploy" } }
            }]
        });
        let slurm = serde_json::json!({
            "configured": true,
            "enabled": true,
            "cluster": "onix",
            "partitions": [{ "name": "batch", "state": "UP", "nodes_total": 2 }],
            "jobs": [{ "external_ref": "1", "name": "job", "partition": "batch", "state": "RUNNING" }]
        });
        let merge_train = serde_json::json!({
            "repository": "onixresearch/kiln",
            "target_branch": "dev",
            "paused": false,
            "queue": [{ "position": 1, "entry": { "pr_number": 42, "author": "alice", "touched_paths": ["a/b.rs"] } }],
            "recent_events": [{ "kind": "batch_planned", "pr_numbers": [42] }]
        });
        let finalizers = serde_json::json!({
            "att-1": { "phase": { "phase": "finalizer_stuck" }, "pending": ["worktree_pruned"] }
        });
        let page = render_html_with_modules(
            "kiln-desktop",
            Some(&machines),
            None,
            None,
            None,
            Some(&finalizers),
            Some(&slurm),
            None,
            Some(&merge_train),
            10,
            1,
            Some("test notice"),
            Some("{\"verdict\":\"Verified\"}"),
            &all_modules,
        );
        assert_eq!(page.status, 200);
        let csp = page
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-security-policy"))
            .map(|(_, v)| v.as_str())
            .unwrap_or("");
        assert!(csp.contains("style-src 'self'"), "{csp}");
        assert!(csp.contains("script-src 'none'"), "{csp}");
        assert!(csp.contains("form-action 'self'"), "{csp}");

        let html = String::from_utf8(page.body).unwrap_or_default();
        // Zero inline <style> tags or style="..." attributes blocked by style-src 'self'.
        assert!(!html.contains("<style"), "inline <style> violates CSP");
        assert!(!html.contains("style=\""), "inline style attr violates CSP");
        assert!(!html.contains("<script"), "inline <script> violates CSP");
        // External stylesheets & favicon declared.
        assert!(html.contains("<link rel=\"icon\" type=\"image/svg+xml\" href=\"/favicon.svg\">"));
        assert!(html.contains("<link rel=\"stylesheet\" href=\"/identity.css\">"));
        assert!(html.contains("<link rel=\"stylesheet\" href=\"/cockpit.css\">"));
        // Responsive table wrappers present for horizontal overflow safety.
        assert!(html.contains("<div class=\"tbl-wrap\"><table class=\"tbl\">"));
        // Zero stale cordon/uncordon or duplicated pause/drain/pause vocabulary.
        let lower = html.to_ascii_lowercase();
        assert!(!lower.contains("cordon"), "stale cordon vocabulary in HTML");
        assert!(
            !lower.contains("pause/drain/pause"),
            "duplicated pause verb in APIs section"
        );
        assert!(
            html.contains("pause/drain/dispatch/finalizer/claim/merge-train/cairn/slurm/egglog")
        );
    }

    #[test]
    fn cockpit_full_renders_scheduling_pauses_slots_work_fairness_claim_paths_and_cairn_changes() {
        let machines = serde_json::json!({
            "machines": [{
                "machine": "aspen3",
                "health": "available",
                "draining": false,
                "slots": { "omp": { "used": 1, "capacity": 2, "free": 1 } },
                "drift": { "state": "unknown" }
            }]
        });
        let scheduling = serde_json::json!({
            "pauses": { "aspen3": { "Paused": { "reason": "deploy" } } },
            "taints": { "aspen3": [{ "key": "gpu", "effect": "NoSchedule" }] }
        });
        let slurm = serde_json::json!({
            "configured": true,
            "enabled": true,
            "cluster": "onix-fleet",
            "default_partition": "batch",
            "allowed_partitions": ["batch", "compute"],
            "partitions": [
                { "name": "batch", "state": "up", "nodes_idle": 3, "nodes_allocated": 0, "nodes_total": 3, "cpus_idle": 96, "cpus_total": 96, "gpus_idle": 0, "gpus_total": 0 }
            ],
            "jobs": []
        });
        let cairn = serde_json::json!({
            "projects": [{ "project": "kiln", "repository": "onixresearch/kiln", "checkout": "/srv/kiln", "mode": "dispatchable" }],
            "changes": [{
                "repository": "onixresearch/kiln",
                "change_id": "fix-live-cockpit",
                "stage": "ready",
                "archived": false,
                "has_proposal": true,
                "task_done": 3,
                "task_total": 5,
                "depends_on": ["base-change"]
            }]
        });
        let work = serde_json::json!({
            "ready_unclaimed": 345,
            "total_ranked": 346,
            "total_blocked": 0,
            "ranked": [{
                "priority": 50,
                "repository": "onixresearch/noble-lang",
                "title": "cairn:live-reference-lifetimes",
                "interactive": true,
                "dispatch_target": "fleet",
                "deferral_reason": "work has no exact git base commit"
            }],
            "blocked": []
        });
        let fairness = serde_json::json!({
            "total_attempt_slots": 4,
            "active_attempts": 2,
            "total_gpu_slots": 0,
            "active_gpu_slots": 0,
            "tenants": [
                { "tenant": "onixcomputer/onix-core", "active_attempts": 0, "max_active_attempts": 4, "queued_work": 105, "dominant_share_pct": 0 },
                { "tenant": "brittonr/kiln-fleet-sandbox", "active_attempts": 2, "max_active_attempts": 4, "queued_work": 1, "dominant_share_pct": 50 }
            ]
        });
        let claim_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let claims = serde_json::json!({
            "claims": [{
                "identity": claim_hex,
                "state": "open",
                "expires_ms": 9_999_999_999_u64,
                "scope": {
                    "target": { "repository": "onixresearch/kiln" },
                    "path": { "path": "crates/kiln-web-service" }
                },
                "holder": { "tool": "antigravity", "host": "britton-desktop", "session": "1f9c6db8" },
                "fence": 1970,
                "purpose": "audit web cockpit"
            }]
        });

        let data = CockpitRenderData {
            service_label: "kiln-live",
            can_mutate: true,
            observed_ms: 1_000,
            machines_json: Some(&machines),
            claims_json: Some(&claims),
            dispatch_json: Some(&serde_json::json!({ "state": "running" })),
            drift_json: None,
            scheduling_json: Some(&scheduling),
            finalizers_json: None,
            slurm_json: Some(&slurm),
            cairn_json: Some(&cairn),
            work_json: Some(&work),
            fairness_json: Some(&fairness),
            merge_train_json: None,
            head_rv: 1001,
            run_count: 0,
            notice: None,
            egglog_payload: None,
            egglog_result: None,
        };
        let custom_mods =
            CockpitModules::from_query(Some("modules=machines,slurm,cairn,work,claims"));
        let page = render_html_full(&data, &custom_mods);
        assert_eq!(page.status, 200);
        let html = String::from_utf8(page.body).unwrap_or_default();

        // Scheduling pause & taint + slots + clear drift label
        assert!(html.contains("PAUSED"), "{html}");
        assert!(html.contains("TAINTS:1"), "{html}");
        assert!(html.contains("omp: 1/2 FREE"), "{html}");
        assert!(html.contains("DRIFT:unknown"), "{html}");
        assert!(html.contains(">Resume</button>"), "{html}");

        // Slurm partition dropdown + Cairn per-change collapsible launch table
        assert!(html.contains("name=\"partition\""), "{html}");
        assert!(
            html.contains("<option value=\"compute\">compute</option>"),
            "{html}"
        );
        assert!(html.contains("fix-live-cockpit"), "{html}");
        assert!(
            html.contains("name=\"root_change_id\" value=\"fix-live-cockpit\""),
            "{html}"
        );

        // Work Queue & Fair-Share
        assert!(html.contains("WORK QUEUE &amp; FAIR-SHARE (346)"), "{html}");
        assert!(html.contains("SLOTS 2/4"), "{html}");
        assert!(
            html.contains("onixcomputer/onix-core · 0/4 · 105q"),
            "{html}"
        );
        assert!(html.contains("DEFERRED"), "{html}");
        assert!(html.contains("work has no exact git base commit"), "{html}");

        // Claims scope path + session + renew/release actions + preserved modules hidden input
        assert!(
            html.contains("onixresearch/kiln crates/kiln-web-service"),
            "{html}"
        );
        assert!(html.contains("1f9c6db8"), "{html}");
        assert!(html.contains("value=\"claim_renew\""), "{html}");
        assert!(html.contains("value=\"claim_release\""), "{html}");
        assert!(
            html.contains("name=\"modules\" value=\"machines,slurm,cairn,work,claims\""),
            "{html}"
        );

        // Parse claim actions + preserved modules (strict 64-hex BLAKE3)
        let renew_body =
            format!("action=claim_renew&identity={claim_hex}&fence=1970&modules=slurm,cairn");
        assert_eq!(
            parse_action(renew_body.as_bytes()),
            Ok(CockpitAction::ClaimRenew {
                identity: claim_hex.to_owned(),
                fence: 1970,
            })
        );
        let rel_body = format!("action=claim_release&identity={claim_hex}&fence=1970");
        assert_eq!(
            parse_action(rel_body.as_bytes()),
            Ok(CockpitAction::ClaimRelease {
                identity: claim_hex.to_owned(),
                fence: 1970,
            })
        );
        assert_eq!(
            parse_action(b"action=claim_renew&identity=abc123&fence=1970"),
            Err("invalid_claim_identity")
        );
        assert_eq!(
            parse_action(b"action=claim_renew&identity=../bad&fence=1970"),
            Err("invalid_claim_identity")
        );
        let zero_fence_body = format!("action=claim_release&identity={claim_hex}&fence=0");
        assert_eq!(
            parse_action(zero_fence_body.as_bytes()),
            Err("invalid_fence")
        );
        assert_eq!(
            parse_action_modules(b"action=cairn_sync_all&modules=slurm,cairn"),
            CockpitModules::from_query(Some("modules=slurm,cairn"))
        );
        let redir = redirect_to_cockpit_with_modules(&CockpitModules::from_query(Some(
            "modules=slurm,cairn",
        )));
        assert_eq!(
            redir.headers,
            vec![("Location", "/cockpit?modules=slurm,cairn".to_owned())]
        );
    }

    #[test]
    fn cockpit_handles_blocked_work_high_pressure_completed_cairns_and_notice_tokens() {
        let machines = serde_json::json!({
            "machines": [
                {
                    "machine": "warn-host",
                    "health": "available",
                    "draining": false,
                    "pressure": { "cpu_permille": 660, "memory_permille": 900, "overloaded": false }
                },
                {
                    "machine": "crit-host",
                    "health": "available",
                    "draining": false,
                    "pressure": { "cpu_permille": 960, "memory_permille": 500, "overloaded": false }
                }
            ]
        });
        let cairn = serde_json::json!({
            "projects": [
                { "repository": "onixresearch/empty-proj", "project": "empty-proj", "checkout": "/srv/empty", "mode": "dispatchable" },
                { "repository": "onixresearch/active-proj", "project": "active-proj", "checkout": "/srv/active", "mode": "dispatchable" }
            ],
            "changes": [
                { "repository": "onixresearch/active-proj", "change_id": "done-change", "stage": "ready", "archived": false, "task_done": 9, "task_total": 9, "depends_on": [] },
                { "repository": "onixresearch/active-proj", "change_id": "open-change", "stage": "ready", "archived": false, "task_done": 2, "task_total": 5, "depends_on": [] }
            ]
        });
        let slurm = serde_json::json!({
            "configured": true,
            "enabled": true,
            "default_partition": "cpu",
            "allowed_partitions": ["cpu"],
            "active_jobs": 0,
            "max_in_flight": 4
        });
        let work = serde_json::json!({
            "ready_unclaimed": 0,
            "total_ranked": 0,
            "total_blocked": 1,
            "ranked": [],
            "blocked": [{
                "priority": 40,
                "repository": "onixresearch/kiln",
                "title": "blocked-work-item",
                "reasons": [{"state": "missing_dependency"}]
            }]
        });

        let data = CockpitRenderData {
            service_label: "https://localhost:9443",
            can_mutate: true,
            machines_json: Some(&machines),
            slurm_json: Some(&slurm),
            cairn_json: Some(&cairn),
            work_json: Some(&work),
            notice: Some("Cairn sync complete: 1 imported"),
            ..CockpitRenderData::default()
        };
        let resp = render_html_full(&data, &CockpitModules::default_enabled());
        let html = String::from_utf8_lossy(&resp.body);

        // Pressure severity: 90% RAM -> warn, 96% CPU -> danger
        assert!(
            html.contains("<span class=\"pill warn\">CPU 66% · RAM 90%</span>"),
            "{html}"
        );
        assert!(
            html.contains("<span class=\"pill danger\">CPU 96% · RAM 50%</span>"),
            "{html}"
        );
        // 0-open-change project hides launch form; completed 9/9 change shows ALL TASKS DONE
        assert!(html.contains("No open Cairn changes to launch."), "{html}");
        assert!(html.contains("ALL TASKS DONE"), "{html}");
        assert!(html.contains("value=\"open-change\""), "{html}");
        assert!(!html.contains("value=\"done-change\""), "{html}");
        // Blocked work item renders BLOCKED (danger) with its reason, never READY
        assert!(
            html.contains("<span class=\"pill danger\">BLOCKED</span>"),
            "{html}"
        );
        assert!(html.contains("missing_dependency"), "{html}");
        // Success notice renders pill ok
        assert!(
            html.contains(
                "<div class=\"pill ok pill-banner\">Cairn sync complete: 1 imported</div>"
            ),
            "{html}"
        );

        // Notice token extraction & redirect URL composition (positive + negative)
        assert_eq!(
            extract_notice_token(Some("modules=slurm,cairn&notice=0123456789abcdef")),
            Some("0123456789abcdef")
        );
        assert_eq!(extract_notice_token(Some("notice=not-hex-token!!!")), None);
        assert_eq!(extract_notice_token(Some("notice=short")), None);
        let default_redir = redirect_to_cockpit_with_modules_and_notice(
            &CockpitModules::default_enabled(),
            Some("0123456789abcdef"),
        );
        assert_eq!(
            default_redir.headers,
            vec![("Location", "/cockpit?notice=0123456789abcdef".to_owned())]
        );
        let custom_redir = redirect_to_cockpit_with_modules_and_notice(
            &CockpitModules::from_query(Some("modules=cairn")),
            Some("0123456789abcdef"),
        );
        assert_eq!(
            custom_redir.headers,
            vec![(
                "Location",
                "/cockpit?modules=cairn&notice=0123456789abcdef".to_owned()
            )]
        );
    }

    #[test]
    fn cockpit_rejects_dot_traversal_handles_empty_unavailable_overflow_and_egglog_payload() {
        // Path traversal via `.` or `..` in machine label must be rejected!
        for bad_machine in [".", "..", ".hidden", "a..b", "../dispatch"] {
            let body = format!("action=drain&machine={bad_machine}&draining=true");
            assert_eq!(
                parse_action(body.as_bytes()),
                Err("invalid_machine"),
                "must reject machine={bad_machine}"
            );
            let pause_body = format!("action=pause&machine={bad_machine}&pause=true");
            assert_eq!(
                parse_action(pause_body.as_bytes()),
                Err("invalid_machine"),
                "must reject pause machine={bad_machine}"
            );
        }
        assert_eq!(
            parse_action(b"action=drain&machine=aspen3.local&draining=true"),
            Err("invalid_machine")
        );
        assert_eq!(
            parse_action(b"action=drain&machine=aspen3-local&draining=true"),
            Ok(CockpitAction::DrainMachine {
                machine: "aspen3-local".to_owned(),
                draining: true,
            })
        );

        // `empty_egglog_payload` renders as danger notice pill, not warn.
        assert_eq!(
            notice_pill_class("empty_egglog_payload"),
            "pill danger pill-banner"
        );

        // Empty machines/claims/cairn render explicit empty messages (never blank cards).
        let empty_machines = serde_json::json!({ "machines": [] });
        let empty_claims = serde_json::json!({ "claims": [] });
        let empty_cairn = serde_json::json!({ "projects": [], "changes": [] });
        let empty_data = CockpitRenderData {
            service_label: "kiln-empty",
            machines_json: Some(&empty_machines),
            claims_json: Some(&empty_claims),
            cairn_json: Some(&empty_cairn),
            ..CockpitRenderData::default()
        };
        let empty_html = String::from_utf8_lossy(
            &render_html_full(&empty_data, &CockpitModules::default_enabled()).body,
        )
        .into_owned();
        assert!(empty_html.contains("<meta name=\"color-scheme\" content=\"light dark\">"));
        assert!(empty_html.contains("No enrolled machines reported."));
        assert!(empty_html.contains("No active claims reported."));
        assert!(empty_html.contains("No Cairn projects reported."));

        // Unavailable (None) distinguishes unavailable from empty!
        let unavail_data = CockpitRenderData {
            service_label: "kiln-down",
            ..CockpitRenderData::default()
        };
        let unavail_html = String::from_utf8_lossy(
            &render_html_full(&unavail_data, &CockpitModules::default_enabled()).body,
        )
        .into_owned();
        assert!(unavail_html.contains("Fleet machine census unavailable."));
        assert!(unavail_html.contains("Fleet claims unavailable."));
        assert!(unavail_html.contains("Cairn projects telemetry unavailable."));

        // Work overflow shows actual displayed row count, finalizer skips unknown keys,
        // and Egglog preserves custom submitted payload (HTML-escaped).
        let work = serde_json::json!({
            "ready_unclaimed": 100,
            "total_ranked": 100,
            "total_blocked": 1,
            "ranked": [{ "priority": 10, "repository": "onixresearch/kiln", "title": "wk-1" }],
            "blocked": [{ "priority": 20, "repository": "onixresearch/kiln", "title": "wk-2" }],
        });
        let finalizers = serde_json::json!({
            "att-valid-1": {
                "phase": { "phase": "terminating" },
                "pending": ["future_unknown_key", "artifact_flushed"]
            }
        });
        let custom_payload = r#"{"mode":"workflow_equivalence","tag":"<script>x</script>"}"#;
        let rich_data = CockpitRenderData {
            service_label: "kiln-rich",
            can_mutate: true,
            work_json: Some(&work),
            finalizers_json: Some(&finalizers),
            egglog_payload: Some(custom_payload),
            egglog_result: Some("{\"verdict\":\"Verified\"}"),
            ..CockpitRenderData::default()
        };
        let rich_html = String::from_utf8_lossy(
            &render_html_full(&rich_data, &CockpitModules::default_enabled()).body,
        )
        .into_owned();
        assert!(rich_html.contains("Showing 2 of 101 work items."));
        assert!(rich_html.contains("Force Clear artifact_flushed"));
        assert!(!rich_html.contains("Force Clear future_unknown_key"));
        assert!(rich_html.contains("&lt;script&gt;x&lt;/script&gt;"));
        assert!(!rich_html.contains("<script>x</script>"));

        // Linear issue work items display cleanly with Linear identifier pill.
        let linear_work = serde_json::json!({
            "ready_unclaimed": 1,
            "total_ranked": 1,
            "total_blocked": 0,
            "ranked": [{
                "priority": 100,
                "repository": "onixresearch/kiln",
                "title": "ENG-123: Add swappable Linear intake",
                "source_kind": "linear_issue",
                "sources": [{ "kind": "linear_issue", "native_id": "ENG-123" }],
                "interactive": true,
                "dispatch_target": "fleet"
            }],
            "blocked": []
        });
        let linear_data = CockpitRenderData {
            service_label: "kiln-linear",
            work_json: Some(&linear_work),
            ..CockpitRenderData::default()
        };
        let linear_html = String::from_utf8_lossy(
            &render_html_full(&linear_data, &CockpitModules::default_enabled()).body,
        )
        .into_owned();
        assert!(linear_html.contains("ENG-123: Add swappable Linear intake"));
        assert!(linear_html.contains("Linear: ENG-123"));
    }

    #[test]
    fn cockpit_witnesses_block_all_impossible_mutations_w1_through_w11() {
        let valid_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let all_mods = CockpitModules::default_enabled().with_egglog(true);

        // W1: Role::Viewer (`can_mutate == false`) emits ZERO `<form method="post" action="/cockpit/action">` across all 9 modules!
        let machines = serde_json::json!({
            "machines": [{ "machine": "aspen3", "health": "available", "draining": false }]
        });
        let slurm = serde_json::json!({
            "configured": true,
            "enabled": true,
            "default_partition": "cpu",
            "allowed_partitions": ["cpu"],
            "partitions": [
                { "name": "cpu", "state": "UP", "nodes_total": 2 },
                { "name": "unlisted-gpu", "state": "UP", "nodes_total": 4 }
            ],
            "active_jobs": 0,
            "max_in_flight": 4,
            "jobs": []
        });
        let cairn = serde_json::json!({
            "projects": [{ "repository": "onixresearch/kiln", "project": "kiln", "checkout": "/srv/kiln", "mode": "dispatchable" }],
            "changes": [{ "repository": "onixresearch/kiln", "change_id": "open-chg", "stage": "ready", "archived": false, "task_done": 1, "task_total": 3, "depends_on": [] }]
        });
        let merge_train = serde_json::json!({
            "repository": "onixresearch/kiln",
            "target_branch": "main",
            "target_base_sha": "abcdef1234567890",
            "paused": false,
            "queue": [
                { "position": 1, "entry": { "pr_number": 10, "author": "alice", "touched_paths": [] } },
                { "position": 2, "entry": { "pr_number": 11, "author": "bob", "touched_paths": [] } }
            ]
        });
        let finalizers = serde_json::json!({
            "att-1": { "phase": { "phase": "terminating" }, "pending": ["worktree_pruned"] }
        });
        let claims = serde_json::json!({
            "claims": [{
                "identity": valid_hex,
                "state": "open",
                "expires_ms": 9_999_999_u64,
                "fence": 7,
                "holder": { "tool": "omp", "host": "aspen3" },
                "scope": { "target": { "repository": "onixresearch/kiln" } },
                "purpose": "work"
            }]
        });
        let dispatch = serde_json::json!({ "state": "running" });

        let viewer_data = CockpitRenderData {
            service_label: "kiln-viewer",
            can_mutate: false,
            observed_ms: 1_000,
            machines_json: Some(&machines),
            claims_json: Some(&claims),
            dispatch_json: Some(&dispatch),
            finalizers_json: Some(&finalizers),
            slurm_json: Some(&slurm),
            cairn_json: Some(&cairn),
            merge_train_json: Some(&merge_train),
            ..CockpitRenderData::default()
        };
        let viewer_html =
            String::from_utf8_lossy(&render_html_full(&viewer_data, &all_mods).body).into_owned();
        assert!(
            !viewer_html.contains("<form method=\"post\" action=\"/cockpit/action\""),
            "Role::Viewer must receive ZERO mutating forms:\n{viewer_html}"
        );

        // W3: `slurm.partitions` containing "unlisted-gpu" while `allowed_partitions = ["cpu"]` MUST NOT emit `<option value="unlisted-gpu">`.
        let op_data = CockpitRenderData {
            can_mutate: true,
            ..viewer_data
        };
        let op_html =
            String::from_utf8_lossy(&render_html_full(&op_data, &all_mods).body).into_owned();
        assert!(
            op_html.contains("<option value=\"cpu\">cpu</option>"),
            "{op_html}"
        );
        assert!(
            !op_html.contains("<option value=\"unlisted-gpu\">"),
            "non-allowlisted partition must not appear in select:\n{op_html}"
        );

        // W2: Slurm unconfigured, disabled, or at `max_in_flight` omits live Launch forms and renders badge.
        for bad_slurm in [
            serde_json::json!({ "configured": false, "enabled": false }),
            serde_json::json!({ "configured": true, "enabled": false, "default_partition": "cpu", "allowed_partitions": ["cpu"] }),
            serde_json::json!({ "configured": true, "enabled": true, "default_partition": "cpu", "allowed_partitions": ["cpu"], "active_jobs": 4, "max_in_flight": 4 }),
        ] {
            let d = CockpitRenderData {
                service_label: "kiln",
                can_mutate: true,
                slurm_json: Some(&bad_slurm),
                cairn_json: Some(&cairn),
                ..CockpitRenderData::default()
            };
            let h = String::from_utf8_lossy(
                &render_html_full(&d, &CockpitModules::from_query(Some("modules=cairn"))).body,
            )
            .into_owned();
            assert!(
                !h.contains("name=\"action\" value=\"slurm_launch_cairn_dag\""),
                "bad slurm state {bad_slurm} must not emit launch form:\n{h}"
            );
        }

        // W4: Project with `"checkout": null` emits block badge, no launch form.
        let no_checkout_cairn = serde_json::json!({
            "projects": [{ "repository": "onixresearch/kiln", "project": "kiln", "checkout": null, "mode": "dispatchable" }],
            "changes": [{ "repository": "onixresearch/kiln", "change_id": "open-chg", "stage": "ready", "archived": false, "task_done": 1, "task_total": 3, "depends_on": [] }]
        });
        let no_checkout_html = String::from_utf8_lossy(
            &render_html_full(
                &CockpitRenderData {
                    service_label: "kiln",
                    can_mutate: true,
                    slurm_json: Some(&slurm),
                    cairn_json: Some(&no_checkout_cairn),
                    ..CockpitRenderData::default()
                },
                &CockpitModules::from_query(Some("modules=cairn")),
            )
            .body,
        )
        .into_owned();
        assert!(
            !no_checkout_html.contains("slurm_launch_cairn_dag"),
            "{no_checkout_html}"
        );
        assert!(
            no_checkout_html.contains("NO CHECKOUT"),
            "{no_checkout_html}"
        );

        // W5: Merge train paused / active_batch / missing target_base_sha / empty queue each omit `merge_train_flush`.
        for mt in [
            serde_json::json!({ "repository": "onixresearch/kiln", "target_branch": "main", "target_base_sha": "abc", "paused": true, "queue": [{ "position": 1, "entry": { "pr_number": 1, "author": "a" } }] }),
            serde_json::json!({ "repository": "onixresearch/kiln", "target_branch": "main", "target_base_sha": "abc", "paused": false, "active_batch": { "batch_id": "b1", "entries": [{ "pr_number": 2, "author": "a" }] }, "queue": [{ "position": 1, "entry": { "pr_number": 1, "author": "a" } }] }),
            serde_json::json!({ "repository": "onixresearch/kiln", "target_branch": "main", "target_base_sha": null, "paused": false, "queue": [{ "position": 1, "entry": { "pr_number": 1, "author": "a" } }] }),
            serde_json::json!({ "repository": "onixresearch/kiln", "target_branch": "main", "target_base_sha": "abc", "paused": false, "queue": [] }),
        ] {
            let h = render_merge_queue_section(Some(&mt));
            assert!(
                !h.contains("name=\"action\" value=\"merge_train_flush\""),
                "blocked merge train {mt} must not emit merge_train_flush:\n{h}"
            );
        }

        // W6: Finalizer with `phase: "running"` omits `finalizer_force_clear`; `terminating` and `finalizer_stuck` render it.
        let fin_phases = serde_json::json!({
            "att-run": { "phase": { "phase": "running" }, "pending": ["worktree_pruned"] },
            "att-term": { "phase": { "phase": "terminating" }, "pending": ["claim_released"] },
            "att-stuck": { "phase": { "phase": "finalizer_stuck" }, "pending": ["guest_stopped"] }
        });
        let fin_html = String::from_utf8_lossy(
            &render_html_full(
                &CockpitRenderData {
                    service_label: "kiln",
                    can_mutate: true,
                    finalizers_json: Some(&fin_phases),
                    ..CockpitRenderData::default()
                },
                &CockpitModules::from_query(Some("modules=finalizers")),
            )
            .body,
        )
        .into_owned();
        assert!(!fin_html.contains("value=\"att-run\""), "{fin_html}");
        assert!(fin_html.contains("NOT TERMINATING"), "{fin_html}");
        assert!(fin_html.contains("value=\"att-term\""), "{fin_html}");
        assert!(fin_html.contains("value=\"att-stuck\""), "{fin_html}");

        // W7 & W8 & W11: Paused degraded machine omits Resume; disruption-budget-saturated machine omits Pause; missing machine omits both.
        let m_cases = serde_json::json!({
            "machines": [
                { "machine": "deg-host", "health": "available", "draining": false, "drift": { "state": "degraded" }, "pause": { "Paused": { "reason": "drift" } } },
                { "machine": "budget-host", "health": "available", "draining": false },
                { "health": "available", "draining": false }
            ]
        });
        let sched_cases = serde_json::json!({
            "pauses": { "deg-host": { "Paused": { "reason": "drift" } } },
            "disruption_budgets": [{ "name": "core", "hosts": ["deg-host", "budget-host"], "max_unavailable": 1 }]
        });
        let m_html = String::from_utf8_lossy(
            &render_html_full(
                &CockpitRenderData {
                    service_label: "kiln",
                    can_mutate: true,
                    machines_json: Some(&m_cases),
                    scheduling_json: Some(&sched_cases),
                    ..CockpitRenderData::default()
                },
                &CockpitModules::from_query(Some("modules=machines")),
            )
            .body,
        )
        .into_owned();
        assert!(
            !m_html.contains(">Resume</button>"),
            "degraded host must not show Resume:\n{m_html}"
        );
        assert!(
            !m_html.contains(">Pause</button>"),
            "budget-saturated host must not show Pause:\n{m_html}"
        );
        assert!(m_html.contains("BUDGET FULL"), "{m_html}");
        assert!(
            !m_html.contains("value=\"unknown\""),
            "missing machine must not emit unknown form:\n{m_html}"
        );

        // W9: Non-hex, non-open, and expired claims omit `claim_renew` (and non-hex/non-open omit `claim_release`).
        let c_cases = serde_json::json!({
            "claims": [
                { "identity": "short-non-hex", "state": "open", "expires_ms": 9_000, "fence": 1, "holder": { "tool": "a", "host": "h" }, "scope": { "target": { "machine": "h" } } },
                { "identity": valid_hex, "state": { "released": { "at_ms": 500, "note": "done" } }, "expires_ms": 9_000, "fence": 2, "holder": { "tool": "a", "host": "h" }, "scope": { "target": { "machine": "h" } } },
                { "identity": valid_hex, "state": "open", "expires_ms": 500, "fence": 3, "holder": { "tool": "a", "host": "h" }, "scope": { "target": { "machine": "h" } } }
            ]
        });
        let c_html = String::from_utf8_lossy(
            &render_html_full(
                &CockpitRenderData {
                    service_label: "kiln",
                    can_mutate: true,
                    observed_ms: 1_000,
                    claims_json: Some(&c_cases),
                    ..CockpitRenderData::default()
                },
                &CockpitModules::from_query(Some("modules=claims")),
            )
            .body,
        )
        .into_owned();
        assert!(
            !c_html.contains("value=\"claim_renew\""),
            "invalid/closed/expired claims must not emit claim_renew:\n{c_html}"
        );
        assert!(!c_html.contains("value=\"short-non-hex\""), "{c_html}");
        assert!(c_html.contains("EXPIRED"), "{c_html}");

        // W10: Unavailable `dispatch_json: None` omits `dispatch_pause`.
        let no_dispatch_html = String::from_utf8_lossy(
            &render_html_full(
                &CockpitRenderData {
                    service_label: "kiln",
                    can_mutate: true,
                    dispatch_json: None,
                    ..CockpitRenderData::default()
                },
                &CockpitModules::from_query(Some("modules=machines")),
            )
            .body,
        )
        .into_owned();
        assert!(
            !no_dispatch_html.contains("value=\"dispatch_pause\""),
            "{no_dispatch_html}"
        );
        assert!(
            no_dispatch_html.contains("DISPATCH UNKNOWN"),
            "{no_dispatch_html}"
        );
    }
}
