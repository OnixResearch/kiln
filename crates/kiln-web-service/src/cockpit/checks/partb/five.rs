const CLAIM_HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[test]
fn extracts_notice_tokens_and_composes_redirect_urls() {
    assert_eq!(
        crate::cockpit::extract_notice_token(Some("modules=slurm,cairn&notice=0123456789abcdef")),
        Some("0123456789abcdef")
    );
    assert_eq!(
        crate::cockpit::extract_notice_token(Some("notice=not-hex-token!!!")),
        None
    );
    assert_eq!(
        crate::cockpit::extract_notice_token(Some("notice=short")),
        None
    );
    let default_redir = crate::cockpit::redirect_to_cockpit_with_modules_and_notice(
        &crate::cockpit::CockpitModules::default_enabled(),
        Some("0123456789abcdef"),
    );
    assert_eq!(
        default_redir.headers,
        vec![("Location", "/cockpit?notice=0123456789abcdef".to_owned())]
    );
    let custom_redir = crate::cockpit::redirect_to_cockpit_with_modules_and_notice(
        &crate::cockpit::CockpitModules::from_query(Some("modules=cairn")),
        Some("0123456789abcdef"),
    );
    assert_eq!(
        custom_redir.headers,
        vec![(
            "Location",
            "/cockpit?modules=cairn&notice=0123456789abcdef".to_owned(),
        )]
    );
}

#[test]
fn renders_linear_issue_work_item_pill() {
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
    let linear_data = crate::cockpit::RenderData {
        service_label: "kiln-linear",
        work_json: Some(&linear_work),
        ..crate::cockpit::RenderData::default()
    };
    let linear_html = String::from_utf8_lossy(
        &crate::cockpit::render_html_full(
            &linear_data,
            &crate::cockpit::CockpitModules::default_enabled(),
        )
        .body,
    )
    .into_owned();
    assert!(linear_html.contains("ENG-123: Add swappable Linear intake"));
    assert!(linear_html.contains("Linear: ENG-123"));
}

#[test]
fn witnesses_w5_and_w6_block_merge_train_flush_and_running_finalizers() {
    for mt in [
        serde_json::json!({ "repository": "onixresearch/kiln", "target_branch": "main", "target_base_sha": "abc", "paused": true, "queue": [{ "position": 1, "entry": { "pr_number": 1, "author": "a" } }] }),
        serde_json::json!({ "repository": "onixresearch/kiln", "target_branch": "main", "target_base_sha": "abc", "paused": false, "active_batch": { "batch_id": "b1", "entries": [{ "pr_number": 2, "author": "a" }] }, "queue": [{ "position": 1, "entry": { "pr_number": 1, "author": "a" } }] }),
        serde_json::json!({ "repository": "onixresearch/kiln", "target_branch": "main", "target_base_sha": null, "paused": false, "queue": [{ "position": 1, "entry": { "pr_number": 1, "author": "a" } }] }),
        serde_json::json!({ "repository": "onixresearch/kiln", "target_branch": "main", "target_base_sha": "abc", "paused": false, "queue": [] }),
    ] {
        let h = crate::cockpit::render_merge_queue_section(Some(&mt));
        assert!(
            !h.contains("name=\"action\" value=\"merge_train_flush\""),
            "blocked merge train {mt} must not emit merge_train_flush:\n{h}"
        );
    }

    let fin_phases = serde_json::json!({
        "att-run": { "phase": { "phase": "running" }, "pending": ["worktree_pruned"] },
        "att-term": { "phase": { "phase": "terminating" }, "pending": ["claim_released"] },
        "att-stuck": { "phase": { "phase": "finalizer_stuck" }, "pending": ["guest_stopped"] }
    });
    let fin_html = String::from_utf8_lossy(
        &crate::cockpit::render_html_full(
            &crate::cockpit::RenderData {
                service_label: "kiln",
                can_mutate: true,
                finalizers_json: Some(&fin_phases),
                ..crate::cockpit::RenderData::default()
            },
            &crate::cockpit::CockpitModules::from_query(Some("modules=finalizers")),
        )
        .body,
    )
    .into_owned();
    assert!(!fin_html.contains("value=\"att-run\""), "{fin_html}");
    assert!(fin_html.contains("NOT TERMINATING"), "{fin_html}");
    assert!(fin_html.contains("value=\"att-term\""), "{fin_html}");
    assert!(fin_html.contains("value=\"att-stuck\""), "{fin_html}");
}

#[test]
fn witnesses_w7_w8_and_w11_block_degraded_resume_budget_pause_and_unknown_host() {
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
        &crate::cockpit::render_html_full(
            &crate::cockpit::RenderData {
                service_label: "kiln",
                can_mutate: true,
                machines_json: Some(&m_cases),
                scheduling_json: Some(&sched_cases),
                ..crate::cockpit::RenderData::default()
            },
            &crate::cockpit::CockpitModules::from_query(Some("modules=machines")),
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
}

#[test]
fn witnesses_w9_and_w10_block_invalid_claims_and_unknown_dispatch() {
    let c_cases = serde_json::json!({
        "claims": [
            { "identity": "short-non-hex", "state": "open", "expires_ms": 9_000, "fence": 1, "holder": { "tool": "a", "host": "h" }, "scope": { "target": { "machine": "h" } } },
            { "identity": CLAIM_HEX, "state": { "released": { "at_ms": 500, "note": "done" } }, "expires_ms": 9_000, "fence": 2, "holder": { "tool": "a", "host": "h" }, "scope": { "target": { "machine": "h" } } },
            { "identity": CLAIM_HEX, "state": "open", "expires_ms": 500, "fence": 3, "holder": { "tool": "a", "host": "h" }, "scope": { "target": { "machine": "h" } } }
        ]
    });
    let c_html = String::from_utf8_lossy(
        &crate::cockpit::render_html_full(
            &crate::cockpit::RenderData {
                service_label: "kiln",
                can_mutate: true,
                observed_ms: 1_000,
                claims_json: Some(&c_cases),
                ..crate::cockpit::RenderData::default()
            },
            &crate::cockpit::CockpitModules::from_query(Some("modules=claims")),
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

    let no_dispatch_html = String::from_utf8_lossy(
        &crate::cockpit::render_html_full(
            &crate::cockpit::RenderData {
                service_label: "kiln",
                can_mutate: true,
                dispatch_json: None,
                ..crate::cockpit::RenderData::default()
            },
            &crate::cockpit::CockpitModules::from_query(Some("modules=machines")),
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
