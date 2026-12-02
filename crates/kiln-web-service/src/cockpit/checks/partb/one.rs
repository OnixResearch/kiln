fn slurm_ready_fixture() -> serde_json::Value {
    serde_json::json!({
        "configured": true,
        "enabled": true,
        "default_partition": "cpu",
        "allowed_partitions": ["cpu"],
        "active_jobs": 0,
        "max_in_flight": 4
    })
}

fn cairn_escape_fixture() -> serde_json::Value {
    serde_json::json!({
        "projects": [
            {
                "repository": "onixresearch/kiln",
                "name": "kiln",
                "checkout": "/srv/kiln",
                "mode": "dispatchable",
                "open_changes": 2
            },
            {
                "repository": "evil/repo\"<script>alert('xss')</script>",
                "name": "evil",
                "checkout": "/srv/evil",
                "mode": "manual",
                "open_changes": 1
            }
        ],
        "changes": [{
            "repository": "onixresearch/kiln",
            "change_id": "open-task",
            "stage": "ready",
            "archived": false,
            "task_done": 1,
            "task_total": 3,
            "depends_on": []
        }]
    })
}

#[test]
fn cairn_section_renders_sync_and_slurm_dag_forms_safely_escaped() {
    let cairn = cairn_escape_fixture();
    let slurm = slurm_ready_fixture();
    let op_cap = kiln_core::fleet::action_witnesses::prove_operator_capability(true, true).ok();
    let slurm_ready = crate::cockpit::views::batchfmt::extract_slurm_readiness(Some(&slurm));
    let slurm_parts = crate::cockpit::views::batchfmt::extract_slurm_partition_names(Some(&slurm));
    let html = crate::cockpit::specs::board::render_cairn_section_with_options(
        op_cap.as_ref(),
        Some(&cairn),
        slurm_ready.as_ref(),
        &slurm_parts,
        "",
    );
    assert!(html.contains("<form method=\"post\" action=\"/cockpit/action\""));
    assert!(html.contains("name=\"action\" value=\"cairn_sync_all\""));
    assert!(html.contains("Sync All Enrolled Cairns"));
    assert!(html.contains("name=\"action\" value=\"slurm_launch_cairn_dag\""));
    assert!(html.contains("name=\"repository\" value=\"onixresearch/kiln\""));
    assert!(html.contains("name=\"agent_kind\""));
    assert!(html.contains("<option value=\"omp\" selected>omp</option>"));
    assert!(html.contains("<option value=\"claude\">claude</option>"));
    assert!(html.contains("<option value=\"codex\">codex</option>"));
    assert!(html.contains("<option value=\"agy\">agy</option>"));
    assert!(html.contains("type=\"checkbox\" name=\"dry_run\" value=\"true\""));
    assert!(html.contains("Launch Slurm DAG"));
    assert!(!html.contains("Launch Slurm DAG (omp)"));
    assert!(!html.contains("<script"));
    assert!(!html.contains("onclick"));
    assert!(!html.contains("onchange"));
    assert!(!html.contains("javascript:"));
    assert!(html.contains("evil/repo&quot;&lt;script&gt;alert(&#x27;xss&#x27;)&lt;/script&gt;"));
    assert!(!html.contains("name=\"repository\" value=\"evil/"));
    let empty_html = crate::cockpit::render_cairn_section(None);
    assert!(!empty_html.contains("name=\"action\" value=\"cairn_sync_all\""));
    assert!(!empty_html.contains("slurm_launch_cairn_dag"));
    assert!(
        !crate::cockpit::CockpitModules::default_enabled()
            .is_enabled(crate::cockpit::CockpitModule::Egglog)
    );
}

