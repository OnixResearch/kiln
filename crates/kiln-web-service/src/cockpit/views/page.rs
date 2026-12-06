/// Live Fleet Pulse & Mantle CAS `:7780` mesh telemetry injected into `/cockpit/ssr`.
#[derive(Debug, Default)]
pub struct LiveSsrTelemetry<'a> {
    pub cas_peer_health: &'a [crate::mantle::core::CasPeerHealth],
    pub pulse: Option<&'a crate::pulse::core::FleetPulseSnapshot>,
}

/// Full Steering Cockpit SSR rendering all live fleet telemetry panels
/// (machines + scheduling pauses/taints + slots, Slurm partitions/jobs, Cairn
/// projects + collapsible per-change launch tables, Work Queue + Fair-Share,
/// Merge Queue, Finalizers, Claims with path + renew/release, Egglog, and APIs).
#[must_use]
pub fn render_html_full(
    data: &crate::cockpit::core::types::RenderData<'_>,
    modules: &crate::cockpit::core::layout::CockpitModules,
) -> crate::engine::ApiResponse {
    render_html_full_with_pulse(data, modules, &LiveSsrTelemetry::default())
}

/// Full Steering Cockpit SSR enriched with live Fleet Pulse (`bots.announce`,
/// recent deploys & Lattice verdicts) and Mantle CAS `:7780` peer health.
#[must_use]
pub(crate) fn render_html_full_with_pulse(
    data: &crate::cockpit::core::types::RenderData<'_>,
    modules: &crate::cockpit::core::layout::CockpitModules,
    live: &LiveSsrTelemetry<'_>,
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
        live,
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
    live: &LiveSsrTelemetry<'_>,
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
        out.push_str(&super::mantle::render_mantle_telemetry_card_with_cas(
            data.mantle_snapshot,
            live.cas_peer_health,
            op_cap,
            hidden,
        ));
        out.push('\n');
        if let Some(pulse) = live.pulse {
            out.push_str(&super::pulse::render_swarm_feed_card(&pulse.swarm_news));
            out.push('\n');
            out.push_str(&super::pulse::render_deploys_and_lattice_card(
                &pulse.deploy_receipts,
                &pulse.lattice_runs,
            ));
            out.push('\n');
        }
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

#[cfg(test)]
mod tests {
    use super::{LiveSsrTelemetry, render_html_full_with_pulse};

    #[test]
    fn render_html_full_with_pulse_includes_cas_mesh_swarm_feed_and_deploys() {
        let mantle = kiln_ui_core::mantle_snapshot::MantleStatusSnapshot {
            schema: "kiln.mantle-status.v1".to_owned(),
            available: true,
            doctor_ok: true,
            ..kiln_ui_core::mantle_snapshot::MantleStatusSnapshot::default()
        };
        let cas_peers = vec![crate::mantle::core::CasPeerHealth {
            host: "britton-desktop".to_owned(),
            address: "100.110.43.11".to_owned(),
            cache_endpoint: "http://100.110.43.11:7780".to_owned(),
            reachable: true,
            healthy: true,
            status_code: Some(200),
            store_prefix: Some("/mantle/store".to_owned()),
            objects_count: Some(12),
            error: None,
        }];
        let pulse = crate::pulse::core::FleetPulseSnapshot {
            schema: crate::pulse::core::FLEET_PULSE_SCHEMA.to_owned(),
            observed_at_ms: 1_796_519_400_000,
            total_sessions: 3,
            cas_peers_online: 1,
            cas_peers_total: 1,
            active_agents: Vec::new(),
            hosts: Vec::new(),
            swarm_news: vec![crate::pulse::core::SwarmNewsSummary {
                article_num: 2130,
                group: "bots.announce".to_owned(),
                author: "antigravity on britton-desktop, session xyz".to_owned(),
                subject: "Pass 9 live".to_owned(),
                posted_at: "2026-12-06T01:26:52Z".to_owned(),
                snippet: String::new(),
            }],
            deploy_receipts: vec![crate::pulse::core::DeployReceiptSummary {
                schema: crate::pulse::core::DEPLOY_RECEIPT_SCHEMA.to_owned(),
                host: "britton-desktop".to_owned(),
                service: None,
                timestamp_utc: "2026-12-06T01:00:00Z".to_owned(),
                timestamp_ms: 1_796_518_800_000,
                git_commit: Some("deadbeef12345678".to_owned()),
                fence: None,
                smoke_passed: true,
                target_gen: None,
                receipt_digest: "b3:aaaa".to_owned(),
            }],
            lattice_runs: vec![crate::pulse::core::LatticeRunSummary {
                run_id: "121".to_owned(),
                workflow: "kiln-ship-mantle".to_owned(),
                verdict: "succeeded".to_owned(),
                nodes_passed: 9,
                nodes_total: 9,
                observed_at_ms: 1_796_518_800_000,
                duration_ms: Some(12_300),
                finished_at: Some("2026-12-06T01:00:12Z".to_owned()),
                active_stage: "complete".to_owned(),
                nodes: Vec::new(),
            }],
            ai_subscriptions: Vec::new(),
            compute_capacity: Vec::new(),
            offload_recommendation: None,
        };
        let data = crate::cockpit::core::types::RenderData {
            service_label: "https://kiln.blr.dev",
            mantle_snapshot: Some(&mantle),
            ..crate::cockpit::core::types::RenderData::default()
        };
        let resp = render_html_full_with_pulse(
            &data,
            &crate::cockpit::core::layout::CockpitModules::default_enabled(),
            &LiveSsrTelemetry {
                cas_peer_health: &cas_peers,
                pulse: Some(&pulse),
            },
        );
        assert_eq!(resp.status, 200);
        let html = String::from_utf8_lossy(&resp.body);
        assert!(html.contains("CAS MESH: 1/1 ONLINE"));
        assert!(html.contains("britton-desktop :7780 OK"));
        assert!(!html.contains("CACHE HIT: N/A (0/0)"));
        assert!(html.contains("LIVE SWARM FEED (bots.announce)"));
        assert!(html.contains("Pass 9 live"));
        assert!(html.contains("RECENT DEPLOYS &amp; LATTICE VERDICTS"));
        assert!(html.contains("kiln-ship-mantle"));
        assert!(html.contains("9/9 nodes"));
    }
}
