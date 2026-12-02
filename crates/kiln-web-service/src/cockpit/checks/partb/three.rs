fn blocked_pressure_fixtures() -> (
    serde_json::Value,
    serde_json::Value,
    serde_json::Value,
    serde_json::Value,
) {
    let machines = serde_json::json!({
        "machines": [
            {
                "machine": "warn-host",
                "health": "available",
                "draining": false,
                "pressure": { "cpu_permille": 660, "memory_permille": 900, "overloaded": false }
            },
            {
                "machine": "crit-host",
                "health": "available",
                "draining": false,
                "pressure": { "cpu_permille": 960, "memory_permille": 500, "overloaded": false }
            }
        ]
    });
    let cairn = serde_json::json!({
        "projects": [
            { "repository": "onixresearch/empty-proj", "project": "empty-proj", "checkout": "/srv/empty", "mode": "dispatchable" },
            { "repository": "onixresearch/active-proj", "project": "active-proj", "checkout": "/srv/active", "mode": "dispatchable" }
        ],
        "changes": [
            { "repository": "onixresearch/active-proj", "change_id": "done-change", "stage": "ready", "archived": false, "task_done": 9, "task_total": 9, "depends_on": [] },
            { "repository": "onixresearch/active-proj", "change_id": "open-change", "stage": "ready", "archived": false, "task_done": 2, "task_total": 5, "depends_on": [] }
        ]
    });
    let slurm = serde_json::json!({
        "configured": true,
        "enabled": true,
        "default_partition": "cpu",
        "allowed_partitions": ["cpu"],
        "active_jobs": 0,
        "max_in_flight": 4
    });
    let work = serde_json::json!({
        "ready_unclaimed": 0,
        "total_ranked": 0,
        "total_blocked": 1,
        "ranked": [],
        "blocked": [{
            "priority": 40,
            "repository": "onixresearch/kiln",
            "title": "blocked-work-item",
            "reasons": [{"state": "missing_dependency"}]
        }]
    });
    (machines, cairn, slurm, work)
}

#[test]
fn handles_blocked_work_high_pressure_and_completed_cairns() {
    let (machines, cairn, slurm, work) = blocked_pressure_fixtures();
    let data = crate::cockpit::RenderData {
        service_label: "https://localhost:9443",
        can_mutate: true,
        machines_json: Some(&machines),
        slurm_json: Some(&slurm),
        cairn_json: Some(&cairn),
        work_json: Some(&work),
        notice: Some("Cairn sync complete: 1 imported"),
        ..crate::cockpit::RenderData::default()
    };
    let resp =
        crate::cockpit::render_html_full(&data, &crate::cockpit::CockpitModules::default_enabled());
    let html = String::from_utf8_lossy(&resp.body);
    assert!(
        html.contains("<span class=\"pill warn\">CPU 66% · RAM 90%</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"pill danger\">CPU 96% · RAM 50%</span>"),
        "{html}"
    );
    assert!(html.contains("No open Cairn changes to launch."), "{html}");
    assert!(html.contains("ALL TASKS DONE"), "{html}");
    assert!(html.contains("value=\"open-change\""), "{html}");
    assert!(!html.contains("value=\"done-change\""), "{html}");
    assert!(
        html.contains("<span class=\"pill danger\">BLOCKED</span>"),
        "{html}"
    );
    assert!(html.contains("missing_dependency"), "{html}");
    assert!(
        html.contains("<div class=\"pill ok pill-banner\">Cairn sync complete: 1 imported</div>"),
        "{html}"
    );
}

