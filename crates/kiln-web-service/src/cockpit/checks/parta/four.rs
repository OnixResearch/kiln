fn rich_merge_train_events() -> serde_json::Value {
    serde_json::json!([
        { "kind": "enqueued", "pr_numbers": [90], "details": "event-1-dropped" },
        { "kind": "enqueued", "pr_numbers": [91], "details": "event-2-kept" },
        { "kind": "batch_planned", "pr_numbers": [99], "details": "event-3-kept" },
        { "kind": "paused", "actor": "ops", "details": "event-4-kept" },
        { "kind": "batch_landed", "pr_numbers": [95], "details": "event-5-kept" },
        {
            "kind": "logic_conflict_kickback",
            "pr_numbers": [101, 102],
            "actor": "kiln-fleet",
            "details": "conflict<script>alert('ev')</script>",
            "conflicts": [{ "path": "src/<script>c</script>.rs", "line": 42 }]
        }
    ])
}

fn rich_merge_train_queue() -> serde_json::Value {
    serde_json::json!([
        {
            "position": 1,
            "entry": {
                "pr_number": 101,
                "author": "bob<script>alert('author')</script>",
                "fifo_skips": 0,
                "touched_paths": ["Cargo.lock", "crates/foo/src/<script>path</script>.rs", "README.md"]
            }
        },
        {
            "position": 2,
            "entry": {
                "pr_number": 102,
                "author": "carol",
                "fifo_skips": 3,
                "touched_paths": ["crates/bar/src/lib.rs"]
            }
        }
    ])
}

fn rich_merge_train_metrics() -> serde_json::Value {
    serde_json::json!({
        "enqueued_total": 14,
        "landed_total": 9,
        "batch_ci_runs_total": 6,
        "conflict_aware_reorders_total": 4,
        "mechanical_autofix_total": 2,
        "logic_kickback_total": 1,
        "bisect_ejected_total": 1,
        "interacting_pair_ejected_total": 1,
        "target_drift_invalidations_total": 3
    })
}

fn rich_merge_train_fixture() -> serde_json::Value {
    serde_json::json!({
        "schema_version": 1,
        "repository": "onixresearch/kiln",
        "target_branch": "dev",
        "target_base_sha": "0123456789abcdef9999",
        "paused": true,
        "paused_by": "ops<script>alert('by')</script>",
        "paused_reason": "deploy<script>alert('reason')</script>",
        "paused_at_ms": 12345,
        "active_batch": {
            "batch_id": "mtb-42",
            "repository": "onixresearch/kiln",
            "target_branch": "dev",
            "base_sha": "0123456789abcdef",
            "is_bisect_probe": true,
            "conflict_iterations": 1,
            "entries": [{
                "pr_number": 99,
                "author": "alice<script>alert('inflight')</script>",
                "fifo_skips": 0,
                "touched_paths": ["crates/a/<script>x</script>.rs"]
            }]
        },
        "bisect": {
            "root_batch_id": "mtb-41",
            "base_sha": "0123456789abcdef",
            "phase": { "kind": "probing_left" },
            "deferred": []
        },
        "queue": rich_merge_train_queue(),
        "metrics": rich_merge_train_metrics(),
        "policy": {
            "grouping_mode": "conflict_aware",
            "max_batch_size": 5,
            "max_fifo_skips": 3,
            "allowlist_rules_count": 2
        },
        "next_batch_preview": {
            "planned_prs": [101, 103],
            "skipped_prs": [{
                "pr_number": 102,
                "overlapping_paths": ["crates/<script>overlap</script>.rs"],
                "overlapping_prs": [101],
                "fifo_skips": 3,
                "is_barrier": true
            }],
            "barrier_pr": 102,
            "wait_remaining_ms": 0,
            "flush_ready": true
        },
        "recent_events": rich_merge_train_events()
    })
}

fn assert_rich_merge_queue_body(text: &str) {
    assert!(text.contains("MERGE QUEUE"));
    assert!(text.contains("onixresearch/kiln -&gt; dev @ 0123456789ab"));
    assert!(text.contains("PAUSED"));
    assert!(text.contains("CONFLICT-AWARE"));
    assert!(text.contains("BISECT: probing_left"));
    assert!(text.contains("PROBE BATCH mtb-42 (1 PRs)"));
    assert!(text.contains("NEXT BATCH PREVIEW"));
    assert!(text.contains("planned: #101, #103"));
    assert!(text.contains("BARRIER: #102"));
    assert!(text.contains("FLUSH READY"));
    assert!(text.contains("enqueued:14 · landed:9 · ci_runs:6 · reorders:4"));
    assert!(text.contains("ejected:2 · drift:3"));
    assert!(text.contains("BISECTING"));
    assert!(text.contains("#99"));
    assert!(text.contains("#101"));
    assert!(text.contains("#102"));
    assert!(
        text.contains("3 (Cargo.lock, crates/foo/src/&lt;script&gt;path&lt;/script&gt;.rs, +1)")
    );
    assert!(text.contains("value=\"merge_train_resume\""));
    assert!(!text.contains("value=\"merge_train_flush\""));
    assert!(text.contains("TRAIN PAUSED"));
    assert!(text.contains("value=\"merge_train_dequeue\""));
    assert!(text.contains("value=\"merge_train_move_top\""));
    assert!(text.contains("RECENT EVENTS (LAST 5)"));
    assert!(text.contains("event-2-kept"));
    assert!(text.contains("event-5-kept"));
    assert!(!text.contains("event-1-dropped"));
}

