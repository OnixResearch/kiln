#[test]
fn sanitizes_loopback_service_labels_and_preserves_public_labels() {
    for raw in [
        "https://localhost:9443",
        "http://127.0.0.1:8080/cockpit",
        "http://[::1]:9443",
        "http://0.0.0.0:9443",
        "   ",
    ] {
        let data = crate::cockpit::RenderData {
            service_label: raw,
            ..crate::cockpit::RenderData::default()
        };
        let resp = crate::cockpit::render_html_full(
            &data,
            &crate::cockpit::CockpitModules::default_enabled(),
        );
        let html = String::from_utf8_lossy(&resp.body);
        assert!(html.contains("local-coordinator"), "raw={raw}: {html}");
        assert!(!html.contains("localhost:9443"), "raw={raw}: {html}");
        assert!(!html.contains("127.0.0.1"), "raw={raw}: {html}");
    }
    for public in ["kiln.blr.dev", "https://kiln.blr.dev", "kiln-desktop"] {
        let data = crate::cockpit::RenderData {
            service_label: public,
            ..crate::cockpit::RenderData::default()
        };
        let resp = crate::cockpit::render_html_full(
            &data,
            &crate::cockpit::CockpitModules::default_enabled(),
        );
        let html = String::from_utf8_lossy(&resp.body);
        assert!(html.contains(public), "public={public}: {html}");
    }
}

#[test]
fn healthy_host_suppresses_false_drift_but_preserves_real_drift_reasons() {
    let machines = serde_json::json!({
        "machines": [
            { "machine": "britton-desktop", "health": "available" },
            { "machine": "aspen3", "health": "available" },
            { "machine": "aspen4", "health": "available" }
        ]
    });
    let drift = serde_json::json!({
        "britton-desktop": {
            "drift": { "state": "drifted" },
            "status": {
                "conditions": [
                    { "kind": "Ready", "status": "true" },
                    { "kind": "SmokePassed", "status": "true" }
                ]
            }
        },
        "aspen3": {
            "drift": { "state": "drifted", "reason": "nixos generation mismatch" },
            "status": {
                "conditions": [
                    { "kind": "Ready", "status": "true" },
                    { "kind": "SmokePassed", "status": "true" }
                ]
            }
        },
        "aspen4": {
            "drift": { "state": "drifted" },
            "status": {
                "conditions": [
                    { "kind": "Ready", "status": "true" },
                    { "kind": "SmokePassed", "status": "false" }
                ]
            }
        }
    });
    let data = crate::cockpit::RenderData {
        service_label: "kiln.blr.dev",
        machines_json: Some(&machines),
        drift_json: Some(&drift),
        ..crate::cockpit::RenderData::default()
    };
    let resp = crate::cockpit::render_html_full(
        &data,
        &crate::cockpit::CockpitModules::from_query(Some("modules=machines")),
    );
    let html = String::from_utf8_lossy(&resp.body);
    assert!(
        html.contains("<strong>britton-desktop</strong><span class=\"pill ok\">available</span> <span class=\"pill ok\">SYNCED</span>"),
        "{html}"
    );
    assert!(
        html.contains("<strong>aspen3</strong><span class=\"pill ok\">available</span> <span class=\"pill warn\">DRIFTED</span>"),
        "{html}"
    );
    assert!(
        html.contains("<strong>aspen4</strong><span class=\"pill ok\">available</span> <span class=\"pill warn\">DRIFTED</span>"),
        "{html}"
    );
}

#[test]
fn renders_active_agents_per_host_and_escapes_summary_table() {
    let machines = serde_json::json!({
        "machines": [
            {
                "machine": "britton-desktop",
                "health": "available",
                "slots": { "omp": { "free": 2, "capacity": 2 } }
            },
            {
                "machine": "aspen3",
                "health": "available",
                "slots": { "omp": { "free": 4, "capacity": 4 } }
            }
        ]
    });
    let claims = serde_json::json!({
        "claims": [
            {
                "state": "open",
                "holder": { "host": "britton-desktop", "tool": "antigravity" },
                "scope": { "target": { "repository": "onixresearch/kiln" }, "path": { "path": "crates/kiln-web-service/src/cockpit" } },
                "purpose": "Phase 6 <script>alert(1)</script> fix",
                "fence": 4161,
                "touched": ["a.rs", "b.rs", "c.rs"]
            },
            {
                "state": "open",
                "holder": { "host": "britton-desktop", "tool": "omp" },
                "scope": { "target": { "machine": "britton-desktop" }, "path": "whole" },
                "purpose": "deploy check",
                "fence": 4162,
                "touched_count": 2
            },
            {
                "state": "released",
                "holder": { "host": "britton-desktop", "tool": "codex" },
                "scope": { "target": { "repository": "onixresearch/kiln" }, "path": { "path": "README.md" } },
                "purpose": "should not be counted",
                "fence": 4100,
                "touched": []
            },
            {
                "state": "open",
                "holder": { "host": "aspen3", "tool": "claude" },
                "scope": { "target": { "repository": "onixresearch/noble-lang" }, "path": { "path": "crates/noble-ssa" } },
                "purpose": "ssa pass",
                "fence": 4150,
                "touched": ["lib.rs"]
            }
        ]
    });
    let data = crate::cockpit::RenderData {
        service_label: "kiln.blr.dev",
        machines_json: Some(&machines),
        claims_json: Some(&claims),
        ..crate::cockpit::RenderData::default()
    };
    let resp = crate::cockpit::render_html_full(
        &data,
        &crate::cockpit::CockpitModules::default_enabled(),
    );
    let html = String::from_utf8_lossy(&resp.body);
    assert!(html.contains("ACTIVE AGENTS RIGHT NOW (3)"), "{html}");
    let agents_section = html
        .split_once("ACTIVE AGENTS RIGHT NOW (3)")
        .and_then(|(_, rest)| rest.split_once("</section>"))
        .map(|(section, _)| section)
        .unwrap_or("");
    assert!(!agents_section.is_empty(), "{html}");
    assert!(
        html.contains("<span class=\"pill ok\">2 ACTIVE AGENTS</span> <span class=\"pill ok\">omp: 2/2 FREE</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"pill ok\">1 ACTIVE AGENT</span> <span class=\"pill ok\">omp: 4/4 FREE</span>"),
        "{html}"
    );
    assert!(
        agents_section.contains("Phase 6 &lt;script&gt;alert(1)&lt;/script&gt; fix"),
        "{agents_section}"
    );
    assert!(!html.contains("<script>alert(1)</script>"), "{html}");
    assert!(
        !agents_section.contains("should not be counted"),
        "{agents_section}"
    );
    assert!(agents_section.contains("#4161"), "{agents_section}");
    assert!(agents_section.contains(">3<"), "{agents_section}");
    assert!(agents_section.contains("#4162"), "{agents_section}");
    assert!(agents_section.contains(">.<"), "{agents_section}");
}

