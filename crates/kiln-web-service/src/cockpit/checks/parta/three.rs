fn slurm_xss_fixture() -> serde_json::Value {
    serde_json::json!({
        "configured": true,
        "enabled": true,
        "cluster": "onix-fleet",
        "default_partition": "batch",
        "active_jobs": 2,
        "max_in_flight": 16,
        "partitions": [{
            "name": "batch<script>alert('p')</script>",
            "state": "UP",
            "nodes_idle": 2,
            "nodes_allocated": 1,
            "nodes_total": 3,
            "cpus_idle": 48,
            "cpus_total": 64,
            "gpus_idle": 1,
            "gpus_total": 2
        }],
        "jobs": [{
            "external_ref": "4201",
            "name": "train<script>alert('j')</script>",
            "partition": "batch",
            "state": "RUNNING",
            "tenant": "brittonr",
            "elapsed_secs": 3725,
            "time_limit_minutes": 120
        }]
    })
}

fn cairn_xss_fixture() -> serde_json::Value {
    serde_json::json!({
        "projects": [
            {
                "project": "kiln<script>alert('c')</script>",
                "repository": "onixresearch/kiln",
                "open_changes": 3,
                "spec_count": 2,
                "tasks_done": 5,
                "tasks_total": 10
            },
            {
                "project": "onix-core",
                "repository": "onixcomputer/onix-core",
                "mode": "dispatchable"
            }
        ],
        "changes": [
            {
                "repository": "onixcomputer/onix-core",
                "change_id": "slurm-rollout",
                "archived": false,
                "has_proposal": true,
                "has_design": true,
                "task_done": 2,
                "task_total": 4
            },
            {
                "repository": "onixcomputer/onix-core",
                "change_id": "old-done",
                "archived": true,
                "has_proposal": true,
                "task_done": 3,
                "task_total": 3
            }
        ]
    })
}

fn assert_slurm_cairn_rendered_and_escaped(text: &str) {
    assert!(text.contains("SLURM CLUSTER &amp; QUEUE"));
    assert!(text.contains("onix-fleet"));
    assert!(text.contains("CONFIGURED"));
    assert!(text.contains("ENABLED"));
    assert!(text.contains("ACTIVE JOBS 2/16"));
    assert!(text.contains("2 idle / 1 alloc / 3 total"));
    assert!(text.contains("48/64 idle"));
    assert!(text.contains("1/2 idle"));
    assert!(text.contains("4201"));
    assert!(text.contains("RUNNING"));
    assert!(text.contains("brittonr"));
    assert!(text.contains("01:02:05 / 02:00:00"));
    assert!(text.contains("CAIRN PROJECTS (2)"));
    assert!(text.contains("onixresearch/kiln"));
    assert!(text.contains("3 OPEN CHANGES"));
    assert!(text.contains("2 specs · 5/10 tasks (50%)"));
    assert!(text.contains("onix-core"));
    assert!(text.contains("1 OPEN CHANGE"));
    assert!(text.contains("1 spec · 2/4 tasks (50%)"));
    assert!(!text.contains("ENROLLED MACHINES"));
    assert!(!text.contains("hidden-host"));
    assert!(!text.contains("LIFECYCLE FINALIZERS"));
    assert!(!text.contains("att-hidden"));
    assert!(!text.contains("ACTIVE FLEET CLAIMS"));
    assert!(!text.contains("hidden-claim"));
    assert!(!text.contains("LIVE CONTROL APIS"));
    assert!(!text.contains("EGGLOG FORMAL PROOF RUNNER"));
    assert!(!text.contains("<script"));
    assert!(text.contains("batch&lt;script&gt;alert(&#x27;p&#x27;)&lt;/script&gt;"));
    assert!(text.contains("train&lt;script&gt;alert(&#x27;j&#x27;)&lt;/script&gt;"));
    assert!(text.contains("kiln&lt;script&gt;alert(&#x27;c&#x27;)&lt;/script&gt;"));
}

#[test]
fn slurm_and_cairn_only_subset_renders_and_escapes_xss() {
    let modules = crate::cockpit::CockpitModules::from_query(Some("modules=slurm,cairn"));
    assert!(modules.is_enabled(crate::cockpit::CockpitModule::Slurm));
    assert!(modules.is_enabled(crate::cockpit::CockpitModule::Cairn));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Machines));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::MergeQueue));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Finalizers));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Claims));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Apis));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Egglog));

    let machines = serde_json::json!({
        "machines": [{ "machine": "hidden-host", "health": "available", "draining": false }]
    });
    let claims = serde_json::json!({
        "claims": [{
            "scope": { "target": { "repository": "hidden/repo" } },
            "holder": { "tool": "antigravity", "host": "hidden-host" },
            "fence": 77,
            "purpose": "hidden-claim"
        }]
    });
    let finalizers = serde_json::json!({
        "att-hidden": { "phase": { "phase": "finalizer_stuck" }, "pending": ["worktree_pruned"] }
    });
    let slurm = slurm_xss_fixture();
    let cairn = cairn_xss_fixture();
    let data = crate::cockpit::RenderData {
        service_label: "kiln-desktop",
        can_mutate: true,
        machines_json: Some(&machines),
        claims_json: Some(&claims),
        finalizers_json: Some(&finalizers),
        slurm_json: Some(&slurm),
        cairn_json: Some(&cairn),
        head_rv: 88,
        run_count: 4,
        ..crate::cockpit::RenderData::default()
    };
    let page = crate::cockpit::render_html_full(&data, &modules);
    assert_eq!(page.status, 200);
    let text = String::from_utf8(page.body).unwrap_or_default();
    assert_slurm_cairn_rendered_and_escaped(&text);
}

#[test]
fn slurm_unconfigured_and_empty_cairn_render_cleanly() {
    let unconfigured = serde_json::json!({
        "configured": false,
        "enabled": false,
        "active_jobs": 0,
        "max_in_flight": 0,
        "partitions": [],
        "jobs": []
    });
    let slurm_html = crate::cockpit::render_slurm_section(Some(&unconfigured));
    assert!(slurm_html.contains("SLURM CLUSTER &amp; QUEUE"));
    assert!(slurm_html.contains("Slurm cluster not configured"));
    assert!(slurm_html.contains("UNCONFIGURED"));

    let slurm_none_html = crate::cockpit::render_slurm_section(None);
    assert!(slurm_none_html.contains("Slurm cluster not configured"));

    let slurm_malformed = serde_json::json!({
        "configured": true,
        "partitions": "not-an-array",
        "jobs": 12345
    });
    let slurm_malformed_html = crate::cockpit::render_slurm_section(Some(&slurm_malformed));
    assert!(slurm_malformed_html.contains("No Slurm partitions reported."));
    assert!(slurm_malformed_html.contains("No active or recent Slurm jobs."));

    let cairn_empty = serde_json::json!({ "projects": [] });
    let cairn_empty_html = crate::cockpit::render_cairn_section(Some(&cairn_empty));
    assert!(cairn_empty_html.contains("CAIRN PROJECTS (0)"));
    assert!(cairn_empty_html.contains("No Cairn projects reported"));

    let cairn_none_html = crate::cockpit::render_cairn_section(None);
    assert!(cairn_none_html.contains("Cairn projects telemetry unavailable."));

    let cairn_bad = serde_json::json!("not-an-object");
    assert!(
        crate::cockpit::render_cairn_section(Some(&cairn_bad))
            .contains("No Cairn projects reported")
    );
}
