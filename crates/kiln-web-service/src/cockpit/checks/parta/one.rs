#[test]
fn evaluator_enforces_unknown_rerun_stale_and_multi_select_guards() {
    let body = serde_json::json!({
        "verb": "rerun_exact",
        "selected_count": 1,
        "run_outcome": "unknown",
        "snapshot_age_ms": 1_000
    })
    .to_string();
    let resp = crate::cockpit::evaluate_response("POST", body.as_bytes());
    assert_eq!(resp.status, 200);
    let v: serde_json::Value = serde_json::from_slice(&resp.body).unwrap_or_default();
    assert_eq!(v.get("allowed"), Some(&serde_json::json!(false)));

    let stale = serde_json::json!({
        "verb": "renew_claim30m",
        "selected_count": 1,
        "snapshot_age_ms": 45_000
    })
    .to_string();
    let s_resp = crate::cockpit::evaluate_response("POST", stale.as_bytes());
    let sv: serde_json::Value = serde_json::from_slice(&s_resp.body).unwrap_or_default();
    assert_eq!(sv.get("allowed"), Some(&serde_json::json!(false)));
    assert_eq!(
        sv.get("block_reason"),
        Some(&serde_json::json!("stale_snapshot"))
    );

    let batch = serde_json::json!({
        "verb": "renew_claim30m",
        "selected_count": 3,
        "snapshot_age_ms": 500
    })
    .to_string();
    let b_resp = crate::cockpit::evaluate_response("POST", batch.as_bytes());
    let bv: serde_json::Value = serde_json::from_slice(&b_resp.body).unwrap_or_default();
    assert_eq!(bv.get("allowed"), Some(&serde_json::json!(true)));
    assert_eq!(
        bv.get("safety_tier"),
        Some(&serde_json::json!("tier2b_inline_confirm"))
    );
}

#[test]
fn action_parser_validates_drain_pause_egglog_and_rejects_traversal() {
    assert_eq!(
        crate::cockpit::parse_action(b"action=drain&machine=aspen3&draining=true"),
        Ok(crate::cockpit::Action::DrainMachine {
            machine: "aspen3".to_owned(),
            draining: true,
        })
    );
    assert_eq!(
        crate::cockpit::parse_action(b"action=dispatch_pause"),
        Ok(crate::cockpit::Action::DispatchPause)
    );
    assert_eq!(
        crate::cockpit::parse_action(b"action=dispatch_resume"),
        Ok(crate::cockpit::Action::DispatchResume)
    );
    assert_eq!(
        crate::cockpit::parse_action(
            b"action=egglog_verify&payload=%7B%22mode%22%3A%22workflow_equivalence%22%7D"
        ),
        Ok(crate::cockpit::Action::EgglogVerify {
            payload: "{\"mode\":\"workflow_equivalence\"}".to_owned(),
        })
    );
    assert_eq!(
        crate::cockpit::parse_action(b"action=drain&machine=..%2Fdispatch&draining=true"),
        Err("invalid_machine")
    );
    assert_eq!(
        crate::cockpit::parse_action(b"action=bogus"),
        Err("unknown_action")
    );
}

#[test]
fn html_renders_live_pressure_controls_and_escapes_untrusted_text() {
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
    let data = crate::cockpit::RenderData {
        service_label: "kiln-desktop",
        can_mutate: true,
        machines_json: Some(&machines),
        claims_json: Some(&claims),
        dispatch_json: Some(&dispatch),
        run_count: 28,
        egglog_result: Some("{\"verdict\":\"Verified\"}"),
        ..crate::cockpit::RenderData::default()
    };
    let page =
        crate::cockpit::render_html_full(&data, &crate::cockpit::CockpitModules::default_enabled());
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

fn drift_finalizer_fixtures() -> (serde_json::Value, serde_json::Value, serde_json::Value) {
    let machines = serde_json::json!({
        "machines": [{
            "machine": "aspen3",
            "health": "available",
            "draining": true,
            "pause": { "Paused": { "reason": "deploy", "since_ms": 1, "drain_deadline_ms": 2 } },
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
    (machines, drift, finalizers)
}

#[test]
fn renders_drift_pause_finalizers_and_parses_control_plane_actions() {
    assert_eq!(
        crate::cockpit::parse_action(b"action=pause&machine=aspen3&pause=true"),
        Ok(crate::cockpit::Action::PauseMachine {
            machine: "aspen3".to_owned(),
            pause: true,
        })
    );
    assert_eq!(
        crate::cockpit::parse_action(
            b"action=finalizer_force_clear&attempt=att-1&key=worktree_pruned&reason=verified+clean"
        ),
        Ok(crate::cockpit::Action::FinalizerForceClear {
            attempt: "att-1".to_owned(),
            key: "worktree_pruned".to_owned(),
            reason: "verified clean".to_owned(),
        })
    );
    assert_eq!(
        crate::cockpit::parse_action(
            b"action=finalizer_force_clear&attempt=att-1&key=bogus&reason=ok"
        ),
        Err("invalid_finalizer_key")
    );
    let (machines, drift, finalizers) = drift_finalizer_fixtures();
    let data = crate::cockpit::RenderData {
        service_label: "kiln-desktop",
        can_mutate: true,
        machines_json: Some(&machines),
        drift_json: Some(&drift),
        finalizers_json: Some(&finalizers),
        head_rv: 42,
        run_count: 3,
        ..crate::cockpit::RenderData::default()
    };
    let page =
        crate::cockpit::render_html_full(&data, &crate::cockpit::CockpitModules::default_enabled());
    assert_eq!(page.status, 200);
    let text = String::from_utf8(page.body).unwrap_or_default();
    assert!(text.contains("RV:42"), "{text}");
    assert!(text.contains("DRIFTED"), "{text}");
    assert!(text.contains("Ready:true"), "{text}");
    assert!(text.contains("SmokePassed:false"), "{text}");
    assert!(text.contains("PAUSED"), "{text}");
    assert!(text.contains("TAINTS:1"), "{text}");
    assert!(text.contains("Resume"), "{text}");
    assert!(text.contains("finalizer_stuck"), "{text}");
    assert!(text.contains("Force Clear worktree_pruned"), "{text}");
    assert!(!text.contains("EGGLOG FORMAL PROOF RUNNER"), "{text}");
}