#[test]
fn cairn_section_omits_launch_form_when_all_tasks_completed() {
    let slurm = slurm_ready_fixture();
    let op_cap = kiln_core::fleet::action_witnesses::prove_operator_capability(true, true).ok();
    let slurm_ready = crate::cockpit::views::batchfmt::extract_slurm_readiness(Some(&slurm));
    let slurm_parts = crate::cockpit::views::batchfmt::extract_slurm_partition_names(Some(&slurm));
    let all_done = serde_json::json!({
        "projects": [{
            "name": "onix-core",
            "repository": "onixcomputer/onix-core",
            "checkout": "/srv/onix-core",
            "mode": "dispatchable",
            "open_changes": 1,
            "tasks_done": 60,
            "tasks_total": 60
        }],
        "changes": [{
            "repository": "onixcomputer/onix-core",
            "change_id": "done-only",
            "stage": "ready",
            "archived": false,
            "task_done": 60,
            "task_total": 60,
            "depends_on": []
        }]
    });
    let done_html = crate::cockpit::specs::board::render_cairn_section_with_options(
        op_cap.as_ref(),
        Some(&all_done),
        slurm_ready.as_ref(),
        &slurm_parts,
        "",
    );
    assert!(
        !done_html.contains("slurm_launch_cairn_dag"),
        "all-completed project must not expose Launch Slurm DAG form:\n{done_html}"
    );
    assert!(done_html.contains("ALL TASKS DONE"), "{done_html}");
}

fn csp_fixtures() -> (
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
            "pause": { "Paused": { "reason": "deploy" } }
        }]
    });
    let slurm = serde_json::json!({
        "configured": true,
        "enabled": true,
        "cluster": "onix",
        "partitions": [{ "name": "batch", "state": "UP", "nodes_total": 2 }],
        "jobs": [{ "external_ref": "1", "name": "job", "partition": "batch", "state": "RUNNING" }]
    });
    let merge_train = serde_json::json!({
        "repository": "onixresearch/kiln",
        "target_branch": "dev",
        "paused": false,
        "queue": [{ "position": 1, "entry": { "pr_number": 42, "author": "alice", "touched_paths": ["a/b.rs"] } }],
        "recent_events": [{ "kind": "batch_planned", "pr_numbers": [42] }]
    });
    let finalizers = serde_json::json!({
        "att-1": { "phase": { "phase": "finalizer_stuck" }, "pending": ["worktree_pruned"] }
    });
    (machines, slurm, merge_train, finalizers)
}

#[test]
fn html_is_strict_csp_compliant_with_external_css_favicon_and_clean_vocabulary() {
    let all_modules = crate::cockpit::CockpitModules::default_enabled().with_egglog(true);
    let (machines, slurm, merge_train, finalizers) = csp_fixtures();
    let data = crate::cockpit::RenderData {
        service_label: "kiln-desktop",
        can_mutate: true,
        machines_json: Some(&machines),
        finalizers_json: Some(&finalizers),
        slurm_json: Some(&slurm),
        merge_train_json: Some(&merge_train),
        head_rv: 10,
        run_count: 1,
        notice: Some("test notice"),
        egglog_result: Some("{\"verdict\":\"Verified\"}"),
        ..crate::cockpit::RenderData::default()
    };
    let page = crate::cockpit::render_html_full(&data, &all_modules);
    assert_eq!(page.status, 200);
    let csp = page
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-security-policy"))
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    assert!(csp.contains("style-src 'self'"), "{csp}");
    assert!(csp.contains("script-src 'none'"), "{csp}");
    assert!(csp.contains("form-action 'self'"), "{csp}");

    let html = String::from_utf8(page.body).unwrap_or_default();
    assert!(!html.contains("<style"), "inline <style> violates CSP");
    assert!(!html.contains("style=\""), "inline style attr violates CSP");
    assert!(!html.contains("<script"), "inline <script> violates CSP");
    assert!(html.contains("<link rel=\"icon\" type=\"image/svg+xml\" href=\"/favicon.svg\">"));
    assert!(html.contains("<link rel=\"stylesheet\" href=\"/identity.css\">"));
    assert!(html.contains("<link rel=\"stylesheet\" href=\"/cockpit.css\">"));
    assert!(html.contains("<div class=\"tbl-wrap\"><table class=\"tbl\">"));
    let lower = html.to_ascii_lowercase();
    assert!(!lower.contains("cordon"), "stale cordon vocabulary in HTML");
    assert!(
        !lower.contains("pause/drain/pause"),
        "duplicated pause verb in APIs section"
    );
    assert!(html.contains("pause/drain/dispatch/finalizer/claim/merge-train/cairn/slurm/egglog"));
}
