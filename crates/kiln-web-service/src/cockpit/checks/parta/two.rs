#[test]
fn default_html_includes_core_panels_and_excludes_egglog() {
    let machines = serde_json::json!({
        "machines": [{ "machine": "aspen2", "health": "available", "draining": false }]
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
        "att-9": { "phase": { "phase": "draining" }, "pending": ["claim_released"] }
    });
    let data = crate::cockpit::RenderData {
        service_label: "kiln-desktop",
        can_mutate: true,
        machines_json: Some(&machines),
        claims_json: Some(&claims),
        finalizers_json: Some(&finalizers),
        head_rv: 99,
        run_count: 5,
        ..crate::cockpit::RenderData::default()
    };
    let page =
        crate::cockpit::render_html_full(&data, &crate::cockpit::CockpitModules::default_enabled());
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
fn modules_query_renders_only_requested_panels() {
    let modules = crate::cockpit::CockpitModules::from_query(Some("modules=MACHINES,egglog"));
    assert!(modules.is_enabled(crate::cockpit::CockpitModule::Machines));
    assert!(modules.is_enabled(crate::cockpit::CockpitModule::Egglog));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Slurm));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Cairn));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::MergeQueue));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Finalizers));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Claims));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Apis));
    assert_eq!(
        crate::cockpit::CockpitModules::from_query(Some("?foo=1&modules=machines%2Cegglog&bar=2")),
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
        "att-hidden": { "phase": { "phase": "finalizer_stuck" }, "pending": ["worktree_pruned"] }
    });
    let data = crate::cockpit::RenderData {
        service_label: "kiln-desktop",
        can_mutate: true,
        machines_json: Some(&machines),
        claims_json: Some(&claims),
        finalizers_json: Some(&finalizers),
        head_rv: 7,
        run_count: 1,
        ..crate::cockpit::RenderData::default()
    };
    let page = crate::cockpit::render_html_full(&data, &modules);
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
fn modules_query_invalid_empty_and_oversized_fall_back_to_default() {
    let default = crate::cockpit::CockpitModules::default_enabled();
    assert!(default.is_enabled(crate::cockpit::CockpitModule::Machines));
    assert!(default.is_enabled(crate::cockpit::CockpitModule::Slurm));
    assert!(default.is_enabled(crate::cockpit::CockpitModule::Cairn));
    assert!(default.is_enabled(crate::cockpit::CockpitModule::MergeQueue));
    assert!(default.is_enabled(crate::cockpit::CockpitModule::Finalizers));
    assert!(default.is_enabled(crate::cockpit::CockpitModule::Claims));
    assert!(default.is_enabled(crate::cockpit::CockpitModule::Apis));
    assert!(!default.is_enabled(crate::cockpit::CockpitModule::Egglog));

    assert_eq!(crate::cockpit::CockpitModules::from_query(None), default);
    assert_eq!(
        crate::cockpit::CockpitModules::from_query(Some("")),
        default
    );
    assert_eq!(
        crate::cockpit::CockpitModules::from_query(Some("modules=")),
        default
    );
    assert_eq!(
        crate::cockpit::CockpitModules::from_query(Some("other=1")),
        default
    );
    assert_eq!(
        crate::cockpit::CockpitModules::from_query(Some("modules=invalid,unknown")),
        default
    );
    assert_eq!(
        crate::cockpit::CockpitModules::from_query(Some("?modules=invalid,unknown")),
        default
    );
    let oversized = format!(
        "modules=machines,{}",
        "a".repeat(crate::cockpit::MAX_MODULES_QUERY_BYTES)
    );
    assert_eq!(
        crate::cockpit::CockpitModules::from_query(Some(&oversized)),
        default
    );
}

#[test]
fn modules_query_mixed_and_fallback_render_default_panels() {
    let mixed = crate::cockpit::CockpitModules::from_query(Some("modules=claims,unknown"));
    assert!(mixed.is_enabled(crate::cockpit::CockpitModule::Claims));
    assert!(!mixed.is_enabled(crate::cockpit::CockpitModule::Machines));
    assert!(!mixed.is_enabled(crate::cockpit::CockpitModule::Slurm));
    assert!(!mixed.is_enabled(crate::cockpit::CockpitModule::Cairn));
    assert!(!mixed.is_enabled(crate::cockpit::CockpitModule::MergeQueue));
    assert!(!mixed.is_enabled(crate::cockpit::CockpitModule::Egglog));

    let fallback = crate::cockpit::CockpitModules::from_query(Some("modules=invalid,unknown"));
    let data = crate::cockpit::RenderData {
        service_label: "kiln-desktop",
        can_mutate: true,
        head_rv: 1,
        ..crate::cockpit::RenderData::default()
    };
    let page = crate::cockpit::render_html_full(&data, &fallback);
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
fn explicit_egglog_result_and_with_egglog_helper_render_cleanly() {
    let with_egglog = crate::cockpit::CockpitModules::default_enabled().with_egglog(true);
    assert!(with_egglog.is_enabled(crate::cockpit::CockpitModule::Egglog));
    assert!(
        !with_egglog
            .with_egglog(false)
            .is_enabled(crate::cockpit::CockpitModule::Egglog)
    );

    let data = crate::cockpit::RenderData {
        service_label: "kiln-desktop",
        can_mutate: true,
        head_rv: 12,
        run_count: 2,
        egglog_result: Some("{\"verdict\":\"Equivalent\",\"note\":\"<ok>\"}"),
        ..crate::cockpit::RenderData::default()
    };
    let page_from_result =
        crate::cockpit::render_html_full(&data, &crate::cockpit::CockpitModules::default_enabled());
    assert_eq!(page_from_result.status, 200);
    let text = String::from_utf8(page_from_result.body).unwrap_or_default();
    assert!(text.contains("EGGLOG FORMAL PROOF RUNNER"));
    assert!(text.contains("Run Formal Proof"));
    assert!(text.contains("Equivalent"));
    assert!(text.contains("&lt;ok&gt;"));
    assert!(text.contains("LIVE CONTROL &amp; FORMAL VERIFICATION APIS"));
    assert!(text.contains("POST /api/verify/egglog"));
}
