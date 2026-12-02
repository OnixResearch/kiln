const SAMPLE_CLAIM_HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn full_panel_cluster_fixtures() -> (
    serde_json::Value,
    serde_json::Value,
    serde_json::Value,
    serde_json::Value,
) {
    let machines = serde_json::json!({
        "machines": [{
            "machine": "aspen3",
            "health": "available",
            "draining": false,
            "slots": { "omp": { "used": 1, "capacity": 2, "free": 1 } },
            "drift": { "state": "unknown" }
        }]
    });
    let scheduling = serde_json::json!({
        "pauses": { "aspen3": { "Paused": { "reason": "deploy" } } },
        "taints": { "aspen3": [{ "key": "gpu", "effect": "NoSchedule" }] }
    });
    let slurm = serde_json::json!({
        "configured": true,
        "enabled": true,
        "cluster": "onix-fleet",
        "default_partition": "batch",
        "allowed_partitions": ["batch", "compute"],
        "partitions": [{
            "name": "batch",
            "state": "up",
            "nodes_idle": 3,
            "nodes_allocated": 0,
            "nodes_total": 3,
            "cpus_idle": 96,
            "cpus_total": 96,
            "gpus_idle": 0,
            "gpus_total": 0
        }],
        "jobs": []
    });
    let cairn = serde_json::json!({
        "projects": [{ "project": "kiln", "repository": "onixresearch/kiln", "checkout": "/srv/kiln", "mode": "dispatchable" }],
        "changes": [{
            "repository": "onixresearch/kiln",
            "change_id": "fix-live-cockpit",
            "stage": "ready",
            "archived": false,
            "has_proposal": true,
            "task_done": 3,
            "task_total": 5,
            "depends_on": ["base-change"]
        }]
    });
    (machines, scheduling, slurm, cairn)
}

fn full_panel_work_fixtures() -> (serde_json::Value, serde_json::Value, serde_json::Value) {
    let work = serde_json::json!({
        "ready_unclaimed": 345,
        "total_ranked": 346,
        "total_blocked": 0,
        "ranked": [{
            "priority": 50,
            "repository": "onixresearch/noble-lang",
            "title": "cairn:live-reference-lifetimes",
            "interactive": true,
            "dispatch_target": "fleet",
            "deferral_reason": "work has no exact git base commit"
        }],
        "blocked": []
    });
    let fairness = serde_json::json!({
        "total_attempt_slots": 4,
        "active_attempts": 2,
        "total_gpu_slots": 0,
        "active_gpu_slots": 0,
        "tenants": [
            { "tenant": "onixcomputer/onix-core", "active_attempts": 0, "max_active_attempts": 4, "queued_work": 105, "dominant_share_pct": 0 },
            { "tenant": "brittonr/kiln-fleet-sandbox", "active_attempts": 2, "max_active_attempts": 4, "queued_work": 1, "dominant_share_pct": 50 }
        ]
    });
    let claims = serde_json::json!({
        "claims": [{
            "identity": SAMPLE_CLAIM_HEX,
            "state": "open",
            "expires_ms": 9_999_999_999_u64,
            "scope": {
                "target": { "repository": "onixresearch/kiln" },
                "path": { "path": "crates/kiln-web-service" }
            },
            "holder": { "tool": "antigravity", "host": "britton-desktop", "session": "1f9c6db8" },
            "fence": 1970,
            "purpose": "audit web cockpit"
        }]
    });
    (work, fairness, claims)
}

