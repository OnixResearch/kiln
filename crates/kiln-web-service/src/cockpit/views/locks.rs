pub(in crate::cockpit) fn render_finalizers_section(
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    finalizers_json: Option<&serde_json::Value>,
    hidden_modules_input: &str,
) -> String {
    let mut finalizers_html = String::new();
    let mut active_finalizer_count = 0usize;
    if let Some(map) = finalizers_json.and_then(serde_json::Value::as_object) {
        for (attempt_id, state) in map {
            let phase = state
                .pointer("/phase/phase")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            if phase == "terminal" {
                continue;
            }
            active_finalizer_count += 1;
            finalizers_html.push_str(&render_finalizer_row(
                op_cap,
                attempt_id,
                phase,
                state,
                hidden_modules_input,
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

fn render_finalizer_row(
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    attempt_id: &str,
    phase: &str,
    state: &serde_json::Value,
    hidden_modules_input: &str,
) -> String {
    let phase_cls = if phase == "finalizer_stuck" {
        "pill danger"
    } else {
        "pill warn"
    };
    let pending_keys: Vec<&str> = state
        .get("pending")
        .and_then(serde_json::Value::as_array)
        .map(|arr| arr.iter().filter_map(serde_json::Value::as_str).collect())
        .unwrap_or_default();
    let err_note = state
        .pointer("/phase/last_error")
        .and_then(serde_json::Value::as_str)
        .map(|e| format!(" · {}", crate::cockpit::core::util::escape_html(e)))
        .unwrap_or_default();
    let escaped_attempt = crate::cockpit::core::util::escape_html(attempt_id);
    let force_form = render_finalizer_action(
        op_cap,
        attempt_id,
        phase,
        &pending_keys,
        hidden_modules_input,
    );
    format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><strong class=\"mono\">{escaped_attempt}</strong><span class=\"{phase_cls}\">{}</span></div><div class=\"muted mono\">pending: {}{err_note}</div></div><div class=\"actions\">{force_form}</div></div>",
        crate::cockpit::core::util::escape_html(phase),
        crate::cockpit::core::util::escape_html(&pending_keys.join(", ")),
    )
}

fn render_finalizer_action(
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    attempt_id: &str,
    phase: &str,
    pending_keys: &[&str],
    hidden_modules_input: &str,
) -> String {
    let Some(cap) = op_cap else {
        return String::new();
    };
    if !crate::cockpit::core::util::valid_attempt_id(attempt_id) {
        return String::new();
    }
    let Some(first_key) = pending_keys
        .iter()
        .copied()
        .find(|k| crate::cockpit::core::util::is_valid_finalizer_key(k))
    else {
        return String::new();
    };
    let web_auth = kiln_core::fleet::action_witnesses::CallerAuthContext::peer_operator(
        "web-operator",
        "web-service",
    );
    match kiln_core::fleet::action_witnesses::prove_finalizer_force_clear(
        &web_auth,
        &kiln_core::fleet::action_witnesses::FinalizerForceClearInput {
            attempt_id,
            phase,
            pending: pending_keys,
            key: first_key,
            reason: "operator reason",
        },
    ) {
        Ok(witness) => crate::cockpit::controls::tickets::render_finalizer_force_clear_form(
            cap,
            &witness,
            first_key,
            hidden_modules_input,
        ),
        Err(block) => crate::cockpit::controls::buttons::render_action_block_badge(&block),
    }
}

fn format_claim_scope(c: &serde_json::Value) -> String {
    let target = c
        .pointer("/scope/target/repository")
        .or_else(|| c.pointer("/scope/target/machine"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("scope");
    let path = c
        .pointer("/scope/path/path")
        .or_else(|| c.pointer("/scope/path"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match path {
        Some("whole") => format!("{target} ."),
        Some(p) => format!("{target} {p}"),
        None => target.to_owned(),
    }
}

fn claim_json_is_open(c: &serde_json::Value) -> bool {
    match c.get("state") {
        None | Some(serde_json::Value::Null) => true,
        Some(serde_json::Value::String(s)) => s.eq_ignore_ascii_case("open"),
        Some(serde_json::Value::Object(map)) => {
            map.contains_key("open") || map.contains_key("Open")
        }
        Some(
            serde_json::Value::Bool(_) | serde_json::Value::Number(_) | serde_json::Value::Array(_),
        ) => false,
    }
}

pub(in crate::cockpit) fn render_claims_section(
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    claims: Option<&[serde_json::Value]>,
    observed_ms: u64,
    hidden_modules_input: &str,
) -> String {
    let limit = crate::cockpit::core::constants::MAX_DISPLAYED_CLAIMS;
    let claim_count = claims.map_or(0, <[serde_json::Value]>::len);
    let mut claims_html = String::new();
    if let Some(rows) = claims {
        for c in rows.iter().take(limit) {
            claims_html.push_str(&render_claim_row(
                op_cap,
                c,
                observed_ms,
                hidden_modules_input,
            ));
        }
    }
    if claim_count > limit {
        claims_html.push_str(&format!(
            "<div class=\"muted mono\">Showing {limit} of {claim_count} active claims.</div>"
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

fn render_claim_row(
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    c: &serde_json::Value,
    observed_ms: u64,
    hidden_modules_input: &str,
) -> String {
    let scope = format_claim_scope(c);
    let tool = c
        .pointer("/holder/tool")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("agent");
    let host = c
        .pointer("/holder/host")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("host");
    let session_note = c
        .pointer("/holder/session")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| format!(" · {}", crate::cockpit::core::util::escape_html(s)))
        .unwrap_or_default();
    let fence = c
        .get("fence")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let purpose = c
        .get("purpose")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let actions_html = render_claim_actions(op_cap, c, fence, observed_ms, hidden_modules_input);
    format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><strong class=\"mono\">{}</strong><span class=\"muted mono\">{}@{}{session_note} · fence {}</span></div><div class=\"muted\">{}</div></div>{actions_html}</div>",
        crate::cockpit::core::util::escape_html(&scope),
        crate::cockpit::core::util::escape_html(tool),
        crate::cockpit::core::util::escape_html(host),
        fence,
        crate::cockpit::core::util::escape_html(purpose),
    )
}

fn render_claim_actions(
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    c: &serde_json::Value,
    fence: u64,
    observed_ms: u64,
    hidden_modules_input: &str,
) -> String {
    let Some(cap) = op_cap else {
        return String::new();
    };
    let web_auth = kiln_core::fleet::action_witnesses::CallerAuthContext::peer_operator(
        "web-operator",
        "web-service",
    );
    let identity = c
        .get("identity")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let is_open = claim_json_is_open(c);
    let expires_ms = c.get("expires_ms").and_then(serde_json::Value::as_u64);
    let renew_html = match kiln_core::fleet::action_witnesses::prove_claim_renew(
        &web_auth,
        &kiln_core::fleet::action_witnesses::ClaimRenewInput {
            identity,
            fence,
            is_open,
            expires_ms,
            now_ms: observed_ms,
            holder_host: None,
        },
    ) {
        Ok(w) => crate::cockpit::controls::tickets::render_claim_renew_form(
            cap,
            &w,
            hidden_modules_input,
        ),
        Err(kiln_core::fleet::action_witnesses::ActionBlock::ClaimExpired) => {
            crate::cockpit::controls::buttons::render_action_block_badge(
                &kiln_core::fleet::action_witnesses::ActionBlock::ClaimExpired,
            )
        }
        Err(_) => String::new(),
    };
    let release_html = match kiln_core::fleet::action_witnesses::prove_claim_release(
        &web_auth, identity, fence, is_open, None,
    ) {
        Ok(w) => crate::cockpit::controls::tickets::render_claim_release_form(
            cap,
            &w,
            hidden_modules_input,
        ),
        Err(_) => String::new(),
    };
    if renew_html.is_empty() && release_html.is_empty() {
        String::new()
    } else {
        format!("<div class=\"actions\">{renew_html}{release_html}</div>")
    }
}
