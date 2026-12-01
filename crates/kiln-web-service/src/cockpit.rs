//! Production Kiln Factory Steering Cockpit (`/cockpit`), operator action
//! handler (`POST /cockpit/action`), and `kiln-ui-core` safety-tier evaluator
//! (`POST /api/cockpit/evaluate`).
//!
//! Zero edits to frozen `crates/kiln-web-service/src/*.js` — rendered directly
//! from Rust using Kiln's authoritative NASA-1975 `identity.css` standard,
//! pure HTML5 `<form>` operator controls (zero inline JavaScript, strict CSP
//! compliant), and backed by `kiln-ui-core::safety`.

use std::collections::BTreeMap;

use kiln_ui_core::safety::{CONTROL_FRESHNESS_MS, RunOutcome, Verb, check_run_verb};
use serde::Deserialize;
use serde_json::Value;

use crate::engine::ApiResponse;

/// HTML entrypoint for the production Steering Cockpit.
pub const ROUTE: &str = "/cockpit";
/// Operator-authenticated HTML form action route (zero inline JS).
pub const ACTION_ROUTE: &str = "/cockpit/action";
/// Authenticated `kiln-ui-core` safety evaluator endpoint.
pub const EVALUATE_ROUTE: &str = "/api/cockpit/evaluate";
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

const IDENTITY_CSS: &str = include_str!("../../kiln-dashboard/src/render/identity.css");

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
    Finalizers,
    Claims,
    Apis,
    Egglog,
}

impl CockpitModule {
    /// Canonical panel ordering for rendering and pure-HTML toggle links.
    pub const ALL: [Self; 7] = [
        Self::Machines,
        Self::Slurm,
        Self::Cairn,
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
    /// Default cockpit layout: Machines, Slurm, Cairn, Finalizers, Claims, and
    /// APIs enabled; Egglog Formal Proof Runner disabled by default.
    #[must_use]
    pub const fn default_enabled() -> Self {
        Self {
            machines: true,
            slurm: true,
            cairn: true,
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
            || self.finalizers
            || self.claims
            || self.apis
            || self.egglog)
    }

    fn to_href(self) -> String {
        if self == Self::default_enabled() || self.is_empty() {
            return ROUTE.to_owned();
        }
        let mut names = Vec::with_capacity(CockpitModule::ALL.len());
        for module in CockpitModule::ALL {
            if self.is_enabled(module) {
                names.push(module.as_str());
            }
        }
        format!("{ROUTE}?modules={}", names.join(","))
    }
}

/// Parsed operator action submitted via `POST /cockpit/action`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CockpitAction {
    DrainMachine {
        machine: String,
        draining: bool,
    },
    CordonMachine {
        machine: String,
        cordon: bool,
    },
    FinalizerForceClear {
        attempt: String,
        key: String,
        reason: String,
    },
    DispatchPause,
    DispatchResume,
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
        "cordon" => {
            let machine = fields.get("machine").map(String::as_str).unwrap_or("");
            if !valid_machine_label(machine) {
                return Err("invalid_machine");
            }
            let cordon = match fields.get("cordon").map(String::as_str) {
                Some("true") => true,
                Some("false") => false,
                _ => return Err("invalid_cordon_flag"),
            };
            Ok(CockpitAction::CordonMachine {
                machine: machine.to_owned(),
                cordon,
            })
        }
        "finalizer_force_clear" => {
            let attempt = fields.get("attempt").map(String::as_str).unwrap_or("");
            if attempt.is_empty()
                || attempt.len() > 128
                || !attempt
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return Err("invalid_attempt");
            }
            let key = fields.get("key").map(String::as_str).unwrap_or("");
            if !matches!(
                key,
                "worktree_pruned"
                    | "claim_released"
                    | "herdr_pane_closed"
                    | "guest_stopped"
                    | "artifact_flushed"
            ) {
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
        "dispatch_pause" => Ok(CockpitAction::DispatchPause),
        "dispatch_resume" => Ok(CockpitAction::DispatchResume),
        "egglog_verify" => {
            let payload = fields.get("payload").cloned().unwrap_or_default();
            if payload.trim().is_empty() {
                return Err("empty_egglog_payload");
            }
            Ok(CockpitAction::EgglogVerify { payload })
        }
        _ => Err("unknown_action"),
    }
}

