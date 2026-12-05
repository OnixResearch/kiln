/// Full Steering Cockpit SSR rendering all live fleet telemetry panels
/// (machines + scheduling pauses/taints + slots, Slurm partitions/jobs, Cairn
/// projects + collapsible per-change launch tables, Work Queue + Fair-Share,
/// Merge Queue, Finalizers, Claims with path + renew/release, Egglog, and APIs).
#[must_use]
pub fn render_html_full(
    data: &crate::cockpit::core::types::RenderData<'_>,
    modules: &crate::cockpit::core::layout::CockpitModules,
) -> crate::engine::ApiResponse {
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
                crate::cockpit::core::util::escape_html(&csv),
            )
        })
        .unwrap_or_default();
    let op_cap =
        kiln_core::fleet::action_witnesses::prove_operator_capability(data.can_mutate, true).ok();
    let (claim_count, extra_counts) = summarize_header_counts(data);
    let (dispatch_state, dispatch_pill_cls, dispatch_form) =
        render_dispatch_header(data.dispatch_json, op_cap.as_ref(), &hidden_modules_input);
    let module_bar_html = super::chrome::render_module_bar(&effective_modules);
    let notice_html = render_notice_card(data.notice);
    let sections_html = render_selected_sections(
        data,
        &effective_modules,
        op_cap.as_ref(),
        &hidden_modules_input,
    );
    let css_route = crate::cockpit::core::constants::CSS_ROUTE;
    let html = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width,initial-scale=1,viewport-fit=cover\">\n<meta name=\"color-scheme\" content=\"light dark\">\n<title>Kiln Factory Steering Cockpit</title>\n<link rel=\"icon\" type=\"image/svg+xml\" href=\"/favicon.svg\">\n<link rel=\"stylesheet\" href=\"/identity.css\">\n<link rel=\"stylesheet\" href=\"{css_route}\">\n</head>\n<body>\n<main class=\"shell\">\n<header class=\"bar kiln-rule\">\n<div class=\"bar-brand\"><span class=\"brand-mark\" aria-hidden=\"true\"></span><div class=\"bar-title\"><div class=\"kiln-label\">KILN FACTORY // STEERING COCKPIT</div><h1 class=\"title\">Kiln Factory Steering Cockpit</h1><div class=\"muted mono\">{} · RV:{} · kiln-ui-core 4-tier safety · freshness &le; {}ms · {} runs · {} claims{extra_counts}</div></div></div>\n<div class=\"actions\"><span class=\"{dispatch_pill_cls}\">DISPATCH: {}</span>{dispatch_form}<a class=\"btn mod-on\" href=\"/cockpit/\">Interactive Cockpit</a><a class=\"btn\" href=\"/fleet/swarms\">Swarms</a><a class=\"btn\" href=\"/?page=runs\">Legacy Console</a><a class=\"btn\" href=\"/api/fleet/snapshot\">Snapshot JSON</a></div>\n</header>\n{module_bar_html}\n{notice_html}{sections_html}</main>\n</body>\n</html>\n",
        crate::cockpit::core::util::escape_html(
            crate::cockpit::core::util::sanitize_service_label(data.service_label),
        ),
        data.head_rv,
        kiln_ui_core::safety::CONTROL_FRESHNESS_MS,
        data.run_count,
        claim_count,
        crate::cockpit::core::util::escape_html(dispatch_state),
    );
    crate::engine::ApiResponse {
        status: 200,
        content_type: "text/html; charset=utf-8",
        body: html.into_bytes(),
        download_name: None,
        headers: vec![(
            "Content-Security-Policy",
            crate::cockpit::core::constants::CONTENT_SECURITY_POLICY.to_owned(),
        )],
    }
}

fn summarize_header_counts(data: &crate::cockpit::core::types::RenderData<'_>) -> (usize, String) {
    let claim_count = data
        .claims_json
        .and_then(|v| v.get("claims"))
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    let work_count = data
        .work_json
        .and_then(|v| {
            v.get("total_ranked")
                .and_then(serde_json::Value::as_u64)
                .or_else(|| {
                    v.get("ranked")
                        .and_then(serde_json::Value::as_array)
                        .map(|arr| arr.len() as u64)
                })
        })
        .unwrap_or(0);
    let open_cairn_changes = data
        .cairn_json
        .and_then(|v| v.get("changes"))
        .and_then(serde_json::Value::as_array)
        .map_or(0, |arr| {
            arr.iter()
                .filter(|c| {
                    !c.get("archived")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false)
                })
                .count()
        });
    let extra_counts = match (work_count > 0, open_cairn_changes > 0) {
        (true, true) => format!(" · {work_count} work · {open_cairn_changes} cairns"),
        (true, false) => format!(" · {work_count} work"),
        (false, true) => format!(" · {open_cairn_changes} cairns"),
        (false, false) => String::new(),
    };
    (claim_count, extra_counts)
}

