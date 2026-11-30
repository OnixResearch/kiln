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

const IDENTITY_CSS: &str = include_str!("../../kiln-dashboard/src/render/identity.css");

const DEFAULT_EGGLOG_SAMPLE: &str = r#"{
  "mode": "workflow_equivalence",
  "old": { "nodes": { "gate": { "kind": "test", "depends_on": ["fmt", "lint"] } } },
  "new": { "nodes": { "gate": { "depends_on": ["lint", "fmt", "fmt"], "kind": "test" } } }
}"#;

/// Parsed operator action submitted via `POST /cockpit/action`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CockpitAction {
    DrainMachine { machine: String, draining: bool },
    CordonMachine { machine: String, cordon: bool },
    FinalizerForceClear {
        attempt: String,
        key: String,
        reason: String,
    },
    DispatchPause,
    DispatchResume,
    EgglogVerify { payload: String },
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
            let reason = fields
                .get("reason")
                .map(|r| r.trim())
                .unwrap_or("");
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
    let machines = machines_json
        .and_then(|v| v.get("machines"))
        .and_then(Value::as_array);
    let claims = claims_json
        .and_then(|v| v.get("claims"))
        .and_then(Value::as_array);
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
                    for cond in conds.iter().take(6) {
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

    let claim_count = claims.map_or(0, Vec::len);
    let mut claims_html = String::new();
    if let Some(rows) = claims {
        for c in rows.iter().take(12) {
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
        finalizers_html.push_str("<div class=\"muted\">No pending or stuck lifecycle finalizers.</div>");
    }

    let notice_html = notice
        .map(|msg| {
            format!(
                "<section class=\"card\"><div class=\"pill warn\">{}</div></section>",
                escape_html(msg)
            )
        })
        .unwrap_or_default();

    let egglog_output_html = egglog_result
        .map(|res| format!("<pre class=\"proof-out\">{}</pre>", escape_html(res)))
        .unwrap_or_default();

    let html = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n<title>Kiln Factory Steering Cockpit</title>\n<style>\n{IDENTITY_CSS}\nbody{{margin:0;padding:18px;background:var(--background);color:var(--foreground);font-family:var(--sans);}}\n.shell{{max-width:960px;margin:0 auto;display:flex;flex-direction:column;gap:14px;}}\n.bar{{display:flex;align-items:center;justify-content:space-between;gap:12px;border-bottom:2px solid var(--foreground);padding-bottom:10px;flex-wrap:wrap;}}\n.card{{border:1px solid var(--frame);background:var(--secondary);padding:12px;display:flex;flex-direction:column;gap:8px;}}\n.row{{display:flex;align-items:center;justify-content:space-between;gap:10px;padding:8px 0;border-top:1px solid var(--border);flex-wrap:wrap;}}\n.row:first-child{{border-top:none;}}\n.actions{{display:flex;align-items:center;gap:8px;flex-wrap:wrap;}}\n.pill{{display:inline-block;padding:2px 6px;border:1px solid var(--border-emphasis);background:var(--muted);font:600 11px/1.3 var(--mono);text-transform:uppercase;}}\n.pill.ok{{color:var(--success);background:var(--success-background);}}\n.pill.warn{{color:var(--warning);background:var(--warning-background);}}\n.pill.danger{{color:var(--danger);background:var(--danger-background);}}\n.mono{{font-family:var(--mono);font-size:12px;}}\n.muted{{color:var(--muted-foreground);font-size:12.5px;}}\na.btn,button.btn{{display:inline-block;padding:6px 10px;border:1px solid var(--frame);background:var(--secondary);color:var(--foreground);text-decoration:none;font:600 12px/1 var(--mono);text-transform:uppercase;cursor:pointer;}}\na.btn:hover,button.btn:hover{{background:var(--muted);}}\ntextarea.proof-in{{width:100%;min-height:105px;box-sizing:border-box;padding:8px;border:1px solid var(--frame);background:var(--background);color:var(--foreground);font:12px/1.4 var(--mono);}}\npre.proof-out{{margin:0;padding:10px;border:1px solid var(--border-emphasis);background:var(--background);color:var(--foreground);font:12px/1.4 var(--mono);overflow:auto;}}\n</style>\n</head>\n<body>\n<main class=\"shell\">\n<header class=\"bar\">\n<div><h1 style=\"margin:0;font-size:20px\">Kiln Factory Steering Cockpit</h1><div class=\"muted mono\">{} · RV:{} · kiln-ui-core 4-tier safety · freshness &le; {}ms · {} runs · {} claims</div></div>\n<div class=\"actions\"><span class=\"{dispatch_pill_cls}\">DISPATCH: {}</span>{dispatch_form}<a class=\"btn\" href=\"/\">Legacy Console</a><a class=\"btn\" href=\"/api/fleet/snapshot\">Snapshot JSON</a></div>\n</header>\n{notice_html}\n<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">ENROLLED MACHINES, DRIFT &amp; LIVE RESOURCE PRESSURE</div>{machines_html}</section>\n<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">LIFECYCLE FINALIZERS ({active_finalizer_count} ACTIVE)</div>{finalizers_html}</section>\n<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">EGGLOG FORMAL PROOF RUNNER (WORKFLOW EQUIVALENCE &amp; 4-VERSION MERGE)</div><form method=\"post\" action=\"{ACTION_ROUTE}\" style=\"display:flex;flex-direction:column;gap:8px\"><input type=\"hidden\" name=\"action\" value=\"egglog_verify\"><textarea class=\"proof-in\" name=\"payload\">{}</textarea><div><button class=\"btn\" type=\"submit\">Run Formal Proof</button></div></form>{egglog_output_html}</section>\n<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">ACTIVE FLEET CLAIMS ({claim_count})</div>{claims_html}</section>\n<section class=\"card\"><div class=\"mono\" style=\"font-weight:700\">LIVE CONTROL &amp; FORMAL VERIFICATION APIS</div><div class=\"muted mono\">POST /cockpit/action (cordon/drain/pause/finalizer/egglog) · GET /api/fleet/watch?since=0 · GET /api/fleet/machines/drift · POST /api/cockpit/evaluate</div></section>\n</main>\n</body>\n</html>\n",
        escape_html(service_label),
        head_rv,
        CONTROL_FRESHNESS_MS,
        run_count,
        claim_count,
        escape_html(dispatch_state),
        escape_html(DEFAULT_EGGLOG_SAMPLE),
    );

    ApiResponse {
        status: 200,
        content_type: "text/html; charset=utf-8",
        body: html.into_bytes(),
        download_name: None,
        headers: Vec::new(),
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
    }
}