/// Build a `303 See Other` redirect back to `/cockpit`.
#[must_use]
pub fn redirect_to_cockpit() -> ApiResponse {
    ApiResponse {
        status: 303,
        content_type: "text/plain; charset=utf-8",
        body: b"redirecting to /cockpit\n".to_vec(),
        download_name: None,
        headers: vec![("Location", ROUTE.to_owned())],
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

/// Full Steering Cockpit SSR including live machine drift, cordons/taints,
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
        head_rv,
        run_count,
        notice,
        egglog_result,
        &CockpitModules::default_enabled(),
    )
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
    head_rv: u64,
    run_count: usize,
    notice: Option<&str>,
    egglog_result: Option<&str>,
    modules: &CockpitModules,
) -> ApiResponse {
    let effective_modules = if egglog_result.is_some() {
        modules.with_egglog(true)
    } else {
        *modules
    };
    let machines = machines_json
        .and_then(|v| v.get("machines"))
        .and_then(Value::as_array)
        .map(Vec::as_slice);
    let claims = claims_json
        .and_then(|v| v.get("claims"))
        .and_then(Value::as_array)
        .map(Vec::as_slice);
    let claim_count = claims.map_or(0, <[Value]>::len);
    let dispatch_state = dispatch_json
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
    let (dispatch_action, dispatch_btn_label) = if dispatch_paused {
        ("dispatch_resume", "Resume Dispatch")
    } else {
        ("dispatch_pause", "Pause Dispatch")
    };
    let dispatch_form = format!(
        "<form method=\"post\" action=\"{ACTION_ROUTE}\" style=\"display:inline\"><input type=\"hidden\" name=\"action\" value=\"{dispatch_action}\"><button class=\"btn\" type=\"submit\">{dispatch_btn_label}</button></form>"
    );

    let module_bar_html = render_module_bar(&effective_modules);

    let notice_html = notice
        .map(|msg| {
            format!(
                "<section class=\"card\"><div class=\"pill warn\">{}</div></section>\n",
                escape_html(msg)
            )
        })
        .unwrap_or_default();

    let mut sections_html = String::new();
    if effective_modules.is_enabled(CockpitModule::Machines) {
        sections_html.push_str(&render_machines_section(machines, drift_json));
        sections_html.push('\n');
    }
    if effective_modules.is_enabled(CockpitModule::Slurm) {
        sections_html.push_str(&render_slurm_section(slurm_json));
        sections_html.push('\n');
    }
    if effective_modules.is_enabled(CockpitModule::Cairn) {
        sections_html.push_str(&render_cairn_section(cairn_json));
        sections_html.push('\n');
    }
    if effective_modules.is_enabled(CockpitModule::Finalizers) {
        sections_html.push_str(&render_finalizers_section(finalizers_json));
        sections_html.push('\n');
    }
    if effective_modules.is_enabled(CockpitModule::Claims) {
        sections_html.push_str(&render_claims_section(claims));
        sections_html.push('\n');
    }
    if effective_modules.is_enabled(CockpitModule::Egglog) {
        sections_html.push_str(&render_egglog_section(egglog_result));
        sections_html.push('\n');
    }
    if effective_modules.is_enabled(CockpitModule::Apis) {
        sections_html.push_str(&render_apis_section(
            effective_modules.is_enabled(CockpitModule::Egglog),
        ));
        sections_html.push('\n');
    }

    let html = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n<title>Kiln Factory Steering Cockpit</title>\n<style>\n{IDENTITY_CSS}\nbody{{margin:0;padding:18px;background:var(--background);color:var(--foreground);font-family:var(--sans);}}\n.shell{{max-width:960px;margin:0 auto;display:flex;flex-direction:column;gap:14px;}}\n.bar{{display:flex;align-items:center;justify-content:space-between;gap:12px;border-bottom:2px solid var(--foreground);padding-bottom:10px;flex-wrap:wrap;}}\n.modbar{{display:flex;align-items:center;gap:6px;flex-wrap:wrap;}}\n.card{{border:1px solid var(--frame);background:var(--secondary);padding:12px;display:flex;flex-direction:column;gap:8px;}}\n.row{{display:flex;align-items:center;justify-content:space-between;gap:10px;padding:8px 0;border-top:1px solid var(--border);flex-wrap:wrap;}}\n.row:first-child{{border-top:none;}}\n.actions{{display:flex;align-items:center;gap:8px;flex-wrap:wrap;}}\n.pill{{display:inline-block;padding:2px 6px;border:1px solid var(--border-emphasis);background:var(--muted);font:600 11px/1.3 var(--mono);text-transform:uppercase;}}\n.pill.ok{{color:var(--success);background:var(--success-background);}}\n.pill.warn{{color:var(--warning);background:var(--warning-background);}}\n.pill.danger{{color:var(--danger);background:var(--danger-background);}}\n.mono{{font-family:var(--mono);font-size:12px;}}\n.muted{{color:var(--muted-foreground);font-size:12.5px;}}\ntable.tbl{{width:100%;border-collapse:collapse;font:12px/1.4 var(--mono);}}\ntable.tbl th,table.tbl td{{text-align:left;padding:5px 8px;border-top:1px solid var(--border);vertical-align:top;}}\ntable.tbl th{{color:var(--muted-foreground);font-weight:700;text-transform:uppercase;font-size:11px;border-top:none;}}\na.btn,button.btn{{display:inline-block;padding:6px 10px;border:1px solid var(--frame);background:var(--secondary);color:var(--foreground);text-decoration:none;font:600 12px/1 var(--mono);text-transform:uppercase;cursor:pointer;}}\na.btn:hover,button.btn:hover{{background:var(--muted);}}\na.btn.mod-on{{background:var(--foreground);color:var(--background);border-color:var(--foreground);}}\na.btn.mod-off{{opacity:0.75;border-style:dashed;}}\ntextarea.proof-in{{width:100%;min-height:105px;box-sizing:border-box;padding:8px;border:1px solid var(--frame);background:var(--background);color:var(--foreground);font:12px/1.4 var(--mono);}}\npre.proof-out{{margin:0;padding:10px;border:1px solid var(--border-emphasis);background:var(--background);color:var(--foreground);font:12px/1.4 var(--mono);overflow:auto;}}\n</style>\n</head>\n<body>\n<main class=\"shell\">\n<header class=\"bar\">\n<div><h1 style=\"margin:0;font-size:20px\">Kiln Factory Steering Cockpit</h1><div class=\"muted mono\">{} · RV:{} · kiln-ui-core 4-tier safety · freshness &le; {}ms · {} runs · {} claims</div></div>\n<div class=\"actions\"><span class=\"{dispatch_pill_cls}\">DISPATCH: {}</span>{dispatch_form}<a class=\"btn\" href=\"/\">Legacy Console</a><a class=\"btn\" href=\"/api/fleet/snapshot\">Snapshot JSON</a></div>\n</header>\n{module_bar_html}\n{notice_html}{sections_html}</main>\n</body>\n</html>\n",
        escape_html(service_label),
        head_rv,
        CONTROL_FRESHNESS_MS,
        run_count,
        claim_count,
        escape_html(dispatch_state),
    );

    ApiResponse {
        status: 200,
        content_type: "text/html; charset=utf-8",
        body: html.into_bytes(),
        download_name: None,
        headers: Vec::new(),
    }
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