#[test]
fn rejects_dot_traversal_in_machine_labels() {
    for bad_machine in [".", "..", ".hidden", "a..b", "../dispatch"] {
        let body = format!("action=drain&machine={bad_machine}&draining=true");
        assert_eq!(
            crate::cockpit::parse_action(body.as_bytes()),
            Err("invalid_machine"),
            "must reject machine={bad_machine}"
        );
        let pause_body = format!("action=pause&machine={bad_machine}&pause=true");
        assert_eq!(
            crate::cockpit::parse_action(pause_body.as_bytes()),
            Err("invalid_machine"),
            "must reject pause machine={bad_machine}"
        );
    }
    assert_eq!(
        crate::cockpit::parse_action(b"action=drain&machine=aspen3.local&draining=true"),
        Err("invalid_machine")
    );
    assert_eq!(
        crate::cockpit::parse_action(b"action=drain&machine=aspen3-local&draining=true"),
        Ok(crate::cockpit::Action::DrainMachine {
            machine: "aspen3-local".to_owned(),
            draining: true,
        })
    );
    assert_eq!(
        crate::cockpit::intake::banners::notice_pill_class("empty_egglog_payload"),
        "pill danger pill-banner"
    );
}

#[test]
fn distinguishes_empty_from_unavailable_telemetry() {
    let empty_machines = serde_json::json!({ "machines": [] });
    let empty_claims = serde_json::json!({ "claims": [] });
    let empty_cairn = serde_json::json!({ "projects": [], "changes": [] });
    let empty_data = crate::cockpit::RenderData {
        service_label: "kiln-empty",
        machines_json: Some(&empty_machines),
        claims_json: Some(&empty_claims),
        cairn_json: Some(&empty_cairn),
        ..crate::cockpit::RenderData::default()
    };
    let empty_html = String::from_utf8_lossy(
        &crate::cockpit::render_html_full(
            &empty_data,
            &crate::cockpit::CockpitModules::default_enabled(),
        )
        .body,
    )
    .into_owned();
    assert!(empty_html.contains("<meta name=\"color-scheme\" content=\"light dark\">"));
    assert!(empty_html.contains("No enrolled machines reported."));
    assert!(empty_html.contains("No active claims reported."));
    assert!(empty_html.contains("No Cairn projects reported."));

    let unavail_data = crate::cockpit::RenderData {
        service_label: "kiln-down",
        ..crate::cockpit::RenderData::default()
    };
    let unavail_html = String::from_utf8_lossy(
        &crate::cockpit::render_html_full(
            &unavail_data,
            &crate::cockpit::CockpitModules::default_enabled(),
        )
        .body,
    )
    .into_owned();
    assert!(unavail_html.contains("Fleet machine census unavailable."));
    assert!(unavail_html.contains("Fleet claims unavailable."));
    assert!(unavail_html.contains("Cairn projects telemetry unavailable."));
}

#[test]
fn handles_work_overflow_finalizer_unknown_keys_and_egglog_payload() {
    let work = serde_json::json!({
        "ready_unclaimed": 100,
        "total_ranked": 100,
        "total_blocked": 1,
        "ranked": [{ "priority": 10, "repository": "onixresearch/kiln", "title": "wk-1" }],
        "blocked": [{ "priority": 20, "repository": "onixresearch/kiln", "title": "wk-2" }],
    });
    let finalizers = serde_json::json!({
        "att-valid-1": {
            "phase": { "phase": "terminating" },
            "pending": ["future_unknown_key", "artifact_flushed"]
        }
    });
    let custom_payload = r#"{"mode":"workflow_equivalence","tag":"<script>x</script>"}"#;
    let rich_data = crate::cockpit::RenderData {
        service_label: "kiln-rich",
        can_mutate: true,
        work_json: Some(&work),
        finalizers_json: Some(&finalizers),
        egglog_payload: Some(custom_payload),
        egglog_result: Some("{\"verdict\":\"Verified\"}"),
        ..crate::cockpit::RenderData::default()
    };
    let rich_html = String::from_utf8_lossy(
        &crate::cockpit::render_html_full(
            &rich_data,
            &crate::cockpit::CockpitModules::default_enabled(),
        )
        .body,
    )
    .into_owned();
    assert!(rich_html.contains("Showing 2 of 101 work items."));
    assert!(rich_html.contains("Force Clear artifact_flushed"));
    assert!(!rich_html.contains("Force Clear future_unknown_key"));
    assert!(rich_html.contains("&lt;script&gt;x&lt;/script&gt;"));
    assert!(!rich_html.contains("<script>x</script>"));
}