fn assert_full_render_contents(html: &str) {
    assert!(html.contains("PAUSED"), "{html}");
    assert!(html.contains("TAINTS:1"), "{html}");
    assert!(html.contains("omp: 1/2 FREE"), "{html}");
    assert!(html.contains("DRIFT:unknown"), "{html}");
    assert!(html.contains(">Resume</button>"), "{html}");
    assert!(html.contains("name=\"partition\""), "{html}");
    assert!(
        html.contains("<option value=\"compute\">compute</option>"),
        "{html}"
    );
    assert!(html.contains("fix-live-cockpit"), "{html}");
    assert!(
        html.contains("name=\"root_change_id\" value=\"fix-live-cockpit\""),
        "{html}"
    );
    assert!(html.contains("WORK QUEUE &amp; FAIR-SHARE (346)"), "{html}");
    assert!(html.contains("SLOTS 2/4"), "{html}");
    assert!(
        html.contains("onixcomputer/onix-core · 0/4 · 105q"),
        "{html}"
    );
    assert!(html.contains("DEFERRED"), "{html}");
    assert!(html.contains("work has no exact git base commit"), "{html}");
    assert!(
        html.contains("onixresearch/kiln crates/kiln-web-service"),
        "{html}"
    );
    assert!(html.contains("1f9c6db8"), "{html}");
    assert!(html.contains("value=\"claim_renew\""), "{html}");
    assert!(html.contains("value=\"claim_release\""), "{html}");
    assert!(
        html.contains("name=\"modules\" value=\"machines,slurm,cairn,work,claims\""),
        "{html}"
    );
}

#[test]
fn full_renders_scheduling_pauses_slots_work_fairness_claim_paths_and_cairn_changes() {
    let (machines, scheduling, slurm, cairn) = full_panel_cluster_fixtures();
    let (work, fairness, claims) = full_panel_work_fixtures();
    let dispatch = serde_json::json!({ "state": "running" });
    let data = crate::cockpit::RenderData {
        service_label: "kiln-live",
        can_mutate: true,
        observed_ms: 1_000,
        machines_json: Some(&machines),
        claims_json: Some(&claims),
        dispatch_json: Some(&dispatch),
        scheduling_json: Some(&scheduling),
        slurm_json: Some(&slurm),
        cairn_json: Some(&cairn),
        work_json: Some(&work),
        fairness_json: Some(&fairness),
        head_rv: 1001,
        ..crate::cockpit::RenderData::default()
    };
    let custom_mods = crate::cockpit::CockpitModules::from_query(Some(
        "modules=machines,slurm,cairn,work,claims",
    ));
    let page = crate::cockpit::render_html_full(&data, &custom_mods);
    assert_eq!(page.status, 200);
    let html = String::from_utf8(page.body).unwrap_or_default();
    assert_full_render_contents(&html);
}

#[test]
fn action_parser_validates_claim_actions_and_module_redirect() {
    let renew_body =
        format!("action=claim_renew&identity={SAMPLE_CLAIM_HEX}&fence=1970&modules=slurm,cairn");
    assert_eq!(
        crate::cockpit::parse_action(renew_body.as_bytes()),
        Ok(crate::cockpit::Action::ClaimRenew {
            identity: SAMPLE_CLAIM_HEX.to_owned(),
            fence: 1970,
        })
    );
    let rel_body = format!("action=claim_release&identity={SAMPLE_CLAIM_HEX}&fence=1970");
    assert_eq!(
        crate::cockpit::parse_action(rel_body.as_bytes()),
        Ok(crate::cockpit::Action::ClaimRelease {
            identity: SAMPLE_CLAIM_HEX.to_owned(),
            fence: 1970,
        })
    );
    assert_eq!(
        crate::cockpit::parse_action(b"action=claim_renew&identity=abc123&fence=1970"),
        Err("invalid_claim_identity")
    );
    assert_eq!(
        crate::cockpit::parse_action(b"action=claim_renew&identity=../bad&fence=1970"),
        Err("invalid_claim_identity")
    );
    let zero_fence_body = format!("action=claim_release&identity={SAMPLE_CLAIM_HEX}&fence=0");
    assert_eq!(
        crate::cockpit::parse_action(zero_fence_body.as_bytes()),
        Err("invalid_fence")
    );
    assert_eq!(
        crate::cockpit::parse_action_modules(b"action=cairn_sync_all&modules=slurm,cairn"),
        crate::cockpit::CockpitModules::from_query(Some("modules=slurm,cairn"))
    );
    let redir = crate::cockpit::redirect_to_cockpit_with_modules(
        &crate::cockpit::CockpitModules::from_query(Some("modules=slurm,cairn")),
    );
    assert_eq!(
        redir.headers,
        vec![("Location", "/cockpit?modules=slurm,cairn".to_owned())]
    );
}