fn render_machines_section(machines: Option<&[Value]>, drift_json: Option<&Value>) -> String {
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
                    let cls = if overloaded { "pill danger" } else { "pill ok" };
                    format!("<span class=\"{cls}\">CPU {cpu}% · RAM {mem}%{gpu}</span>")
                }
                None => "<span class=\"pill\">no pressure sample</span>".to_owned(),
            };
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
                Some(other) => format!(" <span class=\"pill\">{}</span>", escape_html(other)),
                None => String::new(),
            };
            let cordoned = m.pointer("/cordon/Cordoned").is_some();
            let cordon_badge = if cordoned {
                " <span class=\"pill warn\">CORDONED</span>"
            } else {
                ""
            };
            let taint_count = m
                .get("taints")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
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
            let next_drain = if draining { "false" } else { "true" };
            let drain_label = if draining { "Undrain" } else { "Drain" };
            let next_cordon = if cordoned { "false" } else { "true" };
            let cordon_label = if cordoned { "Uncordon" } else { "Cordon" };
            let escaped_name = escape_html(name);
            machines_html.push_str(&format!(
                "<div class=\"row\"><div><strong>{escaped_name}</strong> <span class=\"{state_cls}\">{}</span>{drift_badge}{cordon_badge}{taint_badge}{conditions_badges}</div><div class=\"actions\">{pressure_badge}<form method=\"post\" action=\"{ACTION_ROUTE}\" style=\"display:inline\"><input type=\"hidden\" name=\"action\" value=\"cordon\"><input type=\"hidden\" name=\"machine\" value=\"{escaped_name}\"><input type=\"hidden\" name=\"cordon\" value=\"{next_cordon}\"><button class=\"btn\" type=\"submit\">{cordon_label}</button></form><form method=\"post\" action=\"{ACTION_ROUTE}\" style=\"display:inline\"><input type=\"hidden\" name=\"action\" value=\"drain\"><input type=\"hidden\" name=\"machine\" value=\"{escaped_name}\"><input type=\"hidden\" name=\"draining\" value=\"{next_drain}\"><button class=\"btn\" type=\"submit\">{drain_label}</button></form></div></div>",
                escape_html(state_txt),
            ));
        }
    } else {
        machines_html.push_str("<div class=\"muted\">Fleet machine census unavailable.</div>");
    }
    format!(
        "<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">ENROLLED MACHINES, DRIFT &amp; LIVE RESOURCE PRESSURE</div>{machines_html}</section>"
    )
}