fn assert_rich_merge_queue_omissions_and_xss(text: &str) {
    assert!(!text.contains("ENROLLED MACHINES"));
    assert!(!text.contains("hidden-host"));
    assert!(!text.contains("SLURM CLUSTER &amp; QUEUE"));
    assert!(!text.contains("CAIRN PROJECTS"));
    assert!(!text.contains("LIFECYCLE FINALIZERS"));
    assert!(!text.contains("ACTIVE FLEET CLAIMS"));
    assert!(!text.contains("LIVE CONTROL APIS"));
    assert!(!text.contains("EGGLOG FORMAL PROOF RUNNER"));
    assert!(!text.contains("<script"));
    assert!(text.contains("ops&lt;script&gt;alert(&#x27;by&#x27;)&lt;/script&gt;"));
    assert!(text.contains("deploy&lt;script&gt;alert(&#x27;reason&#x27;)&lt;/script&gt;"));
    assert!(text.contains("alice&lt;script&gt;alert(&#x27;inflight&#x27;)&lt;/script&gt;"));
    assert!(text.contains("bob&lt;script&gt;alert(&#x27;author&#x27;)&lt;/script&gt;"));
    assert!(text.contains("crates/&lt;script&gt;overlap&lt;/script&gt;.rs"));
    assert!(text.contains("conflict&lt;script&gt;alert(&#x27;ev&#x27;)&lt;/script&gt;"));
    assert!(text.contains("src/&lt;script&gt;c&lt;/script&gt;.rs:42"));
}

#[test]
fn merge_queue_only_subset_renders_rich_status_and_escapes_xss() {
    let modules = crate::cockpit::CockpitModules::from_query(Some("modules=merge_queue"));
    assert!(modules.is_enabled(crate::cockpit::CockpitModule::MergeQueue));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Machines));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Slurm));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Cairn));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Finalizers));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Claims));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Apis));
    assert!(!modules.is_enabled(crate::cockpit::CockpitModule::Egglog));

    let machines = serde_json::json!({
        "machines": [{ "machine": "hidden-host", "health": "available", "draining": false }]
    });
    let merge_train = rich_merge_train_fixture();
    let data = crate::cockpit::RenderData {
        service_label: "kiln-desktop",
        can_mutate: true,
        machines_json: Some(&machines),
        merge_train_json: Some(&merge_train),
        head_rv: 77,
        run_count: 2,
        ..crate::cockpit::RenderData::default()
    };
    let page = crate::cockpit::render_html_full(&data, &modules);
    assert_eq!(page.status, 200);
    let text = String::from_utf8(page.body).unwrap_or_default();
    assert_rich_merge_queue_body(&text);
    assert_rich_merge_queue_omissions_and_xss(&text);
}

#[test]
fn merge_queue_active_strict_fifo_empty_and_malformed_render_cleanly() {
    let active_empty = serde_json::json!({
        "repository": "onixresearch/kiln",
        "target_branch": "dev",
        "target_base_sha": null,
        "paused": false,
        "active_batch": null,
        "bisect": null,
        "queue": [],
        "metrics": {},
        "policy": { "grouping_mode": "strict_fifo", "max_batch_size": 4, "max_fifo_skips": 2 },
        "recent_events": []
    });
    let html = crate::cockpit::render_merge_queue_section(Some(&active_empty));
    assert!(html.contains("MERGE QUEUE"));
    assert!(html.contains("ACTIVE"));
    assert!(html.contains("STRICT FIFO"));
    assert!(html.contains("IDLE"));
    assert!(html.contains("value=\"merge_train_pause\""));
    assert!(!html.contains("value=\"merge_train_flush\""));
    assert!(html.contains("Merge queue is empty."));
    assert!(html.contains("No recent merge train events."));

    assert!(
        crate::cockpit::render_merge_queue_section(None)
            .contains("Merge train status unavailable.")
    );
    let malformed = serde_json::json!("not-an-object");
    assert!(
        crate::cockpit::render_merge_queue_section(Some(&malformed))
            .contains("Merge train status unavailable.")
    );
}
