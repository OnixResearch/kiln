const WITNESS_HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct WitnessSuiteFixtures {
    machines: serde_json::Value,
    slurm: serde_json::Value,
    cairn: serde_json::Value,
    merge_train: serde_json::Value,
    finalizers: serde_json::Value,
    claims: serde_json::Value,
    dispatch: serde_json::Value,
}

fn build_witness_fixtures() -> WitnessSuiteFixtures {
    WitnessSuiteFixtures {
        machines: serde_json::json!({
            "machines": [{ "machine": "aspen3", "health": "available", "draining": false }]
        }),
        slurm: serde_json::json!({
            "configured": true,
            "enabled": true,
            "default_partition": "cpu",
            "allowed_partitions": ["cpu"],
            "partitions": [
                { "name": "cpu", "state": "UP", "nodes_total": 2 },
                { "name": "unlisted-gpu", "state": "UP", "nodes_total": 4 }
            ],
            "active_jobs": 0,
            "max_in_flight": 4,
            "jobs": []
        }),
        cairn: serde_json::json!({
            "projects": [{ "repository": "onixresearch/kiln", "project": "kiln", "checkout": "/srv/kiln", "mode": "dispatchable" }],
            "changes": [{ "repository": "onixresearch/kiln", "change_id": "open-chg", "stage": "ready", "archived": false, "task_done": 1, "task_total": 3, "depends_on": [] }]
        }),
        merge_train: serde_json::json!({
            "repository": "onixresearch/kiln",
            "target_branch": "main",
            "target_base_sha": "abcdef1234567890",
            "paused": false,
            "queue": [
                { "position": 1, "entry": { "pr_number": 10, "author": "alice", "touched_paths": [] } },
                { "position": 2, "entry": { "pr_number": 11, "author": "bob", "touched_paths": [] } }
            ]
        }),
        finalizers: serde_json::json!({
            "att-1": { "phase": { "phase": "terminating" }, "pending": ["worktree_pruned"] }
        }),
        claims: serde_json::json!({
            "claims": [{
                "identity": WITNESS_HEX,
                "state": "open",
                "expires_ms": 9_999_999_u64,
                "fence": 7,
                "holder": { "tool": "omp", "host": "aspen3" },
                "scope": { "target": { "repository": "onixresearch/kiln" } },
                "purpose": "work"
            }]
        }),
        dispatch: serde_json::json!({ "state": "running" }),
    }
}

#[test]
fn witnesses_w1_and_w3_block_viewer_mutations_and_unlisted_partitions() {
    let f = build_witness_fixtures();
    let all_mods = crate::cockpit::CockpitModules::default_enabled().with_egglog(true);
    let viewer_data = crate::cockpit::RenderData {
        service_label: "kiln-viewer",
        can_mutate: false,
        observed_ms: 1_000,
        machines_json: Some(&f.machines),
        claims_json: Some(&f.claims),
        dispatch_json: Some(&f.dispatch),
        finalizers_json: Some(&f.finalizers),
        slurm_json: Some(&f.slurm),
        cairn_json: Some(&f.cairn),
        merge_train_json: Some(&f.merge_train),
        ..crate::cockpit::RenderData::default()
    };
    let viewer_html =
        String::from_utf8_lossy(&crate::cockpit::render_html_full(&viewer_data, &all_mods).body)
            .into_owned();
    assert!(
        !viewer_html.contains("<form method=\"post\" action=\"/cockpit/action\""),
        "Role::Viewer must receive ZERO mutating forms:\n{viewer_html}"
    );
    let op_data = crate::cockpit::RenderData {
        can_mutate: true,
        ..viewer_data
    };
    let op_html =
        String::from_utf8_lossy(&crate::cockpit::render_html_full(&op_data, &all_mods).body)
            .into_owned();
    assert!(
        op_html.contains("<option value=\"cpu\">cpu</option>"),
        "{op_html}"
    );
    assert!(
        !op_html.contains("<option value=\"unlisted-gpu\">"),
        "non-allowlisted partition must not appear in select:\n{op_html}"
    );
}

#[test]
fn witnesses_w2_and_w4_block_bad_slurm_and_missing_checkout() {
    let f = build_witness_fixtures();
    let cairn_only = crate::cockpit::CockpitModules::from_query(Some("modules=cairn"));
    for bad_slurm in [
        serde_json::json!({ "configured": false, "enabled": false }),
        serde_json::json!({ "configured": true, "enabled": false, "default_partition": "cpu", "allowed_partitions": ["cpu"] }),
        serde_json::json!({ "configured": true, "enabled": true, "default_partition": "cpu", "allowed_partitions": ["cpu"], "active_jobs": 4, "max_in_flight": 4 }),
    ] {
        let d = crate::cockpit::RenderData {
            service_label: "kiln",
            can_mutate: true,
            slurm_json: Some(&bad_slurm),
            cairn_json: Some(&f.cairn),
            ..crate::cockpit::RenderData::default()
        };
        let h = String::from_utf8_lossy(&crate::cockpit::render_html_full(&d, &cairn_only).body)
            .into_owned();
        assert!(
            !h.contains("name=\"action\" value=\"slurm_launch_cairn_dag\""),
            "bad slurm state {bad_slurm} must not emit launch form:\n{h}"
        );
    }
    let no_checkout_cairn = serde_json::json!({
        "projects": [{ "repository": "onixresearch/kiln", "project": "kiln", "checkout": null, "mode": "dispatchable" }],
        "changes": [{ "repository": "onixresearch/kiln", "change_id": "open-chg", "stage": "ready", "archived": false, "task_done": 1, "task_total": 3, "depends_on": [] }]
    });
    let no_checkout_data = crate::cockpit::RenderData {
        service_label: "kiln",
        can_mutate: true,
        slurm_json: Some(&f.slurm),
        cairn_json: Some(&no_checkout_cairn),
        ..crate::cockpit::RenderData::default()
    };
    let no_checkout_html = String::from_utf8_lossy(
        &crate::cockpit::render_html_full(&no_checkout_data, &cairn_only).body,
    )
    .into_owned();
    assert!(
        !no_checkout_html.contains("slurm_launch_cairn_dag"),
        "{no_checkout_html}"
    );
    assert!(
        no_checkout_html.contains("NO CHECKOUT"),
        "{no_checkout_html}"
    );
}