/// Render the Slurm Cluster & Queue cockpit panel (pure HTML, strict escaping,
/// zero inline JS).
#[must_use]
pub fn render_slurm_section(slurm_json: Option<&Value>) -> String {
    let Some(slurm) = slurm_json.and_then(Value::as_object) else {
        return "<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">SLURM CLUSTER &amp; QUEUE</div><div class=\"muted\">Slurm cluster not configured.</div></section>".to_owned();
    };
    let configured = slurm
        .get("configured")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !configured {
        return "<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">SLURM CLUSTER &amp; QUEUE</div><div class=\"row\"><div><span class=\"pill\">UNCONFIGURED</span></div></div><div class=\"muted\">Slurm cluster not configured.</div></section>".to_owned();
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
        .map(|err| format!("<div class=\"pill danger\">{}</div>", escape_html(err)))
        .unwrap_or_default();

    let mut body = format!(
        "<div class=\"row\"><div><strong>{}</strong> <span class=\"pill ok\">CONFIGURED</span> <span class=\"{enabled_cls}\">{enabled_txt}</span>{default_partition_badge}</div><div class=\"actions\">{capacity_badge}</div></div>{error_html}",
        escape_html(cluster),
    );

    if let Some(partitions) = slurm.get("partitions").and_then(Value::as_array)
        && !partitions.is_empty()
    {
        body.push_str(
            "<table class=\"tbl\"><thead><tr><th>Partition</th><th>State</th><th>Nodes</th><th>CPUs</th><th>GPUs</th></tr></thead><tbody>",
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
        body.push_str("</tbody></table>");
    } else {
        body.push_str("<div class=\"muted\">No Slurm partitions reported.</div>");
    }

    if let Some(job_rows) = jobs
        && !job_rows.is_empty()
    {
        body.push_str(
            "<table class=\"tbl\"><thead><tr><th>Job ID</th><th>Name</th><th>Partition</th><th>State</th><th>User</th><th>Elapsed / Limit</th></tr></thead><tbody>",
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
                "<tr><td>{}</td><td>{}</td><td>{}</td><td><span class=\"{jstate_cls}\">{}</span></td><td>{}</td><td>{} / {}</td></tr>",
                escape_html(&job_id),
                escape_html(jname),
                escape_html(jpart),
                escape_html(jstate),
                escape_html(juser),
                escape_html(&elapsed),
                escape_html(&limit),
            ));
        }
        body.push_str("</tbody></table>");
    } else {
        body.push_str("<div class=\"muted\">No active or recent Slurm jobs.</div>");
    }

    format!(
        "<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">SLURM CLUSTER &amp; QUEUE</div>{body}</section>"
    )
}

