const MAX_UNAVAILABLE_HOSTS: usize = 4_096;

struct MachineContext<'a> {
    op_cap: Option<&'a kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    drift_json: Option<&'a serde_json::Value>,
    scheduling_json: Option<&'a serde_json::Value>,
    budgets: &'a [kiln_core::fleet::scheduling::FleetDisruptionBudget],
    unavailable_hosts: &'a std::collections::BTreeSet<String>,
    active_agents_by_host: &'a std::collections::BTreeMap<String, usize>,
    hidden_modules_input: &'a str,
}

fn extract_disruption_context(
    machines: Option<&[serde_json::Value]>,
    scheduling_json: Option<&serde_json::Value>,
) -> (
    Vec<kiln_core::fleet::scheduling::FleetDisruptionBudget>,
    std::collections::BTreeSet<String>,
) {
    let budgets: Vec<kiln_core::fleet::scheduling::FleetDisruptionBudget> = scheduling_json
        .and_then(|s| s.get("disruption_budgets"))
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    serde_json::from_value::<kiln_core::fleet::scheduling::FleetDisruptionBudget>(
                        item.clone(),
                    )
                    .ok()
                })
                .collect()
        })
        .unwrap_or_default();
    let mut unavailable = std::collections::BTreeSet::new();
    if let Some(pauses) = scheduling_json
        .and_then(|s| s.get("pauses"))
        .and_then(serde_json::Value::as_object)
    {
        for (host, val) in pauses {
            if unavailable.len() >= MAX_UNAVAILABLE_HOSTS {
                break;
            }
            if val.get("Paused").is_some() {
                unavailable.insert(host.clone());
            }
        }
    }
    if let Some(rows) = machines {
        for m in rows {
            if unavailable.len() >= MAX_UNAVAILABLE_HOSTS {
                break;
            }
            let Some(name) = m.get("machine").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let is_draining = m
                .get("draining")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let health = m
                .get("health")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            let is_paused = m.pointer("/pause/Paused").is_some();
            if is_paused || is_draining || health != "available" {
                unavailable.insert(name.to_owned());
            }
        }
    }
    (budgets, unavailable)
}

pub(in crate::cockpit) fn render_machines_section(
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    machines: Option<&[serde_json::Value]>,
    drift_json: Option<&serde_json::Value>,
    scheduling_json: Option<&serde_json::Value>,
    active_agents_by_host: &std::collections::BTreeMap<String, usize>,
    hidden_modules_input: &str,
) -> String {
    let (budgets, unavailable_hosts) = extract_disruption_context(machines, scheduling_json);
    let ctx = MachineContext {
        op_cap,
        drift_json,
        scheduling_json,
        budgets: &budgets,
        unavailable_hosts: &unavailable_hosts,
        active_agents_by_host,
        hidden_modules_input,
    };
    let mut machines_html = String::new();
    if let Some(rows) = machines {
        for m in rows {
            machines_html.push_str(&render_machine_row(m, &ctx));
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

fn render_machine_row(m: &serde_json::Value, ctx: &MachineContext<'_>) -> String {
    let name = m
        .get("machine")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let health = m
        .get("health")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let is_draining = m
        .get("draining")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let pressure_badge = super::pills::format_pressure_badge(m);
    let slots_badges = super::pills::format_slots_badges(m);
    let state_cls = if is_draining || health != "available" {
        "pill warn"
    } else {
        "pill ok"
    };
    let state_txt = if is_draining { "draining" } else { health };
    let drift_state = m
        .pointer("/drift/state")
        .or_else(|| {
            ctx.drift_json
                .and_then(|d| d.get(name))
                .and_then(|entry| entry.pointer("/drift/state"))
        })
        .and_then(serde_json::Value::as_str);
    let is_healthy_false_drift =
        super::pills::is_healthy_false_drift(m, ctx.drift_json, name);
    let drift_badge = super::pills::format_drift_badge(drift_state, is_healthy_false_drift);
    let active_agents_count = ctx
        .active_agents_by_host
        .get(&name.to_ascii_lowercase())
        .copied()
        .unwrap_or(0);
    let active_agents_badge = super::pills::format_active_agents_badge(active_agents_count);
    let sched_pause = ctx
        .scheduling_json
        .and_then(|s| s.get("pauses"))
        .and_then(|p| p.get(name));
    let is_paused =
        m.pointer("/pause/Paused").is_some() || sched_pause.and_then(|v| v.get("Paused")).is_some();
    let pause_badge = if is_paused {
        " <span class=\"pill warn\">PAUSED</span>"
    } else {
        ""
    };
    let taint_badge = super::pills::format_taint_badge(m, ctx.scheduling_json, name);
    let conditions_badges = super::pills::format_conditions_badges(m, ctx.drift_json, name);
    let escaped_name = crate::cockpit::core::util::escape_html(name);
    let is_degraded = drift_state == Some("degraded");
    let control_forms = render_machine_controls(name, is_paused, is_degraded, is_draining, ctx);
    format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><strong>{escaped_name}</strong><span class=\"{state_cls}\">{}</span>{drift_badge}{pause_badge}{taint_badge}{active_agents_badge}{slots_badges}{conditions_badges}</div></div><div class=\"actions\">{pressure_badge}{control_forms}</div></div>",
        crate::cockpit::core::util::escape_html(state_txt),
    )
}

fn render_machine_controls(
    name: &str,
    is_paused: bool,
    is_degraded: bool,
    is_draining: bool,
    ctx: &MachineContext<'_>,
) -> String {
    let Some(cap) = ctx.op_cap else {
        return String::new();
    };
    let web_auth = kiln_core::fleet::action_witnesses::CallerAuthContext::peer_operator(
        "web-operator",
        "web-service",
    );
    let pause_or_resume_html = if is_paused {
        match kiln_core::fleet::action_witnesses::prove_machine_resume(&web_auth, name, is_degraded)
        {
            Ok(w) => crate::cockpit::controls::buttons::render_machine_resume_form(
                cap,
                &w,
                ctx.hidden_modules_input,
            ),
            Err(kiln_core::fleet::action_witnesses::ActionBlock::InvalidMachineLabel) => {
                String::new()
            }
            Err(block) => crate::cockpit::controls::buttons::render_action_block_badge(&block),
        }
    } else {
        match kiln_core::fleet::action_witnesses::prove_machine_pause(
            &web_auth,
            name,
            ctx.budgets,
            ctx.unavailable_hosts,
        ) {
            Ok(w) => crate::cockpit::controls::buttons::render_machine_pause_form(
                cap,
                &w,
                ctx.hidden_modules_input,
            ),
            Err(kiln_core::fleet::action_witnesses::ActionBlock::InvalidMachineLabel) => {
                String::new()
            }
            Err(block) => crate::cockpit::controls::buttons::render_action_block_badge(&block),
        }
    };
    let drain_html = match kiln_core::fleet::action_witnesses::prove_machine_drain(
        &web_auth,
        name,
        !is_draining,
    ) {
        Ok(w) => crate::cockpit::controls::buttons::render_machine_drain_form(
            cap,
            &w,
            ctx.hidden_modules_input,
        ),
        Err(_) => String::new(),
    };
    format!("{pause_or_resume_html}{drain_html}")
}
