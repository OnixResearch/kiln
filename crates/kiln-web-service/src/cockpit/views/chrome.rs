pub(super) fn render_module_bar(modules: &crate::cockpit::core::layout::CockpitModules) -> String {
    let mut links = String::new();
    for module in crate::cockpit::core::tabs::CockpitModule::ALL {
        let is_enabled = modules.is_enabled(module);
        let href = modules.with_module(module, !is_enabled).to_href();
        let (cls, prefix) = if is_enabled {
            ("btn mod-on", "")
        } else {
            ("btn mod-off", "+ ")
        };
        links.push_str(&format!(
            "<a class=\"{cls}\" href=\"{href}\">{prefix}{}</a>",
            module.label(),
        ));
    }
    if *modules != crate::cockpit::core::layout::CockpitModules::default_enabled() {
        let route = crate::cockpit::core::constants::ROUTE;
        links.push_str(&format!("<a class=\"btn\" href=\"{route}\">Default</a>"));
    }
    format!(
        "<nav class=\"modbar\" aria-label=\"Cockpit modules\"><span class=\"muted mono\">MODULES:</span>{links}</nav>"
    )
}

pub(super) fn render_egglog_section(
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    egglog_payload: Option<&str>,
    egglog_result: Option<&str>,
    hidden_modules_input: &str,
) -> String {
    let payload_value = egglog_payload
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(crate::cockpit::core::constants::DEFAULT_EGGLOG_SAMPLE);
    let egglog_output_html = egglog_result
        .map(|res| {
            format!(
                "<pre class=\"proof-out\">{}</pre>",
                crate::cockpit::core::util::escape_html(res),
            )
        })
        .unwrap_or_default();
    let form_html = match op_cap {
        Some(cap) => crate::cockpit::controls::tickets::render_egglog_verify_form(
            cap,
            payload_value,
            hidden_modules_input,
        ),
        None => format!(
            "<div class=\"muted\">{}</div>",
            crate::cockpit::core::util::escape_html(
                &kiln_core::fleet::action_witnesses::ActionBlock::OperatorRoleRequired.reason(),
            ),
        ),
    };
    format!(
        "<section class=\"card\"><div class=\"card-title\">EGGLOG FORMAL PROOF RUNNER (WORKFLOW EQUIVALENCE &amp; 4-VERSION MERGE)</div>{form_html}{egglog_output_html}</section>",
    )
}

pub(super) fn render_apis_section(is_egglog_enabled: bool) -> String {
    if is_egglog_enabled {
        "<section class=\"card\"><div class=\"card-title\">LIVE CONTROL &amp; FORMAL VERIFICATION APIS</div><div class=\"muted mono\">POST /cockpit/action (pause/drain/dispatch/finalizer/claim/merge-train/cairn/slurm/egglog) · POST /api/verify/egglog · GET /api/fleet/merge-train/status · GET /api/fleet/fairness · GET /api/fleet/watch?since=0 · GET /api/fleet/machines/drift · POST /api/cockpit/evaluate</div></section>".to_owned()
    } else {
        "<section class=\"card\"><div class=\"card-title\">LIVE CONTROL APIS</div><div class=\"muted mono\">POST /cockpit/action (pause/drain/dispatch/finalizer/claim/merge-train/cairn/slurm) · GET /api/fleet/merge-train/status · GET /api/fleet/fairness · GET /api/fleet/watch?since=0 · GET /api/fleet/machines/drift · POST /api/cockpit/evaluate</div></section>".to_owned()
    }
}