fn render_dispatch_header<'a>(
    dispatch_json: Option<&'a serde_json::Value>,
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    hidden_modules_input: &str,
) -> (&'a str, &'static str, String) {
    let web_auth = kiln_core::fleet::action_witnesses::CallerAuthContext::peer_operator(
        "web-operator",
        "web-service",
    );
    let dispatch_state = dispatch_json
        .and_then(|v| v.get("state"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let is_dispatch_paused = dispatch_state == "paused";
    let dispatch_pill_cls = if is_dispatch_paused {
        "pill warn"
    } else if dispatch_state == "running" {
        "pill ok"
    } else {
        "pill"
    };
    let dispatch_form = match op_cap {
        Some(cap) => match kiln_core::fleet::action_witnesses::prove_dispatch_toggle(
            &web_auth,
            dispatch_state,
            !is_dispatch_paused,
        ) {
            Ok(witness) => crate::cockpit::controls::buttons::render_dispatch_toggle_form(
                cap,
                &witness,
                hidden_modules_input,
            ),
            Err(block) => crate::cockpit::controls::buttons::render_action_block_badge(&block),
        },
        None => String::new(),
    };
    (dispatch_state, dispatch_pill_cls, dispatch_form)
}

fn render_notice_card(notice: Option<&str>) -> String {
    notice
        .map(|msg| {
            let cls = crate::cockpit::intake::banners::notice_pill_class(msg);
            format!(
                "<section class=\"card\"><div class=\"{cls}\">{}</div></section>\n",
                crate::cockpit::core::util::escape_html(msg),
            )
        })
        .unwrap_or_default()
}

fn render_selected_sections(
    data: &crate::cockpit::core::types::RenderData<'_>,
    modules: &crate::cockpit::core::layout::CockpitModules,
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    hidden: &str,
) -> String {
    let machines = data
        .machines_json
        .and_then(|v| v.get("machines"))
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice);
    let claims = data
        .claims_json
        .and_then(|v| v.get("claims"))
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice);
    let active_agents_by_host = super::agents::count_active_agents_by_host(claims);
    let slurm_readiness = super::batchfmt::extract_slurm_readiness(data.slurm_json);
    let slurm_partitions = super::batchfmt::extract_slurm_partition_names(data.slurm_json);
    let mut out = String::new();
    if modules.is_enabled(crate::cockpit::core::tabs::CockpitModule::Claims) {
        out.push_str(&super::agents::render_active_agents_section(claims));
        out.push('\n');
    }
    if modules.is_enabled(crate::cockpit::core::tabs::CockpitModule::Machines) {
        out.push_str(&super::nodes::cards::render_machines_section(
            op_cap,
            machines,
            data.drift_json,
            data.scheduling_json,
            &active_agents_by_host,
            hidden,
        ));
        out.push('\n');
        out.push_str(&super::mantle::render_mantle_telemetry_card_with_controls(
            data.mantle_snapshot,
            op_cap,
            hidden,
        ));
        out.push('\n');
    }
    if modules.is_enabled(crate::cockpit::core::tabs::CockpitModule::Slurm) {
        out.push_str(&super::batch::render_slurm_section(data.slurm_json));
        out.push('\n');
    }
    if modules.is_enabled(crate::cockpit::core::tabs::CockpitModule::Cairn) {
        out.push_str(
            &crate::cockpit::specs::board::render_cairn_section_with_options(
                op_cap,
                data.cairn_json,
                slurm_readiness.as_ref(),
                &slurm_partitions,
                hidden,
            ),
        );
        out.push('\n');
    }
    if modules.is_enabled(crate::cockpit::core::tabs::CockpitModule::Work) {
        out.push_str(&super::backlog::quota::render_work_section(
            data.work_json,
            data.fairness_json,
        ));
        out.push('\n');
    }
    out.push_str(&render_tail_sections(data, modules, op_cap, hidden));
    out
}

fn render_tail_sections(
    data: &crate::cockpit::core::types::RenderData<'_>,
    modules: &crate::cockpit::core::layout::CockpitModules,
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    hidden: &str,
) -> String {
    let mut out = String::new();
    let claims = data
        .claims_json
        .and_then(|v| v.get("claims"))
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice);
    if modules.is_enabled(crate::cockpit::core::tabs::CockpitModule::MergeQueue) {
        out.push_str(
            &crate::cockpit::landing::card::render_merge_queue_section_with_hidden(
                op_cap,
                data.merge_train_json,
                hidden,
            ),
        );
        out.push('\n');
    }
    if modules.is_enabled(crate::cockpit::core::tabs::CockpitModule::Finalizers) {
        out.push_str(&super::locks::render_finalizers_section(
            op_cap,
            data.finalizers_json,
            hidden,
        ));
        out.push('\n');
    }
    if modules.is_enabled(crate::cockpit::core::tabs::CockpitModule::Claims) {
        out.push_str(&super::locks::render_claims_section(
            op_cap,
            claims,
            data.observed_ms,
            hidden,
        ));
        out.push('\n');
    }
    if modules.is_enabled(crate::cockpit::core::tabs::CockpitModule::Egglog) {
        out.push_str(&super::chrome::render_egglog_section(
            op_cap,
            data.egglog_payload,
            data.egglog_result,
            hidden,
        ));
        out.push('\n');
    }
    if modules.is_enabled(crate::cockpit::core::tabs::CockpitModule::Apis) {
        out.push_str(&super::chrome::render_apis_section(
            modules.is_enabled(crate::cockpit::core::tabs::CockpitModule::Egglog),
        ));
        out.push('\n');
    }
    out
}