#[test]
fn caps_work_and_cairn_inline_rows_at_25_and_prioritizes_active_items() {
    let mut ranked = Vec::new();
    for i in 0..30 {
        ranked.push(serde_json::json!({
            "priority": 10 + i,
            "repository": "onixresearch/kiln",
            "title": format!("deferred-work-{i}"),
            "deferral_reason": "waiting on rebase"
        }));
    }
    ranked.push(serde_json::json!({
        "priority": 99,
        "repository": "onixresearch/kiln",
        "title": "active-work-priority",
        "state": "in_progress"
    }));
    let work = serde_json::json!({
        "ready_unclaimed": 1,
        "total_ranked": 31,
        "total_blocked": 4,
        "ranked": ranked,
        "blocked": [
            { "priority": 1, "repository": "onixresearch/kiln", "title": "blocked-a" },
            { "priority": 2, "repository": "onixresearch/kiln", "title": "blocked-b" },
            { "priority": 3, "repository": "onixresearch/kiln", "title": "blocked-c" },
            { "priority": 4, "repository": "onixresearch/kiln", "title": "blocked-d" }
        ]
    });

    let mut changes = Vec::new();
    for i in 0..20 {
        changes.push(serde_json::json!({
            "repository": "onixresearch/proj-a",
            "change_id": format!("a-done-{i}"),
            "stage": "ready",
            "archived": false,
            "task_done": 5,
            "task_total": 5,
            "depends_on": []
        }));
    }
    changes.push(serde_json::json!({
        "repository": "onixresearch/proj-a",
        "change_id": "a-active-now",
        "stage": "in_progress",
        "archived": false,
        "task_done": 2,
        "task_total": 5,
        "depends_on": []
    }));
    for i in 0..11 {
        changes.push(serde_json::json!({
            "repository": "onixresearch/proj-b",
            "change_id": format!("b-open-{i}"),
            "stage": "ready",
            "archived": false,
            "task_done": 0,
            "task_total": 3,
            "depends_on": []
        }));
    }
    let cairn = serde_json::json!({
        "projects": [
            { "project": "proj-a", "repository": "onixresearch/proj-a", "checkout": "/tmp/a" },
            { "project": "proj-b", "repository": "onixresearch/proj-b", "checkout": "/tmp/b" }
        ],
        "changes": changes
    });

    let data = crate::cockpit::RenderData {
        service_label: "kiln.blr.dev",
        work_json: Some(&work),
        cairn_json: Some(&cairn),
        ..crate::cockpit::RenderData::default()
    };
    let resp = crate::cockpit::render_html_full(
        &data,
        &crate::cockpit::CockpitModules::from_query(Some("modules=work,cairn")),
    );
    let html = String::from_utf8_lossy(&resp.body);
    assert!(
        html.contains("Showing 25 of 35 total"),
        "expected work cap badge: {html}"
    );
    assert!(
        html.contains("active-work-priority"),
        "active work item must be prioritized ahead of deferred items: {html}"
    );
    assert!(
        !html.contains("blocked-d"),
        "blocked overflow item must be truncated past 25 rows: {html}"
    );
    assert!(
        html.contains("Showing 25 of 32 total"),
        "expected cairn cap badge: {html}"
    );
    assert!(
        html.contains("a-active-now"),
        "active cairn change must be prioritized ahead of done changes: {html}"
    );
    assert!(
        !html.contains("b-open-10"),
        "cairn changes past global 25-row cap must be truncated: {html}"
    );
}