/// Render the Cairn Projects cockpit panel (pure HTML, strict escaping, zero
/// inline JS).
#[must_use]
pub fn render_cairn_section(cairn_json: Option<&Value>) -> String {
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

    let Some(rows) = projects.filter(|arr| !arr.is_empty()) else {
        return "<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">CAIRN PROJECTS (0)</div><div class=\"muted\">No Cairn projects reported.</div></section>".to_owned();
    };

    let project_count = rows.len();
    let mut projects_html = String::new();
    for proj in rows.iter().take(MAX_DISPLAYED_CAIRN_PROJECTS) {
        let repository = proj
            .get("repository")
            .or_else(|| proj.get("repo"))
            .and_then(Value::as_str)
            .unwrap_or("");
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

        projects_html.push_str(&format!(
            "<div class=\"row\"><div><strong>{}</strong>{repo_html}{mode_badge}</div><div class=\"actions\"><span class=\"{open_cls}\">{open_label}</span><span class=\"pill\">{}</span></div></div>",
            escape_html(name),
            escape_html(&progress_txt),
        ));
    }

    format!(
        "<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">CAIRN PROJECTS ({project_count})</div>{projects_html}</section>"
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

fn render_finalizers_section(finalizers_json: Option<&Value>) -> String {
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
            let force_form = pending_keys
                .first()
                .map(|first_key| {
                    let ek = escape_html(first_key);
                    format!(
                        "<form method=\"post\" action=\"{ACTION_ROUTE}\" style=\"display:inline\"><input type=\"hidden\" name=\"action\" value=\"finalizer_force_clear\"><input type=\"hidden\" name=\"attempt\" value=\"{escaped_attempt}\"><input type=\"hidden\" name=\"key\" value=\"{ek}\"><input type=\"text\" name=\"reason\" placeholder=\"operator reason\" style=\"padding:4px 6px;font:12px var(--mono)\" required><button class=\"btn\" type=\"submit\">Force Clear {ek}</button></form>"
                    )
                })
                .unwrap_or_default();
            finalizers_html.push_str(&format!(
                "<div class=\"row\"><div><strong class=\"mono\">{escaped_attempt}</strong> <span class=\"{phase_cls}\">{}</span><div class=\"muted mono\">pending: {}{err_note}</div></div><div class=\"actions\">{force_form}</div></div>",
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
        "<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">LIFECYCLE FINALIZERS ({active_finalizer_count} ACTIVE)</div>{finalizers_html}</section>"
    )
}

fn render_claims_section(claims: Option<&[Value]>) -> String {
    let claim_count = claims.map_or(0, <[Value]>::len);
    let mut claims_html = String::new();
    if let Some(rows) = claims {
        for c in rows.iter().take(MAX_DISPLAYED_CLAIMS) {
            let repo = c
                .pointer("/scope/target/repository")
                .or_else(|| c.pointer("/scope/target/machine"))
                .and_then(Value::as_str)
                .unwrap_or("scope");
            let tool = c
                .pointer("/holder/tool")
                .and_then(Value::as_str)
                .unwrap_or("agent");
            let host = c
                .pointer("/holder/host")
                .and_then(Value::as_str)
                .unwrap_or("host");
            let fence = c.get("fence").and_then(Value::as_u64).unwrap_or(0);
            let purpose = c.get("purpose").and_then(Value::as_str).unwrap_or("");
            claims_html.push_str(&format!(
                "<div class=\"row\"><div><strong>{}</strong> <span class=\"muted mono\">{}@{} · fence {}</span><div class=\"muted\">{}</div></div></div>",
                escape_html(repo),
                escape_html(tool),
                escape_html(host),
                fence,
                escape_html(purpose),
            ));
        }
    }
    if claims_html.is_empty() {
        claims_html.push_str("<div class=\"muted\">No active claims reported.</div>");
    }
    format!(
        "<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">ACTIVE FLEET CLAIMS ({claim_count})</div>{claims_html}</section>"
    )
}

fn render_egglog_section(egglog_result: Option<&str>) -> String {
    let egglog_output_html = egglog_result
        .map(|res| format!("<pre class=\"proof-out\">{}</pre>", escape_html(res)))
        .unwrap_or_default();
    format!(
        "<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">EGGLOG FORMAL PROOF RUNNER (WORKFLOW EQUIVALENCE &amp; 4-VERSION MERGE)</div><form method=\"post\" action=\"{ACTION_ROUTE}\" style=\"display:flex;flex-direction:column;gap:8px\"><input type=\"hidden\" name=\"action\" value=\"egglog_verify\"><textarea class=\"proof-in\" name=\"payload\">{}</textarea><div><button class=\"btn\" type=\"submit\">Run Formal Proof</button></div></form>{egglog_output_html}</section>",
        escape_html(DEFAULT_EGGLOG_SAMPLE),
    )
}

fn render_apis_section(egglog_enabled: bool) -> String {
    if egglog_enabled {
        "<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">LIVE CONTROL &amp; FORMAL VERIFICATION APIS</div><div class=\"muted mono\">POST /cockpit/action (cordon/drain/pause/finalizer/egglog) · POST /api/verify/egglog · GET /api/fleet/watch?since=0 · GET /api/fleet/machines/drift · POST /api/cockpit/evaluate</div></section>".to_owned()
    } else {
        "<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">LIVE CONTROL APIS</div><div class=\"muted mono\">POST /cockpit/action (cordon/drain/pause/finalizer) · GET /api/fleet/watch?since=0 · GET /api/fleet/machines/drift · POST /api/cockpit/evaluate</div></section>".to_owned()
    }
}

fn valid_machine_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= crate::fleet::MAX_MACHINE_LABEL_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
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
    fn cockpit_renders_drift_cordon_finalizers_and_parses_control_plane_actions() {
        assert_eq!(
            parse_action(b"action=cordon&machine=aspen3&cordon=true"),
            Ok(CockpitAction::CordonMachine {
                machine: "aspen3".to_owned(),
                cordon: true,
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
                "cordon": { "Cordoned": { "reason": "deploy", "since_ms": 1, "drain_deadline_ms": 2 } },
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
        assert!(text.contains("CORDONED"), "{text}");
        assert!(text.contains("TAINTS:1"), "{text}");
        assert!(text.contains("Uncordon"), "{text}");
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
        assert!(text.contains("LIFECYCLE FINALIZERS (1 ACTIVE)"));
        assert!(text.contains("ACTIVE FLEET CLAIMS (1)"));
        assert!(text.contains("LIVE CONTROL APIS"));
        assert!(!text.contains("EGGLOG FORMAL PROOF RUNNER"));
        assert!(!text.contains("Run Formal Proof"));
        assert!(!text.contains("FORMAL VERIFICATION APIS"));
        assert!(!text.contains("cordon/drain/pause/finalizer/egglog"));
        assert!(
            text.contains("/cockpit?modules=machines,slurm,cairn,finalizers,claims,apis,egglog")
        );
        assert!(!text.contains("<script"));
    }

    #[test]
    fn cockpit_modules_query_renders_only_requested_panels() {
        let modules = CockpitModules::from_query(Some("modules=MACHINES,egglog"));
        assert!(modules.is_enabled(CockpitModule::Machines));
        assert!(modules.is_enabled(CockpitModule::Egglog));
        assert!(!modules.is_enabled(CockpitModule::Slurm));
        assert!(!modules.is_enabled(CockpitModule::Cairn));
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
        assert!(cairn_none_html.contains("No Cairn projects reported"));

        // Malformed Cairn payload does not panic.
        let cairn_bad = serde_json::json!("not-an-object");
        assert!(render_cairn_section(Some(&cairn_bad)).contains("No Cairn projects reported"));
    }
}
