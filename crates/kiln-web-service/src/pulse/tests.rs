use std::collections::BTreeMap;

use serde_json::json;

use super::core::{
    AiSubscriptionSummary, DEPLOY_RECEIPT_SCHEMA, DeployReceiptSummary, DrmGpuReading,
    FLEET_PULSE_SCHEMA, FleetPulseSnapshot, HostPulseSummary, LatticeNodeStage, LatticeRunSummary,
    LocalHostTelemetry, MAX_ACTIVE_AGENTS, MAX_AI_SUBSCRIPTIONS, MAX_DEPLOY_RECEIPTS,
    MAX_LATTICE_RUNS, MAX_PULSE_HOSTS, MAX_SWARM_NEWS, MAX_TOUCHED_SAMPLE, PulseInputs,
    RawReceiptInput, SHIP_RECEIPT_SCHEMA, SlurmNodeRecord, SwarmNewsSummary,
    apply_lattice_run_show_details, apply_lattice_run_show_summary, build_compute_capacity,
    build_pulse_snapshot, bytes_to_mib, classify_lattice_node_phase, classify_local_model_cmdline,
    classify_local_model_process, compute_active_stage, compute_config_synced,
    compute_offload_recommendation, count_active_agents_by_host, expand_slurm_hostlist,
    extract_http_response_body, format_epoch_ms_rfc3339_utc, is_safe_workflow_filename,
    is_vmm_process_name, parse_active_agents, parse_and_sort_deploy_receipts,
    parse_lattice_run_json, parse_lattice_run_show_nodes, parse_lattice_run_show_summary,
    parse_lattice_runs_list_output, parse_sinfo_output, parse_swarm_news_json, parse_sysfs_u64,
    parse_underclass_monitor_json, parse_workflow_ncl_node_titles, path_basename,
    sanitize_subscription_label, sanitize_swarm_author, select_primary_drm_gpu,
};

#[test]
fn claims_project_to_active_agents_and_per_host_counts() -> Result<(), String> {
    let observed_at_ms = 1_796_506_000_000_u64;
    let claims = json!({
        "claims": [
            {
                "identity": "claim-aspen3-1",
                "scope": {
                    "target": { "repository": "onixresearch/noble-lang" },
                    "path": { "path": "crates/noble-pcc" }
                },
                "extra_scopes": [
                    { "target": { "repository": "onixresearch/noble-lang" }, "path": { "path": "kernels" } },
                    { "target": { "repository": "onixresearch/noble-lang" }, "path": { "path": "crates/noble-ssa" } }
                ],
                "touched": [
                    "crates/noble-pcc/src/lib.rs",
                    "crates/noble-pcc/src/a.rs",
                    "crates/noble-pcc/src/b.rs",
                    "crates/noble-pcc/src/c.rs",
                    "crates/noble-pcc/src/d.rs",
                    "crates/noble-pcc/src/e.rs"
                ],
                "holder": { "tool": "antigravity", "host": "aspen3", "session": "sess-aspen3" },
                "purpose": "Round 5 swarm",
                "fence": 4150,
                "expires_ms": observed_at_ms + 360_000,
                "state": "open",
                "renew_count": 2
            },
            {
                "identity": "claim-desktop-1",
                "scope": {
                    "target": { "machine": "britton-desktop" },
                    "path": "whole"
                },
                "holder": { "tool": "omp", "host": "britton-desktop", "session": "sess-desk" },
                "purpose": "Host deploy",
                "fence": 4161,
                "expires_ms": observed_at_ms + 90_000,
                "state": "open",
                "renew_count": 0
            },
            {
                "identity": "claim-released-ignored",
                "scope": {
                    "target": { "repository": "onixresearch/kiln" },
                    "path": { "path": "crates/kiln-core" }
                },
                "holder": { "tool": "codex", "host": "aspen3", "session": "sess-old" },
                "purpose": "Already released",
                "fence": 4000,
                "expires_ms": observed_at_ms + 90_000,
                "state": "released"
            }
        ]
    });
    let machines = json!({
        "machines": [
            {
                "machine": "aspen3",
                "health": "available",
                "draining": false,
                "sessions": 3,
                "pressure": { "cpu_permille": 420, "memory_permille": 615, "gpu_permille": 850 }
            },
            {
                "machine": "britton-desktop",
                "health": "available",
                "draining": false,
                "sessions": 1,
                "pressure": { "cpu_permille": 120, "memory_permille": 300 }
            }
        ]
    });

    let mut cas_map = BTreeMap::new();
    cas_map.insert("aspen3".to_owned(), true);
    cas_map.insert("britton-desktop".to_owned(), true);

    let local = LocalHostTelemetry {
        hostname: Some("britton-desktop".to_owned()),
        active_vms: 2,
        gpu_util_pct: Some(37),
        vram_used_mib: Some(4096),
        vram_total_mib: Some(24576),
        gtt_used_mib: None,
        gtt_total_mib: None,
        local_models_running: Vec::new(),
        current_system_gen: Some("abc-nixos-system-britton-desktop".to_owned()),
    };

    let snap = build_pulse_snapshot(PulseInputs {
        observed_at_ms,
        claims_json: Some(&claims),
        machines_json: Some(&machines),
        cas_online_by_host: &cas_map,
        local: &local,
        swarm_news: Vec::new(),
        deploy_receipts: Vec::new(),
        lattice_runs: Vec::new(),
        ai_subscriptions: Vec::new(),
        slurm_nodes: Vec::new(),
    });

    assert_eq!(snap.schema, FLEET_PULSE_SCHEMA);
    assert_eq!(snap.observed_at_ms, observed_at_ms);
    assert_eq!(snap.active_agents.len(), 2);

    let first = snap
        .active_agents
        .first()
        .ok_or_else(|| "missing first agent".to_owned())?;
    assert_eq!(first.claim_id, "claim-desktop-1");
    assert_eq!(first.host, "britton-desktop");
    assert_eq!(first.target, "britton-desktop");
    assert_eq!(first.primary_path, ".");
    assert_eq!(first.expires_in_secs, 90);

    let second = snap
        .active_agents
        .get(1)
        .ok_or_else(|| "missing second agent".to_owned())?;
    assert_eq!(second.claim_id, "claim-aspen3-1");
    assert_eq!(second.extra_scope_count, 2);
    assert_eq!(second.touched_count, 6);
    assert_eq!(second.touched_sample.len(), MAX_TOUCHED_SAMPLE);
    assert_eq!(second.renew_count, 2);
    assert_eq!(second.expires_in_secs, 360);

    let aspen3 = snap
        .hosts
        .iter()
        .find(|h| h.host == "aspen3")
        .ok_or_else(|| "missing aspen3 host".to_owned())?;
    assert_eq!(aspen3.active_agents, 1);
    assert_eq!(aspen3.cpu_pct, Some(42));
    assert_eq!(aspen3.mem_pct, Some(61));
    assert_eq!(aspen3.gpu_util_pct, Some(85));
    assert!(aspen3.cas_http_online);

    let desktop = snap
        .hosts
        .iter()
        .find(|h| h.host == "britton-desktop")
        .ok_or_else(|| "missing britton-desktop host".to_owned())?;
    assert_eq!(desktop.active_agents, 1);
    assert_eq!(desktop.active_vms, 2);
    assert_eq!(desktop.gpu_util_pct, Some(37));
    assert_eq!(desktop.vram_used_mib, Some(4096));
    assert_eq!(desktop.vram_total_mib, Some(24576));
    assert_eq!(
        desktop.current_system_gen.as_deref(),
        Some("abc-nixos-system-britton-desktop")
    );
    Ok(())
}

#[test]
fn healthy_host_with_passing_smoke_is_config_synced_not_bogus_drifted() -> Result<(), String> {
    let machines = json!({
        "machines": [
            {
                "machine": "aspen1",
                "health": "available",
                "draining": false,
                "drift": {
                    "state": "drifted",
                    "expected_generation": 276,
                    "observed_generation": 0
                }
            },
            {
                "machine": "aspen2",
                "health": "available",
                "draining": false,
                "drift": { "state": "drifted" }
            },
            {
                "machine": "aspen3",
                "health": "available",
                "draining": true,
                "drift": { "state": "synced" }
            }
        ]
    });
    let receipts = vec![
        DeployReceiptSummary {
            schema: DEPLOY_RECEIPT_SCHEMA.to_owned(),
            host: "aspen1".to_owned(),
            service: None,
            timestamp_utc: "2026-12-05T21:30:00Z".to_owned(),
            timestamp_ms: 1_796_506_200_000,
            git_commit: Some("deadbeef".to_owned()),
            fence: Some(4160),
            smoke_passed: true,
            target_gen: Some("/nix/store/111-nixos-system-aspen1".to_owned()),
            receipt_digest: "aaa".to_owned(),
        },
        DeployReceiptSummary {
            schema: DEPLOY_RECEIPT_SCHEMA.to_owned(),
            host: "aspen2".to_owned(),
            service: None,
            timestamp_utc: "2026-12-05T21:29:00Z".to_owned(),
            timestamp_ms: 1_796_506_140_000,
            git_commit: Some("badcafe".to_owned()),
            fence: Some(4159),
            smoke_passed: false,
            target_gen: None,
            receipt_digest: "bbb".to_owned(),
        },
        DeployReceiptSummary {
            schema: DEPLOY_RECEIPT_SCHEMA.to_owned(),
            host: "aspen3".to_owned(),
            service: None,
            timestamp_utc: "2026-12-05T21:28:00Z".to_owned(),
            timestamp_ms: 1_796_506_080_000,
            git_commit: None,
            fence: Some(4158),
            smoke_passed: true,
            target_gen: None,
            receipt_digest: "ccc".to_owned(),
        },
    ];

    let snap = build_pulse_snapshot(PulseInputs {
        observed_at_ms: 1_796_506_300_000,
        claims_json: None,
        machines_json: Some(&machines),
        cas_online_by_host: &BTreeMap::new(),
        local: &LocalHostTelemetry::default(),
        swarm_news: Vec::new(),
        deploy_receipts: receipts,
        lattice_runs: Vec::new(),
        ai_subscriptions: Vec::new(),
        slurm_nodes: Vec::new(),
    });

    let aspen1 = snap
        .hosts
        .iter()
        .find(|h| h.host == "aspen1")
        .ok_or_else(|| "missing aspen1".to_owned())?;
    assert!(aspen1.ready);
    assert!(aspen1.smoke_passed);
    assert!(aspen1.config_synced);
    assert_eq!(
        aspen1.current_system_gen.as_deref(),
        Some("111-nixos-system-aspen1")
    );

    let aspen2 = snap
        .hosts
        .iter()
        .find(|h| h.host == "aspen2")
        .ok_or_else(|| "missing aspen2".to_owned())?;
    assert!(aspen2.ready);
    assert!(!aspen2.smoke_passed);
    assert!(!aspen2.config_synced);

    let aspen3 = snap
        .hosts
        .iter()
        .find(|h| h.host == "aspen3")
        .ok_or_else(|| "missing aspen3".to_owned())?;
    assert!(!aspen3.ready);
    assert!(aspen3.smoke_passed);
    assert!(!aspen3.config_synced);

    assert!(compute_config_synced(true, true));
    assert!(!compute_config_synced(true, false));
    assert!(!compute_config_synced(false, true));
    assert!(!compute_config_synced(false, false));
    Ok(())
}

#[test]
fn deploy_and_ship_receipts_parse_sort_newest_first_and_skip_malformed() -> Result<(), String> {
    let older_deploy = br#"{
        "schema": "kiln.deploy-receipt.v1",
        "host": "britton-desktop",
        "fence": 4100,
        "git_commit": "11111111",
        "prev_gen": "/nix/store/old-nixos-system-britton-desktop",
        "target_gen": "/nix/store/new-nixos-system-britton-desktop",
        "receipt_sha256": "aaaa1111",
        "smoke_passed": true,
        "timestamp_utc": "2026-12-05T19:30:01Z"
    }"#;
    let newer_ship = br#"{
        "schema": "kiln.ship-receipt.v1",
        "mode": "live_execute",
        "verdict": "passed",
        "service": "kiln-web",
        "store_path": "/mantle/store/kiln-web-v2",
        "binary_blake3": "bbbb2222",
        "host": "aspen3",
        "fence": 4160,
        "receipt_digest": "cccc3333",
        "timestamp_utc": "2026-12-05T21:32:13Z"
    }"#;
    let failed_ship = br#"{
        "schema": "kiln.ship-receipt.v1",
        "mode": "live_execute",
        "verdict": "failed",
        "service": "kiln-fleet",
        "store_path": "/mantle/store/kiln-fleet-bad",
        "binary_blake3": "dddd4444",
        "host": "aspen1",
        "fence": 4155,
        "receipt_digest": "eeee5555",
        "timestamp_utc": "2026-12-05T20:15:00Z"
    }"#;
    let malformed = b"{ not valid json !!!";
    let unknown_schema = br#"{"schema": "other.v9", "host": "aspen3"}"#;

    let parsed = parse_and_sort_deploy_receipts(&[
        RawReceiptInput {
            filename: "older.json".to_owned(),
            mtime_ms: 100,
            bytes: older_deploy.to_vec(),
        },
        RawReceiptInput {
            filename: "malformed.json".to_owned(),
            mtime_ms: 999,
            bytes: malformed.to_vec(),
        },
        RawReceiptInput {
            filename: "unknown.json".to_owned(),
            mtime_ms: 999,
            bytes: unknown_schema.to_vec(),
        },
        RawReceiptInput {
            filename: "newer-ship.json".to_owned(),
            mtime_ms: 200,
            bytes: newer_ship.to_vec(),
        },
        RawReceiptInput {
            filename: "failed-ship.json".to_owned(),
            mtime_ms: 150,
            bytes: failed_ship.to_vec(),
        },
    ]);

    assert_eq!(parsed.len(), 3);
    let r0 = parsed.first().ok_or_else(|| "missing r0".to_owned())?;
    let r1 = parsed.get(1).ok_or_else(|| "missing r1".to_owned())?;
    let r2 = parsed.get(2).ok_or_else(|| "missing r2".to_owned())?;

    assert_eq!(r0.schema, SHIP_RECEIPT_SCHEMA);
    assert_eq!(r0.host, "aspen3");
    assert_eq!(r0.service.as_deref(), Some("kiln-web"));
    assert!(r0.smoke_passed);

    assert_eq!(r1.schema, SHIP_RECEIPT_SCHEMA);
    assert_eq!(r1.host, "aspen1");
    assert!(!r1.smoke_passed);

    assert_eq!(r2.schema, DEPLOY_RECEIPT_SCHEMA);
    assert_eq!(r2.host, "britton-desktop");
    assert_eq!(r2.git_commit.as_deref(), Some("11111111"));
    assert!(r2.smoke_passed);

    // Also test disk scan with malformed file skipped fail-closed.
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    std::fs::write(dir.path().join("a.json"), older_deploy).map_err(|e| e.to_string())?;
    std::fs::write(dir.path().join("b.json"), malformed).map_err(|e| e.to_string())?;
    std::fs::write(dir.path().join("c.json"), newer_ship).map_err(|e| e.to_string())?;
    std::fs::write(dir.path().join("ignored.txt"), b"not json").map_err(|e| e.to_string())?;

    let scanned = super::scan_deploy_receipt_dir(dir.path());
    assert_eq!(scanned.len(), 2);
    let first_scanned = scanned
        .first()
        .ok_or_else(|| "missing scanned[0]".to_owned())?;
    assert_eq!(first_scanned.host, "aspen3");
    Ok(())
}

#[test]
fn truncation_caps_enforce_all_bounds() {
    let claim_rows: Vec<serde_json::Value> = (0..(MAX_ACTIVE_AGENTS + 20))
        .map(|i| {
            json!({
                "identity": format!("claim-{i:04}"),
                "scope": { "target": { "repository": "onixresearch/kiln" }, "path": { "path": "crates/a" } },
                "holder": { "tool": "antigravity", "host": "aspen3", "session": format!("s-{i}") },
                "fence": 1000 + i as u64,
                "state": "open"
            })
        })
        .collect();
    let claims = json!({ "claims": claim_rows });

    let machine_rows: Vec<serde_json::Value> = (0..(MAX_PULSE_HOSTS + 10))
        .map(|i| {
            json!({
                "machine": format!("host-{i:03}"),
                "health": "available",
                "draining": false
            })
        })
        .collect();
    let machines = json!({ "machines": machine_rows });

    let swarm_news: Vec<SwarmNewsSummary> = (0..(MAX_SWARM_NEWS + 10))
        .map(|i| SwarmNewsSummary {
            article_num: 2000 + i as u64,
            group: "bots.announce".to_owned(),
            author: "agent".to_owned(),
            subject: format!("subject {i}"),
            posted_at: "2026-12-05T21:00:00Z".to_owned(),
            snippet: "body".to_owned(),
        })
        .collect();

    let deploy_receipts: Vec<DeployReceiptSummary> = (0..(MAX_DEPLOY_RECEIPTS + 10))
        .map(|i| DeployReceiptSummary {
            schema: DEPLOY_RECEIPT_SCHEMA.to_owned(),
            host: "britton-desktop".to_owned(),
            service: None,
            timestamp_utc: "2026-12-05T21:00:00Z".to_owned(),
            timestamp_ms: 1_796_500_000_000 + i as u64,
            git_commit: None,
            fence: Some(i as u64),
            smoke_passed: true,
            target_gen: None,
            receipt_digest: format!("dig-{i:03}"),
        })
        .collect();

    let lattice_runs: Vec<LatticeRunSummary> = (0..(MAX_LATTICE_RUNS + 10))
        .map(|i| LatticeRunSummary {
            run_id: format!("run-{i:03}"),
            workflow: "kiln-ship-mantle".to_owned(),
            verdict: "passed".to_owned(),
            nodes_passed: 9,
            nodes_total: 9,
            observed_at_ms: 1_796_500_000_000 + i as u64,
            duration_ms: Some(1200),
            finished_at: None,
            active_stage: "complete".to_owned(),
            nodes: Vec::new(),
        })
        .collect();

    let snap = build_pulse_snapshot(PulseInputs {
        observed_at_ms: 1_796_506_000_000,
        claims_json: Some(&claims),
        machines_json: Some(&machines),
        cas_online_by_host: &BTreeMap::new(),
        local: &LocalHostTelemetry::default(),
        swarm_news,
        deploy_receipts,
        lattice_runs,
        ai_subscriptions: Vec::new(),
        slurm_nodes: Vec::new(),
    });

    assert_eq!(snap.active_agents.len(), MAX_ACTIVE_AGENTS);
    assert_eq!(snap.hosts.len(), MAX_PULSE_HOSTS);
    assert_eq!(snap.swarm_news.len(), MAX_SWARM_NEWS);
    assert_eq!(snap.deploy_receipts.len(), MAX_DEPLOY_RECEIPTS);
    assert_eq!(snap.lattice_runs.len(), MAX_LATTICE_RUNS);
}

#[test]
fn sse_fleet_pulse_frame_encodes_and_roundtrips_cleanly() -> Result<(), String> {
    let snap = build_pulse_snapshot(PulseInputs {
        observed_at_ms: 1_796_506_400_000,
        claims_json: None,
        machines_json: None,
        cas_online_by_host: &BTreeMap::new(),
        local: &LocalHostTelemetry {
            hostname: Some("britton-desktop".to_owned()),
            active_vms: 1,
            gpu_util_pct: Some(12),
            vram_used_mib: Some(2048),
            vram_total_mib: Some(16384),
            gtt_used_mib: Some(512),
            gtt_total_mib: Some(32768),
            local_models_running: vec!["ollama".to_owned()],
            current_system_gen: Some("gen-42".to_owned()),
        },
        swarm_news: Vec::new(),
        deploy_receipts: Vec::new(),
        lattice_runs: Vec::new(),
        ai_subscriptions: Vec::new(),
        slurm_nodes: Vec::new(),
    });

    let payload = crate::server::bus::sse::encode_fleet_pulse_payload(&snap);
    assert!(!payload.contains('\n'));
    let mut frame_bytes = Vec::new();
    crate::server::bus::sse::write_frame(
        &mut frame_bytes,
        super::PULSE_SSE_EVENT,
        payload.as_bytes(),
    )
    .map_err(|e| e.to_string())?;
    let frame = String::from_utf8(frame_bytes).map_err(|e| e.to_string())?;
    assert!(frame.starts_with("event: fleet_pulse\ndata: "));
    assert!(frame.ends_with("\n\n"));

    let data_line = frame
        .strip_prefix("event: fleet_pulse\ndata: ")
        .and_then(|s| s.strip_suffix("\n\n"))
        .ok_or_else(|| "unexpected SSE frame format".to_owned())?;
    let decoded: FleetPulseSnapshot = serde_json::from_str(data_line).map_err(|e| e.to_string())?;
    assert_eq!(decoded, snap);
    assert_eq!(decoded.schema, FLEET_PULSE_SCHEMA);
    Ok(())
}

#[test]
fn swarm_news_lattice_and_sysfs_parsers_handle_valid_and_invalid_inputs() -> Result<(), String> {
    let news_bytes = br#"[
        {"number": 2092, "from": "agent-a", "subject": "Older", "date": "Sat, 5 Dec 2026 20:00:00 +0000", "body": "First line\nSecond line"},
        {"number": 2094, "from": "agent-b", "subject": "Newer", "date": "Sat, 5 Dec 2026 21:32:27 +0000", "body": "Phase 6 start"}
    ]"#;
    let news = parse_swarm_news_json(news_bytes, "bots.announce");
    assert_eq!(news.len(), 2);
    let newest = news.first().ok_or_else(|| "missing news[0]".to_owned())?;
    assert_eq!(newest.article_num, 2094);
    assert_eq!(newest.author, "agent-b");
    assert_eq!(newest.subject, "Newer");

    assert!(parse_swarm_news_json(b"not-json", "bots.announce").is_empty());
    assert!(parse_active_agents(&json!("not-an-object"), 1000).is_empty());

    let run = parse_lattice_run_json(
        br#"{"run_id":"r1","workflow":"kiln-coevolution-gate","verdict":"passed","nodes_passed":10,"nodes_total":10,"observed_at_ms":1796506000000,"duration_ms":4200}"#,
        0,
    )
    .ok_or_else(|| "expected valid lattice run".to_owned())?;
    assert_eq!(run.workflow, "kiln-coevolution-gate");
    assert_eq!(run.nodes_passed, 10);
    assert_eq!(run.nodes_total, 10);
    assert!(parse_lattice_run_json(b"{bad", 0).is_none());

    assert!(is_vmm_process_name("cloud-hypervisor\n"));
    assert!(is_vmm_process_name("qemu-system-x86_64"));
    assert!(is_vmm_process_name("chaoscontrol-vmm"));
    assert!(!is_vmm_process_name("rustc"));

    assert_eq!(parse_sysfs_u64("42\n"), Some(42));
    assert_eq!(parse_sysfs_u64("not-a-num"), None);
    assert_eq!(bytes_to_mib(4 * 1024 * 1024), 4);
    assert_eq!(
        path_basename("/nix/store/xyz-nixos-system-aspen3/"),
        Some("xyz-nixos-system-aspen3".to_owned())
    );
    assert_eq!(path_basename("   "), None);
    Ok(())
}

#[test]
fn parse_lattice_runs_list_sorts_numerically_caps_and_rejects_malformed() -> Result<(), String> {
    let mut lines = vec![
        "".to_owned(),
        "garbage header without pipes".to_owned(),
        "run abc | kiln-ship-mantle | succeeded | attrs={}".to_owned(),
        "job 999 | kiln-ship-mantle | succeeded | attrs={}".to_owned(),
        "run 50 |  | succeeded | attrs={}".to_owned(),
        "run 51 | kiln-ship-mantle |   | attrs={}".to_owned(),
        "run 9 | kiln-test-loop | running | attrs={}".to_owned(),
        "run 99 | kiln-test-loop | failed | attrs={}".to_owned(),
        "run 100 | kiln-ship-mantle | succeeded | attrs={}".to_owned(),
    ];
    for id in 108..=121_u64 {
        let status = if id % 2 == 0 { "failed" } else { "succeeded" };
        let wf = if id >= 120 {
            "kiln-coevolution-gate"
        } else {
            "kiln-ship-mantle"
        };
        lines.push(format!("run {id} | {wf} | {status} | attrs={{}}"));
    }
    let output = lines.join("\n");

    let runs = parse_lattice_runs_list_output(&output);
    assert_eq!(runs.len(), MAX_LATTICE_RUNS);
    let newest = runs.first().ok_or_else(|| "missing runs[0]".to_owned())?;
    assert_eq!(newest.run_id, "121");
    assert_eq!(newest.workflow, "kiln-coevolution-gate");
    assert_eq!(newest.verdict, "PASS");

    let second = runs.get(1).ok_or_else(|| "missing runs[1]".to_owned())?;
    assert_eq!(second.run_id, "120");
    assert_eq!(second.workflow, "kiln-coevolution-gate");
    assert_eq!(second.verdict, "FAIL");

    let oldest = runs
        .last()
        .ok_or_else(|| "missing runs.last()".to_owned())?;
    assert_eq!(oldest.run_id, "110");

    // Verify numeric descending order (100 before 99 before 9) is preserved through build_pulse_snapshot.
    let small = parse_lattice_runs_list_output(
        "run 9 | wf-a | running | attrs={}\nrun 99 | wf-b | failed | attrs={}\nrun 100 | wf-c | succeeded | attrs={}\n",
    );
    let snap = build_pulse_snapshot(PulseInputs {
        observed_at_ms: 1_796_506_500_000,
        claims_json: None,
        machines_json: None,
        cas_online_by_host: &BTreeMap::new(),
        local: &LocalHostTelemetry::default(),
        swarm_news: Vec::new(),
        deploy_receipts: Vec::new(),
        lattice_runs: small,
        ai_subscriptions: Vec::new(),
        slurm_nodes: Vec::new(),
    });
    let ids: Vec<&str> = snap
        .lattice_runs
        .iter()
        .map(|r| r.run_id.as_str())
        .collect();
    assert_eq!(ids, vec!["100", "99", "9"]);
    let verdicts: Vec<&str> = snap
        .lattice_runs
        .iter()
        .map(|r| r.verdict.as_str())
        .collect();
    assert_eq!(verdicts, vec!["PASS", "FAIL", "RUNNING"]);
    Ok(())
}

#[test]
fn remote_reporting_hosts_config_synced_truth_and_negative_gates() -> Result<(), String> {
    let machines = json!({
        "machines": [
            {
                "machine": "aspen1",
                "health": "available",
                "state": "reporting",
                "draining": false,
                "error": null,
                "drift": { "state": "drifted", "expected_generation": 276, "observed_generation": 0 }
            },
            {
                "machine": "aspen3",
                "health": "available",
                "state": "reporting",
                "draining": false,
                "error": null
            },
            {
                "machine": "host-degraded",
                "health": "available",
                "state": "reporting",
                "draining": false,
                "error": null,
                "drift": { "state": "degraded" }
            },
            {
                "machine": "host-draining",
                "health": "available",
                "state": "reporting",
                "draining": true,
                "error": null
            },
            {
                "machine": "host-errored",
                "health": "available",
                "state": "reporting",
                "draining": false,
                "error": "heartbeat timeout"
            },
            {
                "machine": "host-unready",
                "health": "available",
                "state": "reporting",
                "draining": false,
                "error": null,
                "ready": false
            },
            {
                "machine": "host-smoke-failed",
                "health": "available",
                "state": "reporting",
                "draining": false,
                "error": null,
                "smoke_passed": false
            }
        ]
    });

    let snap = build_pulse_snapshot(PulseInputs {
        observed_at_ms: 1_796_506_600_000,
        claims_json: None,
        machines_json: Some(&machines),
        cas_online_by_host: &BTreeMap::new(),
        local: &LocalHostTelemetry::default(),
        swarm_news: Vec::new(),
        deploy_receipts: Vec::new(),
        lattice_runs: Vec::new(),
        ai_subscriptions: Vec::new(),
        slurm_nodes: Vec::new(),
    });

    let by_name = |name: &str| -> Result<&super::core::HostPulseSummary, String> {
        snap.hosts
            .iter()
            .find(|h| h.host == name)
            .ok_or_else(|| format!("missing host {name}"))
    };

    let aspen1 = by_name("aspen1")?;
    assert!(aspen1.ready);
    assert!(aspen1.smoke_passed);
    assert!(aspen1.config_synced);

    let aspen3 = by_name("aspen3")?;
    assert!(aspen3.ready);
    assert!(aspen3.smoke_passed);
    assert!(aspen3.config_synced);

    assert!(!by_name("host-degraded")?.config_synced);
    assert!(!by_name("host-draining")?.config_synced);
    assert!(!by_name("host-errored")?.config_synced);
    assert!(!by_name("host-unready")?.config_synced);
    assert!(!by_name("host-smoke-failed")?.config_synced);
    Ok(())
}

#[test]
fn machine_targeted_claims_attribute_to_target_host_and_deduplicate() -> Result<(), String> {
    let observed_at_ms = 1_796_506_700_000_u64;
    let claims = json!({
        "claims": [
            {
                "identity": "claim-remote-machine",
                "scope": {
                    "target": { "machine": "aspen3" },
                    "path": { "path": "/var/tmp/redox-llvm-proof-f4152" }
                },
                "holder": { "tool": "omp", "host": "britton-desktop", "session": "s-1" },
                "fence": 4155,
                "state": "open"
            },
            {
                "identity": "claim-self-dedup",
                "scope": {
                    "target": { "machine": "aspen3" },
                    "path": "whole"
                },
                "extra_scopes": [
                    { "target": { "machine": "aspen3" }, "path": { "path": "system" } },
                    { "target": { "machine": "aspen1" }, "path": { "path": "system" } }
                ],
                "holder": { "tool": "antigravity", "host": "aspen3", "session": "s-2" },
                "fence": 4156,
                "state": "open"
            },
            {
                "identity": "claim-repo-plus-extra-machine",
                "scope": {
                    "target": { "repository": "onixresearch/kiln" },
                    "path": { "path": "crates/kiln-web-service" }
                },
                "extra_scopes": [
                    { "target": { "machine": "aspen1" }, "path": { "path": "service" } }
                ],
                "holder": { "tool": "codex", "host": "britton-desktop", "session": "s-3" },
                "fence": 4157,
                "state": "open"
            },
            {
                "identity": "claim-released-ignored",
                "scope": {
                    "target": { "machine": "aspen3" },
                    "path": "whole"
                },
                "holder": { "tool": "omp", "host": "britton-desktop", "session": "s-old" },
                "fence": 4100,
                "state": "released"
            }
        ]
    });
    let machines = json!({
        "machines": [
            { "machine": "aspen1", "health": "available", "state": "reporting", "draining": false, "error": null },
            { "machine": "aspen3", "health": "available", "state": "reporting", "draining": false, "error": null },
            { "machine": "britton-desktop", "health": "available", "state": "reporting", "draining": false, "error": null }
        ]
    });

    let counts = count_active_agents_by_host(Some(&claims), &[]);
    assert_eq!(counts.get("britton-desktop"), Some(&2));
    assert_eq!(counts.get("aspen3"), Some(&2));
    assert_eq!(counts.get("aspen1"), Some(&2));
    assert_eq!(counts.get("onixresearch/kiln"), None);

    let snap = build_pulse_snapshot(PulseInputs {
        observed_at_ms,
        claims_json: Some(&claims),
        machines_json: Some(&machines),
        cas_online_by_host: &BTreeMap::new(),
        local: &LocalHostTelemetry::default(),
        swarm_news: Vec::new(),
        deploy_receipts: Vec::new(),
        lattice_runs: Vec::new(),
        ai_subscriptions: Vec::new(),
        slurm_nodes: Vec::new(),
    });

    let aspen3 = snap
        .hosts
        .iter()
        .find(|h| h.host == "aspen3")
        .ok_or_else(|| "missing aspen3".to_owned())?;
    assert_eq!(aspen3.active_agents, 2);

    let aspen1 = snap
        .hosts
        .iter()
        .find(|h| h.host == "aspen1")
        .ok_or_else(|| "missing aspen1".to_owned())?;
    assert_eq!(aspen1.active_agents, 2);

    let desktop = snap
        .hosts
        .iter()
        .find(|h| h.host == "britton-desktop")
        .ok_or_else(|| "missing britton-desktop".to_owned())?;
    assert_eq!(desktop.active_agents, 2);
    Ok(())
}

#[test]
fn select_primary_drm_gpu_prefers_discrete_vram_and_tiebreaks_deterministically()
-> Result<(), String> {
    assert_eq!(select_primary_drm_gpu(&[]), None);
    assert_eq!(
        select_primary_drm_gpu(&[DrmGpuReading {
            card_name: "card0".to_owned(),
            gpu_util_pct: None,
            vram_used_mib: None,
            vram_total_mib: None,
            gtt_used_mib: None,
            gtt_total_mib: None,
        }]),
        None
    );

    // 2 GiB iGPU on card0 must not shadow 32 GiB discrete GPU on card1 even if card0 is busier.
    let igpu = DrmGpuReading {
        card_name: "card0".to_owned(),
        gpu_util_pct: Some(50),
        vram_used_mib: Some(104),
        vram_total_mib: Some(2048),
        gtt_used_mib: None,
        gtt_total_mib: None,
    };
    let discrete = DrmGpuReading {
        card_name: "card1".to_owned(),
        gpu_util_pct: Some(12),
        vram_used_mib: Some(4096),
        vram_total_mib: Some(32_768),
        gtt_used_mib: None,
        gtt_total_mib: None,
    };
    let winner = select_primary_drm_gpu(&[igpu, discrete.clone()])
        .ok_or_else(|| "expected discrete GPU winner".to_owned())?;
    assert_eq!(winner, discrete);

    // Equal VRAM ties break by highest gpu_util_pct.
    let gpu_idle = DrmGpuReading {
        card_name: "card0".to_owned(),
        gpu_util_pct: Some(5),
        vram_used_mib: Some(1024),
        vram_total_mib: Some(24_576),
        gtt_used_mib: None,
        gtt_total_mib: None,
    };
    let gpu_busy = DrmGpuReading {
        card_name: "card1".to_owned(),
        gpu_util_pct: Some(88),
        vram_used_mib: Some(12_000),
        vram_total_mib: Some(24_576),
        gtt_used_mib: None,
        gtt_total_mib: None,
    };
    assert_eq!(
        select_primary_drm_gpu(&[gpu_idle, gpu_busy.clone()]),
        Some(gpu_busy)
    );

    // Equal VRAM and equal util break deterministically by card_name ascending regardless of order.
    let card1 = DrmGpuReading {
        card_name: "card1".to_owned(),
        gpu_util_pct: Some(20),
        vram_used_mib: Some(2048),
        vram_total_mib: Some(16_384),
        gtt_used_mib: None,
        gtt_total_mib: None,
    };
    let card0 = DrmGpuReading {
        card_name: "card0".to_owned(),
        gpu_util_pct: Some(20),
        vram_used_mib: Some(2048),
        vram_total_mib: Some(16_384),
        gtt_used_mib: None,
        gtt_total_mib: None,
    };
    assert_eq!(select_primary_drm_gpu(&[card1, card0.clone()]), Some(card0));

    // Shell scan: card0 (2 GiB iGPU), card0-DP-1 (connector), card1 (24 GiB discrete), card2 (no device dir).
    let drm = tempfile::tempdir().map_err(|e| e.to_string())?;
    let c0_dev = drm.path().join("card0/device");
    let c0_conn = drm.path().join("card0-DP-1/device");
    let c1_dev = drm.path().join("card1/device");
    let c2_dir = drm.path().join("card2");
    std::fs::create_dir_all(&c0_dev).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&c0_conn).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&c1_dev).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&c2_dir).map_err(|e| e.to_string())?;

    let mib = 1024_u64 * 1024;
    std::fs::write(c0_dev.join("gpu_busy_percent"), "0\n").map_err(|e| e.to_string())?;
    std::fs::write(
        c0_dev.join("mem_info_vram_used"),
        format!("{}\n", 104 * mib),
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        c0_dev.join("mem_info_vram_total"),
        format!("{}\n", 2048 * mib),
    )
    .map_err(|e| e.to_string())?;

    // Bogus huge VRAM under connector subdir must be ignored.
    std::fs::write(c0_conn.join("gpu_busy_percent"), "99\n").map_err(|e| e.to_string())?;
    std::fs::write(
        c0_conn.join("mem_info_vram_total"),
        format!("{}\n", 131_072 * mib),
    )
    .map_err(|e| e.to_string())?;

    std::fs::write(c1_dev.join("gpu_busy_percent"), "64\n").map_err(|e| e.to_string())?;
    std::fs::write(
        c1_dev.join("mem_info_vram_used"),
        format!("{}\n", 8192 * mib),
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        c1_dev.join("mem_info_vram_total"),
        format!("{}\n", 24_576 * mib),
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(c1_dev.join("mem_info_gtt_used"), format!("{}\n", 512 * mib))
        .map_err(|e| e.to_string())?;
    std::fs::write(
        c1_dev.join("mem_info_gtt_total"),
        format!("{}\n", 32_768 * mib),
    )
    .map_err(|e| e.to_string())?;

    let drm_reading = super::read_local_drm_gpu_telemetry(drm.path())
        .ok_or_else(|| "expected DRM reading".to_owned())?;
    assert_eq!(drm_reading.gpu_util_pct, Some(64));
    assert_eq!(drm_reading.vram_used_mib, Some(8192));
    assert_eq!(drm_reading.vram_total_mib, Some(24_576));
    assert_eq!(drm_reading.gtt_used_mib, Some(512));
    assert_eq!(drm_reading.gtt_total_mib, Some(32_768));
    Ok(())
}

#[test]
fn sanitize_swarm_author_strips_rfc5322_email_and_handles_edge_cases() -> Result<(), String> {
    assert_eq!(
        sanitize_swarm_author(
            "omp on britton-desktop, session unit2nix-four-way <britton-desktop+3834674392b3@swarm.local>"
        ),
        "omp on britton-desktop, session unit2nix-four-way"
    );
    assert_eq!(
        sanitize_swarm_author("  omp   on   aspen3,   session   abc   <aspen3+123@swarm.local>  "),
        "omp on aspen3, session abc"
    );
    assert_eq!(sanitize_swarm_author("agent-b"), "agent-b");
    assert_eq!(
        sanitize_swarm_author("  claude   on   aspen1  "),
        "claude on aspen1"
    );
    assert_eq!(sanitize_swarm_author(""), "");
    assert_eq!(sanitize_swarm_author("   \t\n  "), "");
    assert_eq!(
        sanitize_swarm_author("<britton-desktop+3834674392b3@swarm.local>"),
        "britton-desktop+3834674392b3@swarm.local"
    );
    assert_eq!(
        sanitize_swarm_author("  <bot@swarm.local>  "),
        "bot@swarm.local"
    );
    // Negative cases: non-email brackets and unclosed brackets are not stripped.
    assert_eq!(sanitize_swarm_author("<not-an-email>"), "<not-an-email>");
    assert_eq!(
        sanitize_swarm_author("agent <unclosed@swarm.local"),
        "agent <unclosed@swarm.local"
    );

    // End-to-end through parse_swarm_news_json.
    let news_bytes = br#"[
        {
            "number": 2112,
            "from": "omp on britton-desktop, session unit2nix-four-way <britton-desktop+3834674392b3@swarm.local>",
            "subject": "FINISH unit2nix four-way comparison",
            "date": "Sun, 6 Dec 2026 00:04:20 +0000",
            "body": "Completed"
        }
    ]"#;
    let parsed = parse_swarm_news_json(news_bytes, "bots.announce");
    let first = parsed
        .first()
        .ok_or_else(|| "missing parsed swarm news item".to_owned())?;
    assert_eq!(
        first.author,
        "omp on britton-desktop, session unit2nix-four-way"
    );
    Ok(())
}

#[test]
fn pulse_snapshot_summary_counters_and_backward_compat_deserialization() -> Result<(), String> {
    let machines = json!({
        "machines": [
            { "machine": "aspen1", "health": "available", "sessions": 3 },
            { "machine": "aspen2", "health": "available", "sessions": 0 },
            { "machine": "aspen3", "health": "available", "sessions": 5 },
            { "machine": "britton-desktop", "health": "available", "sessions": 2 }
        ]
    });
    let mut cas_map = BTreeMap::new();
    cas_map.insert("aspen1".to_owned(), true);
    cas_map.insert("aspen2".to_owned(), false);
    cas_map.insert("aspen3".to_owned(), true);
    cas_map.insert("britton-desktop".to_owned(), true);

    let snap = build_pulse_snapshot(PulseInputs {
        observed_at_ms: 1_796_507_000_000,
        claims_json: None,
        machines_json: Some(&machines),
        cas_online_by_host: &cas_map,
        local: &LocalHostTelemetry::default(),
        swarm_news: Vec::new(),
        deploy_receipts: Vec::new(),
        lattice_runs: Vec::new(),
        ai_subscriptions: Vec::new(),
        slurm_nodes: Vec::new(),
    });
    assert_eq!(snap.total_sessions, 10);
    assert_eq!(snap.cas_peers_online, 3);
    assert_eq!(snap.cas_peers_total, 4);

    // Negative / boundary: empty inputs yield zero counters.
    let empty_snap = build_pulse_snapshot(PulseInputs {
        observed_at_ms: 1_796_507_000_000,
        claims_json: None,
        machines_json: None,
        cas_online_by_host: &BTreeMap::new(),
        local: &LocalHostTelemetry::default(),
        swarm_news: Vec::new(),
        deploy_receipts: Vec::new(),
        lattice_runs: Vec::new(),
        ai_subscriptions: Vec::new(),
        slurm_nodes: Vec::new(),
    });
    assert_eq!(empty_snap.total_sessions, 0);
    assert_eq!(empty_snap.cas_peers_online, 0);
    assert_eq!(empty_snap.cas_peers_total, 0);

    // Backward compatibility: older JSON without summary counter fields deserializes with 0 defaults.
    let legacy_json = json!({
        "schema": FLEET_PULSE_SCHEMA,
        "observed_at_ms": 1_796_507_000_000_u64,
        "active_agents": [],
        "hosts": [],
        "swarm_news": [],
        "deploy_receipts": [],
        "lattice_runs": []
    });
    let decoded: FleetPulseSnapshot =
        serde_json::from_value(legacy_json).map_err(|e| e.to_string())?;
    assert_eq!(decoded.total_sessions, 0);
    assert_eq!(decoded.cas_peers_online, 0);
    assert_eq!(decoded.cas_peers_total, 0);
    Ok(())
}

#[test]
fn parse_lattice_run_show_summary_handles_passed_failed_saturating_and_malformed()
-> Result<(), String> {
    // 1. All nodes passed (real `lattice runs show 121` output).
    let show_all_passed = "\
run 121 valid=true
workflow_identity b3:30eed61533e18fe9aee374623fa73bc73fca4decec38012aed6e46adf9d468e4
lifecycle terminal=true started_epoch_ms=1796503430423 finished_epoch_ms=1796503449178 nodes=10 failures=0 cache_hits=0
owner unscoped
";
    assert_eq!(
        parse_lattice_run_show_summary(show_all_passed),
        Some((10, 10, Some(1_796_503_449_178)))
    );

    // 2. Partial failures.
    let show_partial_fail = "lifecycle terminal=true started_epoch_ms=100 finished_epoch_ms=250 nodes=10 failures=3 cache_hits=2\n";
    assert_eq!(
        parse_lattice_run_show_summary(show_partial_fail),
        Some((7, 10, Some(250)))
    );

    // 3. Running workflow without numeric finished_epoch_ms.
    let show_running = "lifecycle terminal=false started_epoch_ms=100 finished_epoch_ms=none nodes=4 failures=0 cache_hits=0\n";
    assert_eq!(
        parse_lattice_run_show_summary(show_running),
        Some((4, 4, None))
    );

    // 4. Failures > nodes saturates nodes_passed to 0.
    let show_saturating =
        "lifecycle terminal=true finished_epoch_ms=999 nodes=3 failures=9 cache_hits=0\n";
    assert_eq!(
        parse_lattice_run_show_summary(show_saturating),
        Some((0, 3, Some(999)))
    );

    // 5. Negative / malformed cases return None.
    assert_eq!(parse_lattice_run_show_summary(""), None);
    assert_eq!(
        parse_lattice_run_show_summary("run 121 valid=true\nowner unscoped\n"),
        None
    );
    assert_eq!(
        parse_lattice_run_show_summary("lifecycle terminal=true nodes=10\n"),
        None
    );
    assert_eq!(
        parse_lattice_run_show_summary("lifecycle terminal=true failures=0\n"),
        None
    );
    assert_eq!(
        parse_lattice_run_show_summary("lifecycle terminal=true nodes=abc failures=0\n"),
        None
    );
    assert_eq!(
        parse_lattice_run_show_summary("lifecycle terminal=true nodes=10 failures=bad\n"),
        None
    );

    // 6. End-to-end enrichment via apply_lattice_run_show_summary populates nodes + RFC 3339 finished_at.
    let mut runs =
        parse_lattice_runs_list_output("run 121 | kiln-coevolution-gate | succeeded | attrs={}\n");
    let run = runs
        .first_mut()
        .ok_or_else(|| "expected parsed run 121".to_owned())?;
    assert_eq!((run.nodes_passed, run.nodes_total), (0, 0));
    assert_eq!(run.finished_at, None);

    // Malformed show output degrades cleanly (no-op).
    apply_lattice_run_show_summary(run, "not a lifecycle line");
    assert_eq!((run.nodes_passed, run.nodes_total), (0, 0));
    assert_eq!(run.finished_at, None);

    // Valid show output enriches counts, observed_at_ms, and RFC 3339 UTC finished_at.
    apply_lattice_run_show_summary(run, show_all_passed);
    assert_eq!(run.nodes_passed, 10);
    assert_eq!(run.nodes_total, 10);
    assert_eq!(run.observed_at_ms, 1_796_503_449_178);
    assert_eq!(
        run.finished_at,
        format_epoch_ms_rfc3339_utc(1_796_503_449_178)
    );
    let finished_str = run
        .finished_at
        .as_deref()
        .ok_or_else(|| "expected RFC 3339 finished_at".to_owned())?;
    assert!(finished_str.ends_with('Z'));
    assert!(finished_str.contains('T'));
    Ok(())
}

#[test]
fn sanitize_subscription_label_redacts_oc_sk_prefixes_and_edge_cases() {
    assert_eq!(
        sanitize_subscription_label("opencode-go oc_sk_01234567abcd", "opencode-go"),
        "opencode-go (key ...abcd)"
    );
    assert_eq!(
        sanitize_subscription_label("oc_sk_deadbeef9999", "opencode-go"),
        "opencode-go (key ...9999)"
    );
    assert_eq!(
        sanitize_subscription_label("OPENCODE-GO OC_SK_AABBCCDD1234", "opencode-go"),
        "OPENCODE-GO (key ...1234)"
    );
    // Short or empty suffix after oc_sk_ must not leak the token.
    assert_eq!(
        sanitize_subscription_label("opencode-go oc_sk_1234", "opencode-go"),
        "opencode-go (key ...****)"
    );
    assert_eq!(
        sanitize_subscription_label("opencode-go oc_sk_", "opencode-go"),
        "opencode-go (key ...****)"
    );
    // Multiple oc_sk_ substrings in one label are all masked.
    let multi = sanitize_subscription_label(
        "opencode-go oc_sk_aaaa1111bbbb oc_sk_cccc2222dddd",
        "opencode-go",
    );
    assert!(!multi.contains("oc_sk_"));
    assert!(!multi.contains("aaaa1111"));
    assert!(!multi.contains("cccc2222"));
    assert_eq!(multi, "opencode-go (key ...bbbb) (key ...dddd)");

    // Non-secret email labels pass through untouched.
    assert_eq!(
        sanitize_subscription_label("claude2@robitzs.ch", "claude"),
        "claude2@robitzs.ch"
    );
    assert_eq!(sanitize_subscription_label("   ", "codex"), "codex");
}

#[test]
fn underclass_monitor_parser_and_unix_socket_reader_handle_all_account_types() -> Result<(), String>
{
    let now_ms = 1_796_528_238_199_u64;
    let payload = json!({
        "now_ms": now_ms,
        "accounts": [
            {
                "id": "acc-claude",
                "label": "claude2@robitzs.ch",
                "backend": "claude",
                "plan": "pro",
                "status": "healthy",
                "reset_at": 0,
                "inflight": 2,
                "sticky_sessions": 44,
                "month": { "attempts": 11338, "input_tokens": 3_521_418_154_u64, "output_tokens": 10_183_167_u64 },
                "quota": null,
                "observation": {
                    "five_hour": { "resets_at_ms": null, "utilization": null },
                    "seven_day": { "resets_at_ms": 1_797_066_000_222_u64, "utilization": 0.125 }
                }
            },
            {
                "id": "acc-codex",
                "label": "openai@robitzs.ch",
                "backend": "codex",
                "plan": "promax",
                "status": "healthy",
                "reset_at": 0,
                "inflight": 1,
                "sticky_sessions": 109,
                "month": { "attempts": 12744, "input_tokens": 2_503_679_870_u64, "output_tokens": 8_934_430_u64 },
                "quota": {
                    "rate_limit": {
                        "allowed": true,
                        "limit_reached": false,
                        "primary_window": {
                            "used_percent": 12.4,
                            "reset_at": 1_797_106_499_u64,
                            "limit_window_seconds": 604_800
                        },
                        "secondary_window": null
                    }
                },
                "observation": null
            },
            {
                "id": "acc-opencode-key",
                "label": "opencode-go oc_sk_001122334455cafe",
                "backend": "opencode-go",
                "plan": null,
                "status": "healthy",
                "reset_at": 0,
                "inflight": 0,
                "sticky_sessions": 55,
                "month": { "attempts": 8161, "input_tokens": 2_241_907_845_u64, "output_tokens": 4_769_679_u64 },
                "quota": null,
                "observation": {
                    "five_hour": { "limited": false, "resets_at_ms": 1_796_528_321_000_u64, "utilization": 0.04 },
                    "seven_day": { "limited": false, "resets_at_ms": 1_796_601_600_000_u64, "utilization": 0.13 },
                    "monthly": { "limited": false, "resets_at_ms": 1_798_946_167_000_u64, "utilization": 0.06 }
                }
            },
            {
                "id": "acc-opencode-limited",
                "label": "opencode1@robitzs.ch",
                "backend": "opencode-go",
                "plan": null,
                "status": "healthy",
                "reset_at": 0,
                "inflight": 0,
                "sticky_sessions": 9,
                "month": { "attempts": 1642, "input_tokens": 4995, "output_tokens": 543 },
                "quota": null,
                "observation": {
                    "five_hour": { "limited": false, "resets_at_ms": 1_796_500_000_000_u64, "utilization": 0.0 },
                    "seven_day": { "limited": false, "resets_at_ms": 1_796_601_600_000_u64, "utilization": 0.0 },
                    "monthly": { "limited": true, "resets_at_ms": 1_796_663_611_000_u64, "utilization": 1.0 }
                }
            },
            {
                "id": "acc-codex-limit-reached",
                "label": "codex-capped@robitzs.ch",
                "backend": "codex",
                "plan": "plus",
                "status": "healthy",
                "quota": {
                    "rate_limit": {
                        "allowed": false,
                        "limit_reached": true,
                        "primary_window": {
                            "used_percent": 100.0,
                            "reset_at": 1_797_100_000_u64,
                            "limit_window_seconds": 604_800
                        }
                    }
                }
            }
        ]
    });

    let bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    let parsed = parse_underclass_monitor_json(&bytes, now_ms);
    assert_eq!(parsed.len(), 5);

    let claude = parsed.first().ok_or_else(|| "missing claude".to_owned())?;
    assert_eq!(claude.label, "claude2@robitzs.ch");
    assert_eq!(claude.backend, "claude");
    assert_eq!(claude.plan.as_deref(), Some("pro"));
    assert_eq!(claude.status, "healthy");
    assert_eq!(claude.inflight, 2);
    assert_eq!(claude.sticky_sessions, 44);
    assert_eq!(claude.five_hour_remaining_pct, None);
    assert_eq!(claude.seven_day_remaining_pct, Some(87)); // 100 - round(12.5) = 87
    assert_eq!(claude.next_reset_ms, Some(1_797_066_000_222));
    assert_eq!(claude.month_attempts, 11338);

    let codex = parsed.get(1).ok_or_else(|| "missing codex".to_owned())?;
    assert_eq!(codex.seven_day_remaining_pct, Some(88)); // 100 - round(12.4) = 88
    assert_eq!(codex.next_reset_ms, Some(1_797_106_499_000)); // seconds normalized to ms

    let oc_key = parsed.get(2).ok_or_else(|| "missing oc_key".to_owned())?;
    assert_eq!(oc_key.label, "opencode-go (key ...cafe)");
    assert!(!oc_key.label.contains("oc_sk_"));
    assert!(!oc_key.label.contains("001122334455"));
    assert_eq!(oc_key.status, "healthy");
    assert_eq!(oc_key.five_hour_remaining_pct, Some(96));
    assert_eq!(oc_key.seven_day_remaining_pct, Some(87));
    assert_eq!(oc_key.monthly_remaining_pct, Some(94));
    assert_eq!(oc_key.next_reset_ms, Some(1_796_528_321_000)); // earliest future window

    let oc_lim = parsed.get(3).ok_or_else(|| "missing oc_lim".to_owned())?;
    assert_eq!(oc_lim.status, "limited");
    assert_eq!(oc_lim.monthly_remaining_pct, Some(0));
    // Past 5h reset (1_796_500_000_000 < now_ms) must be excluded; earliest future is 7d.
    assert_eq!(oc_lim.next_reset_ms, Some(1_796_601_600_000));

    let codex_lim = parsed
        .get(4)
        .ok_or_else(|| "missing codex_lim".to_owned())?;
    assert_eq!(codex_lim.status, "limited");
    assert_eq!(codex_lim.seven_day_remaining_pct, Some(0));

    // Cap enforcement at MAX_AI_SUBSCRIPTIONS = 32.
    let many_accounts: Vec<serde_json::Value> = (0..(MAX_AI_SUBSCRIPTIONS + 10))
        .map(|i| json!({ "label": format!("acct-{i}"), "backend": "claude", "status": "healthy" }))
        .collect();
    let many_bytes =
        serde_json::to_vec(&json!({ "accounts": many_accounts })).map_err(|e| e.to_string())?;
    assert_eq!(
        parse_underclass_monitor_json(&many_bytes, now_ms).len(),
        MAX_AI_SUBSCRIPTIONS
    );

    // Negative cases: malformed JSON, missing accounts, non-200 HTTP response, missing socket.
    assert!(parse_underclass_monitor_json(b"{bad", now_ms).is_empty());
    assert!(parse_underclass_monitor_json(b"{}", now_ms).is_empty());
    assert_eq!(
        extract_http_response_body(b"HTTP/1.0 503 Service Unavailable\r\n\r\n{}"),
        None
    );
    assert_eq!(extract_http_response_body(b"not-http"), None);

    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let missing_sock = dir.path().join("missing.sock");
    assert!(super::fetch_underclass_monitor_unix(&missing_sock, now_ms).is_empty());

    // Live Unix-socket shell round-trip with a mock listener.
    let sock_path = dir.path().join("monitor.sock");
    let listener = std::os::unix::net::UnixListener::bind(&sock_path).map_err(|e| e.to_string())?;
    let response_body = bytes.clone();
    let server = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut req = [0_u8; 256];
            let _ = std::io::Read::read(&mut stream, &mut req);
            let header = format!(
                "HTTP/1.0 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
                response_body.len()
            );
            let _ = std::io::Write::write_all(&mut stream, header.as_bytes());
            let _ = std::io::Write::write_all(&mut stream, &response_body);
        }
    });
    let from_sock = super::fetch_underclass_monitor_unix(&sock_path, now_ms);
    let _ = server.join();
    assert_eq!(from_sock.len(), 5);
    assert_eq!(
        from_sock.get(2).map(|a| a.label.as_str()),
        Some("opencode-go (key ...cafe)")
    );
    Ok(())
}

#[test]
fn slurm_sinfo_parser_compute_capacity_and_local_model_detection() -> Result<(), String> {
    // 1. Compressed Slurm hostlist + %c format.
    let compressed = "\
aspen[1,3],britton-desktop|batch*|32|53248+|(null)|idle
aspen[1,3]|compute|32|98304+|(null)|idle
malformed-line-without-pipes
";
    let parsed_compressed = parse_sinfo_output(compressed);
    assert_eq!(parsed_compressed.len(), 3);
    let aspen1_c = parsed_compressed
        .iter()
        .find(|n| n.host == "aspen1")
        .ok_or_else(|| "missing aspen1".to_owned())?;
    assert_eq!(aspen1_c.cpus_total, 32);
    assert_eq!(aspen1_c.mem_total_mib, 98_304);
    assert_eq!(aspen1_c.partitions, vec!["batch", "compute"]);
    assert_eq!(aspen1_c.state, "idle");

    // Hostlist expansion safety: bounded against huge ranges.
    assert_eq!(
        expand_slurm_hostlist("node[01-03],gpu[1,4]"),
        vec!["node01", "node02", "node03", "gpu1", "gpu4"]
    );
    assert_eq!(
        expand_slurm_hostlist("node[1-999999]").len(),
        MAX_PULSE_HOSTS
    );

    // 2. Per-node `%C` (`A/I/O/T`) format.
    let per_node = "\
aspen1|batch*|4/28/0/32|98304|(null)|mix
aspen1|compute|4/28/0/32|98304|(null)|mix
aspen3|compute|0/32/0/32|106496|(null)|idle
britton-desktop|batch*|0/32/0/32|53248|(null)|idle
worker-down|batch*|0/0/16/16|32768|gpu:1|drain
";
    let slurm_nodes = parse_sinfo_output(per_node);
    assert_eq!(slurm_nodes.len(), 4);

    let hosts = vec![
        HostPulseSummary {
            host: "aspen1".to_owned(),
            health: "available".to_owned(),
            ready: true,
            draining: false,
            active_agents: 1,
            sessions: 2,
            cpu_pct: Some(25),
            mem_pct: Some(30),
            gpu_util_pct: Some(10),
            vram_used_mib: None,
            vram_total_mib: None,
            gtt_used_mib: None,
            gtt_total_mib: None,
            has_compute_offer: false,
            accelerator_count: 0,
            accelerators: Vec::new(),
            warm_model_count: 0,
            kv_cache_prefix_count: 0,
            interconnect_peers: Vec::new(),
            active_vms: 0,
            cas_http_online: true,
            current_system_gen: None,
            smoke_passed: true,
            config_synced: true,
        },
        HostPulseSummary {
            host: "aspen3".to_owned(),
            health: "available".to_owned(),
            ready: true,
            draining: false,
            active_agents: 2,
            sessions: 4,
            cpu_pct: Some(88),
            mem_pct: Some(82),
            gpu_util_pct: Some(90),
            vram_used_mib: None,
            vram_total_mib: None,
            gtt_used_mib: None,
            gtt_total_mib: None,
            has_compute_offer: false,
            accelerator_count: 0,
            accelerators: Vec::new(),
            warm_model_count: 0,
            kv_cache_prefix_count: 0,
            interconnect_peers: Vec::new(),
            active_vms: 0,
            cas_http_online: true,
            current_system_gen: None,
            smoke_passed: true,
            config_synced: true,
        },
        HostPulseSummary {
            host: "britton-desktop".to_owned(),
            health: "available".to_owned(),
            ready: true,
            draining: false,
            active_agents: 1,
            sessions: 1,
            cpu_pct: Some(15),
            mem_pct: Some(40),
            gpu_util_pct: Some(5),
            vram_used_mib: Some(288),
            vram_total_mib: Some(2_048),
            gtt_used_mib: Some(325),
            gtt_total_mib: Some(30_956),
            has_compute_offer: false,
            accelerator_count: 1,
            accelerators: Vec::new(),
            warm_model_count: 0,
            kv_cache_prefix_count: 0,
            interconnect_peers: Vec::new(),
            active_vms: 1,
            cas_http_online: true,
            current_system_gen: None,
            smoke_passed: true,
            config_synced: true,
        },
        HostPulseSummary {
            host: "worker-down".to_owned(),
            health: "available".to_owned(),
            ready: false,
            draining: true,
            active_agents: 0,
            sessions: 0,
            cpu_pct: Some(5),
            mem_pct: Some(10),
            gpu_util_pct: None,
            vram_used_mib: None,
            vram_total_mib: Some(24_576),
            gtt_used_mib: None,
            gtt_total_mib: None,
            has_compute_offer: false,
            accelerator_count: 0,
            accelerators: Vec::new(),
            warm_model_count: 0,
            kv_cache_prefix_count: 0,
            interconnect_peers: Vec::new(),
            active_vms: 0,
            cas_http_online: false,
            current_system_gen: None,
            smoke_passed: false,
            config_synced: false,
        },
    ];
    let local = LocalHostTelemetry {
        hostname: Some("britton-desktop".to_owned()),
        active_vms: 1,
        gpu_util_pct: Some(5),
        vram_used_mib: Some(288),
        vram_total_mib: Some(2_048),
        gtt_used_mib: Some(325),
        gtt_total_mib: Some(30_956),
        local_models_running: vec!["llama-server".to_owned()],
        current_system_gen: None,
    };

    let cap = build_compute_capacity(&hosts, &slurm_nodes, &local);
    assert_eq!(cap.len(), 4);

    // aspen1: Strix Halo ~96 GiB unified memory, idle -> both inference & training ready!
    let c_aspen1 = cap
        .iter()
        .find(|c| c.host == "aspen1")
        .ok_or_else(|| "missing cap aspen1".to_owned())?;
    assert_eq!(c_aspen1.cpus_total, 32);
    assert_eq!(c_aspen1.cpus_idle, 28);
    assert_eq!(c_aspen1.gpu_mem_total_mib, Some(98_304));
    assert!(
        c_aspen1
            .gpu_label
            .as_deref()
            .is_some_and(|l| l.contains("Strix Halo"))
    );
    assert!(c_aspen1.inference_ready);
    assert!(c_aspen1.training_ready);

    // aspen3: Strix Halo ~104 GiB unified memory, BUT high load (CPU 88%, MEM 82%, GPU 90%) -> busy!
    let c_aspen3 = cap
        .iter()
        .find(|c| c.host == "aspen3")
        .ok_or_else(|| "missing cap aspen3".to_owned())?;
    assert_eq!(c_aspen3.gpu_mem_total_mib, Some(106_496));
    assert!(!c_aspen3.inference_ready);
    assert!(!c_aspen3.training_ready);

    // britton-desktop: local GTT (30956 MiB) > VRAM (2048 MiB) -> reports GTT, inference ready, training false (<48 GiB).
    let c_desk = cap
        .iter()
        .find(|c| c.host == "britton-desktop")
        .ok_or_else(|| "missing cap britton-desktop".to_owned())?;
    assert_eq!(c_desk.gpu_mem_total_mib, Some(30_956));
    assert_eq!(c_desk.gpu_mem_used_mib, Some(325));
    assert_eq!(c_desk.local_models_running, vec!["llama-server"]);
    assert!(c_desk.inference_ready);
    assert!(c_desk.inference_verdict.contains("llama-server"));
    assert!(!c_desk.training_ready);

    // worker-down: draining -> neither inference nor training ready.
    let c_down = cap
        .iter()
        .find(|c| c.host == "worker-down")
        .ok_or_else(|| "missing cap worker-down".to_owned())?;
    assert!(!c_down.inference_ready);
    assert!(!c_down.training_ready);

    // 3. Local model process & procfs scan tests (positive + negative).
    assert_eq!(
        classify_local_model_process("llama-server\n"),
        Some("llama-server")
    );
    assert_eq!(classify_local_model_process("llamacpp"), Some("llamacpp"));
    assert_eq!(classify_local_model_process("ollama"), Some("ollama"));
    assert_eq!(classify_local_model_process("vllm"), Some("vllm"));
    assert_eq!(classify_local_model_process("rustc"), None);
    assert_eq!(
        classify_local_model_cmdline(b"python3\0-m\0vllm.entrypoints.openai.api_server\0"),
        Some("vllm")
    );
    assert_eq!(classify_local_model_cmdline(b"python3\0script.py\0"), None);

    let fake_proc = tempfile::tempdir().map_err(|e| e.to_string())?;
    for (pid, comm, cmdline) in [
        ("101", "cloud-hypervisor\n", None),
        ("102", "llama-server\n", None),
        ("103", "ollama\n", None),
        (
            "104",
            "python3\n",
            Some(&b"python3\0-m\0vllm.entrypoints.api_server\0"[..]),
        ),
        ("105", "rustc\n", None),
    ] {
        let pdir = fake_proc.path().join(pid);
        std::fs::create_dir_all(&pdir).map_err(|e| e.to_string())?;
        std::fs::write(pdir.join("comm"), comm).map_err(|e| e.to_string())?;
        if let Some(cmd) = cmdline {
            std::fs::write(pdir.join("cmdline"), cmd).map_err(|e| e.to_string())?;
        }
    }
    let (vms, models) = super::scan_local_proc_telemetry(fake_proc.path());
    assert_eq!(vms, 1);
    assert_eq!(models, vec!["llama-server", "ollama", "vllm"]);
    Ok(())
}

#[test]
fn offload_recommendation_handles_ok_advisory_urgent_and_no_idle_target() {
    let make_host = |host: &str,
                     ready: bool,
                     draining: bool,
                     cpu: Option<u8>,
                     mem: Option<u8>,
                     agents: usize| {
        HostPulseSummary {
            host: host.to_owned(),
            health: "available".to_owned(),
            ready,
            draining,
            active_agents: agents,
            sessions: 1,
            cpu_pct: cpu,
            mem_pct: mem,
            gpu_util_pct: None,
            vram_used_mib: None,
            vram_total_mib: None,
            gtt_used_mib: None,
            gtt_total_mib: None,
            has_compute_offer: false,
            accelerator_count: 0,
            accelerators: Vec::new(),
            warm_model_count: 0,
            kv_cache_prefix_count: 0,
            interconnect_peers: Vec::new(),
            active_vms: 0,
            cas_http_online: true,
            current_system_gen: None,
            smoke_passed: ready,
            config_synced: ready,
        }
    };

    // 1. Balanced fleet -> ok, no offload.
    let balanced = vec![
        make_host("aspen1", true, false, Some(20), Some(30), 1),
        make_host("aspen3", true, false, Some(45), Some(50), 2),
    ];
    let rec_ok = compute_offload_recommendation(&balanced);
    assert!(!rec_ok.should_offload);
    assert_eq!(rec_ok.severity, "ok");
    assert_eq!(rec_ok.source_host, None);
    assert_eq!(rec_ok.target_host, None);

    // 2. Advisory offload (CPU 82% or active_agents >= 4) to healthy idle target.
    let advisory_hosts = vec![
        make_host("britton-desktop", true, false, Some(82), Some(60), 2),
        make_host("aspen1", true, false, Some(15), Some(35), 0),
        make_host("aspen3", true, false, Some(38), Some(65), 1),
    ];
    let rec_adv = compute_offload_recommendation(&advisory_hosts);
    assert!(rec_adv.should_offload);
    assert_eq!(rec_adv.severity, "advisory");
    assert_eq!(rec_adv.source_host.as_deref(), Some("britton-desktop"));
    assert_eq!(rec_adv.target_host.as_deref(), Some("aspen1"));
    assert!(rec_adv.summary.contains("britton-desktop"));
    assert!(rec_adv.summary.contains("aspen1"));
    assert!(rec_adv.summary.contains("82%"));

    // 3. Active agent threshold (>=4 agents) triggers advisory even when CPU/MEM moderate.
    let agent_heavy = vec![
        make_host("britton-desktop", true, false, Some(50), Some(55), 5),
        make_host("aspen3", true, false, Some(10), Some(25), 0),
    ];
    let rec_agents = compute_offload_recommendation(&agent_heavy);
    assert!(rec_agents.should_offload);
    assert_eq!(rec_agents.severity, "advisory");
    assert_eq!(rec_agents.source_host.as_deref(), Some("britton-desktop"));
    assert_eq!(rec_agents.target_host.as_deref(), Some("aspen3"));

    // 4. Urgent offload (>=85% CPU or MEM).
    let urgent_hosts = vec![
        make_host("aspen3", true, false, Some(91), Some(74), 3),
        make_host("aspen1", true, false, Some(12), Some(20), 0),
    ];
    let rec_urg = compute_offload_recommendation(&urgent_hosts);
    assert!(rec_urg.should_offload);
    assert_eq!(rec_urg.severity, "urgent");
    assert_eq!(rec_urg.source_host.as_deref(), Some("aspen3"));
    assert_eq!(rec_urg.target_host.as_deref(), Some("aspen1"));

    // 5. Negative: overloaded host with only draining or busy targets -> should_offload = false, severity = "ok".
    let no_target = vec![
        make_host("aspen3", true, false, Some(92), Some(88), 4),
        make_host("aspen1", true, true, Some(5), Some(10), 0),
        make_host("britton-desktop", true, false, Some(55), Some(75), 2),
    ];
    let rec_none = compute_offload_recommendation(&no_target);
    assert!(!rec_none.should_offload);
    assert_eq!(rec_none.severity, "ok");
    assert_eq!(rec_none.source_host, None);
    assert_eq!(rec_none.target_host, None);
}

#[test]
fn lattice_run_node_stages_workflow_title_parsing_and_active_stage() -> Result<(), String> {
    // 1. Safe workflow filename validation rejects path traversal.
    assert!(is_safe_workflow_filename("kiln-hot-ship"));
    assert!(is_safe_workflow_filename("kiln_coevolution_gate"));
    assert!(!is_safe_workflow_filename(""));
    assert!(!is_safe_workflow_filename("../etc/passwd"));
    assert!(!is_safe_workflow_filename("workflows/kiln-hot-ship"));

    // 2. Parse `.ncl` top-level nodes while ignoring nested `input_ports`/`output_ports`.
    let ncl = r#"
    nodes = [
      { id = 0, label = "Affected-Slice & Workspace Check (kiln doctor --json)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }] },
      { id = 1, label = "Mantle Unit Build & Cache-Hit Check", x = 360, y = 0, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }] },
      { id = 2, label = "Dual-Host Reproducibility & Verification", x = 360, y = 100, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }] },
      { id = 3, label = "review-conformance-audit", x = 360, y = 200 },
      { id = 4, label = "Gate Hot-Ship Verdict (HOT_SHIP_VERDICT=PASS vs FAIL)", x = 720, y = 0 },
      { id = 5, label = "hot-ship-services (tools/kiln-hot-ship)", x = 1080, y = 0 },
    ],
    edges = [
      { source = 1, target = 4 },
    ],
    "#;
    let titles = parse_workflow_ncl_node_titles(ncl);
    assert_eq!(titles.len(), 6);
    assert_eq!(
        titles.get(&0).map(String::as_str),
        Some("Affected-Slice & Workspace Check (kiln doctor --json)")
    );
    assert_eq!(
        titles.get(&1).map(String::as_str),
        Some("Mantle Unit Build & Cache-Hit Check")
    );

    // 3. Phase classification across all 7 categories.
    assert_eq!(
        classify_lattice_node_phase("Affected-Slice & Workspace Check"),
        "plan"
    );
    assert_eq!(
        classify_lattice_node_phase("Mantle Unit Build & Cache-Hit Check"),
        "build"
    );
    assert_eq!(
        classify_lattice_node_phase("Dual-Host Reproducibility & Verification"),
        "test"
    );
    assert_eq!(
        classify_lattice_node_phase("review-conformance-audit"),
        "review"
    );
    assert_eq!(
        classify_lattice_node_phase("Gate Hot-Ship Verdict"),
        "patch_gate"
    );
    assert_eq!(
        classify_lattice_node_phase("patch_gate check"),
        "patch_gate"
    );
    assert_eq!(classify_lattice_node_phase("hot-ship-services"), "deploy");
    assert_eq!(classify_lattice_node_phase("node-7"), "other");

    // 4. Parse running `lattice runs show` output with titles -> active_stage = "building".
    let show_running = "\
run 200 valid=true
lifecycle terminal=false started_epoch_ms=1796500000000 finished_epoch_ms=none nodes=6 failures=0 cache_hits=1
node 0 status=completed cached=true outputs=10 error_present=false
node 1 status=running cached=false outputs=0 error_present=false
node 2 status=pending cached=false outputs=0 error_present=false
";
    let mut runs =
        parse_lattice_runs_list_output("run 200 | kiln-ship-mantle | running | attrs={}\n");
    let run = runs
        .first_mut()
        .ok_or_else(|| "missing run 200".to_owned())?;
    apply_lattice_run_show_details(run, show_running, &titles);
    assert_eq!(run.nodes.len(), 3);
    assert_eq!(run.active_stage, "building");
    let n0 = run.nodes.first().ok_or_else(|| "missing n0".to_owned())?;
    assert_eq!(n0.phase, "plan");
    assert!(n0.cached);
    let n1 = run.nodes.get(1).ok_or_else(|| "missing n1".to_owned())?;
    assert_eq!(n1.id, "Mantle Unit Build & Cache-Hit Check");
    assert_eq!(n1.phase, "build");
    assert_eq!(n1.status, "running");

    // 5. Failed node -> "failed: <node>".
    let show_failed = "\
node 0 status=completed cached=false
node 3 status=failed cached=false
";
    let failed_nodes = parse_lattice_run_show_nodes(show_failed, &titles);
    assert_eq!(
        compute_active_stage(&failed_nodes),
        "failed: review-conformance-audit"
    );

    // 6. All completed without workflow titles -> fallback to `node-<idx>` & "complete".
    let show_complete = "\
node 0 status=completed cached=false
node 1 status=completed cached=true
";
    let fallback_nodes = parse_lattice_run_show_nodes(show_complete, &BTreeMap::new());
    assert_eq!(
        fallback_nodes.first().map(|n| n.id.as_str()),
        Some("node-0")
    );
    assert_eq!(fallback_nodes.get(1).map(|n| n.id.as_str()), Some("node-1"));
    assert_eq!(compute_active_stage(&fallback_nodes), "complete");

    // 7. Pending / empty nodes -> "pending".
    assert_eq!(compute_active_stage(&[]), "pending");
    let pending_nodes = vec![LatticeNodeStage {
        index: 0,
        id: "node-0".to_owned(),
        phase: "other".to_owned(),
        status: "pending".to_owned(),
        cached: false,
    }];
    assert_eq!(compute_active_stage(&pending_nodes), "pending");

    // 8. Running review / patch_gate stages map accurately.
    let review_running = vec![LatticeNodeStage {
        index: 3,
        id: "code-review".to_owned(),
        phase: "review".to_owned(),
        status: "running".to_owned(),
        cached: false,
    }];
    assert_eq!(compute_active_stage(&review_running), "reviewing");

    let gate_running = vec![LatticeNodeStage {
        index: 4,
        id: "patch_gate".to_owned(),
        phase: "patch_gate".to_owned(),
        status: "running".to_owned(),
        cached: false,
    }];
    assert_eq!(compute_active_stage(&gate_running), "patch_gate");

    // 9. Backward-compatible deserialization of legacy pulse JSON with none of the new fields.
    let legacy = json!({
        "schema": FLEET_PULSE_SCHEMA,
        "observed_at_ms": 1_796_520_000_000_u64,
        "active_agents": [],
        "hosts": [{
            "host": "aspen1",
            "health": "available",
            "ready": true,
            "draining": false,
            "active_agents": 0,
            "sessions": 0,
            "cpu_pct": 10,
            "mem_pct": 20,
            "gpu_util_pct": null,
            "vram_used_mib": null,
            "vram_total_mib": null,
            "active_vms": 0,
            "cas_http_online": true,
            "current_system_gen": null,
            "smoke_passed": true,
            "config_synced": true
        }],
        "swarm_news": [],
        "deploy_receipts": [],
        "lattice_runs": [{
            "run_id": "121",
            "workflow": "kiln-ship-mantle",
            "verdict": "PASS",
            "nodes_passed": 9,
            "nodes_total": 9,
            "observed_at_ms": 1_796_520_000_000_u64,
            "duration_ms": 1000
        }]
    });
    let decoded: FleetPulseSnapshot = serde_json::from_value(legacy).map_err(|e| e.to_string())?;
    assert!(decoded.ai_subscriptions.is_empty());
    assert!(decoded.compute_capacity.is_empty());
    assert_eq!(decoded.offload_recommendation, None);
    assert_eq!(decoded.hosts.first().and_then(|h| h.gtt_total_mib), None);
    assert_eq!(
        decoded
            .lattice_runs
            .first()
            .map(|r| r.active_stage.as_str()),
        Some("")
    );
    assert!(
        decoded
            .lattice_runs
            .first()
            .is_some_and(|r| r.nodes.is_empty())
    );
    let _unused_types: (Option<AiSubscriptionSummary>, Option<SlurmNodeRecord>) = (None, None);
    Ok(())
}

#[test]
fn pulse_snapshot_projects_molten_compute_offer_v1_and_real_fleet_max_gpus() -> Result<(), String> {
    let observed_at_ms = 1_796_700_000_000_u64;
    let model_hash = format!("blake3:{}", "d".repeat(64));
    let machines = json!({
        "machines": [
            {
                "machine": "aspen2",
                "health": "available",
                "state": "reporting",
                "draining": false,
                "sessions": 1,
                "pressure": {
                    "cpu_permille": 150,
                    "memory_permille": 250,
                    "compute_offer": {
                        "schema": "molten.compute.offer.v1",
                        "host_id": "aspen2",
                        "revision": 2,
                        "topology_generation": 1,
                        "observed_at_ms": observed_at_ms,
                        "accelerators": [
                            {
                                "device_id": "rocm0",
                                "kind": "amd_rocm_gpu",
                                "label": "Radeon 8060S",
                                "vram_total_mib": 49152,
                                "vram_used_mib": 4096,
                                "compute_util_permille": 120,
                                "unified_memory_pool": true,
                                "hotplug_state": "attached",
                                "generation_epoch": 1
                            },
                            {
                                "device_id": "xdna0",
                                "kind": "amd_xdna_npu",
                                "label": "AMD XDNA 2 NPU",
                                "vram_total_mib": 8192,
                                "vram_used_mib": 0,
                                "compute_util_permille": 50,
                                "unified_memory_pool": true,
                                "hotplug_state": "attached",
                                "generation_epoch": 1
                            }
                        ],
                        "warm_model_digests": [model_hash],
                        "kv_cache_prefixes": ["kiln:embed-v1"],
                        "peer_links": [
                            {
                                "peer_host": "aspen3",
                                "transport": "thunderbolt",
                                "mtu_bytes": 9000,
                                "bandwidth_gbps": 80,
                                "healthy": true
                            }
                        ]
                    }
                }
            },
            {
                "machine": "aspen3",
                "health": "available",
                "state": "reporting",
                "draining": false,
                "sessions": 2,
                "pressure": {
                    "cpu_permille": 200,
                    "memory_permille": 300,
                    "compute_offer": {
                        "schema": "molten.compute.offer.v1",
                        "host_id": "aspen3",
                        "revision": 5,
                        "topology_generation": 3,
                        "observed_at_ms": observed_at_ms,
                        "accelerators": [
                            {
                                "device_id": "rocm0",
                                "kind": "amd_rocm_gpu",
                                "label": "Radeon 8060S",
                                "vram_total_mib": 102400,
                                "vram_used_mib": 16384,
                                "compute_util_permille": 220,
                                "unified_memory_pool": true,
                                "hotplug_state": "attached",
                                "generation_epoch": 1
                            },
                            {
                                "device_id": "usb4-rtx5080",
                                "kind": "nvidia_cuda_gpu",
                                "label": "RTX 5080 eGPU",
                                "vram_total_mib": 16384,
                                "vram_used_mib": 0,
                                "compute_util_permille": 0,
                                "unified_memory_pool": false,
                                "hotplug_state": "detached",
                                "generation_epoch": 2
                            }
                        ],
                        "warm_model_digests": [],
                        "kv_cache_prefixes": [],
                        "peer_links": []
                    }
                }
            },
            {
                "machine": "britton-desktop",
                "health": "available",
                "state": "reporting",
                "draining": false,
                "sessions": 1,
                "pressure": {
                    "cpu_permille": 100,
                    "memory_permille": 200,
                    "compute_offer": {
                        "schema": "molten.compute.offer.v1",
                        "host_id": "britton-desktop",
                        "revision": 1,
                        "topology_generation": 1,
                        "observed_at_ms": observed_at_ms,
                        "accelerators": [
                            {
                                "device_id": "tt-p150a-0",
                                "kind": "tenstorrent_blackhole",
                                "label": "Tenstorrent Blackhole P150a",
                                "vram_total_mib": 32768,
                                "vram_used_mib": 4096,
                                "compute_util_permille": 300,
                                "unified_memory_pool": false,
                                "hotplug_state": "attached",
                                "generation_epoch": 1
                            },
                            {
                                "device_id": "tt-p150a-1",
                                "kind": "tenstorrent_blackhole",
                                "label": "Tenstorrent Blackhole P150a",
                                "vram_total_mib": 32768,
                                "vram_used_mib": 0,
                                "compute_util_permille": 100,
                                "unified_memory_pool": false,
                                "hotplug_state": "attached",
                                "generation_epoch": 1
                            }
                        ],
                        "warm_model_digests": [],
                        "kv_cache_prefixes": [],
                        "peer_links": []
                    }
                }
            }
        ]
    });

    let snap = build_pulse_snapshot(PulseInputs {
        observed_at_ms,
        claims_json: None,
        machines_json: Some(&machines),
        cas_online_by_host: &BTreeMap::new(),
        local: &LocalHostTelemetry::default(),
        swarm_news: Vec::new(),
        deploy_receipts: Vec::new(),
        lattice_runs: Vec::new(),
        ai_subscriptions: Vec::new(),
        slurm_nodes: Vec::new(),
    });

    // Live fleet_max_gpus = 2 (aspen2 ROCm+XDNA) + 1 (aspen3 ROCm; detached RTX 5080 excluded) + 2 (desktop Blackhole) = 5.
    assert_eq!(snap.fleet_max_gpus, 5);
    assert_eq!(
        snap.fleet_accelerators_by_kind.get("amd_rocm_gpu"),
        Some(&2)
    );
    assert_eq!(
        snap.fleet_accelerators_by_kind.get("amd_xdna_npu"),
        Some(&1)
    );
    assert_eq!(
        snap.fleet_accelerators_by_kind.get("tenstorrent_blackhole"),
        Some(&2)
    );
    assert_eq!(
        snap.fleet_accelerators_by_kind.get("nvidia_cuda_gpu"),
        None,
        "detached hot-plug RTX 5080 must not count toward live attached GPUs"
    );

    let aspen2_cap = snap
        .compute_capacity
        .iter()
        .find(|c| c.host == "aspen2")
        .ok_or_else(|| "missing aspen2 capacity".to_owned())?;
    assert_eq!(aspen2_cap.accelerator_count, 2);
    assert_eq!(aspen2_cap.gpu_mem_total_mib, Some(57_344));
    assert_eq!(aspen2_cap.vram_headroom_mib, Some(53_248));
    assert_eq!(aspen2_cap.warm_model_count, 1);
    assert_eq!(aspen2_cap.rdma_tb_peers, vec!["aspen3".to_owned()]);
    assert!(aspen2_cap.inference_ready);
    assert!(aspen2_cap.training_ready);

    let desktop_cap = snap
        .compute_capacity
        .iter()
        .find(|c| c.host == "britton-desktop")
        .ok_or_else(|| "missing desktop capacity".to_owned())?;
    assert_eq!(desktop_cap.accelerator_count, 2);
    assert_eq!(desktop_cap.gpu_mem_total_mib, Some(65_536));
    assert_eq!(desktop_cap.vram_headroom_mib, Some(61_440));
    assert!(
        desktop_cap
            .gpu_label
            .as_deref()
            .is_some_and(|l| l.contains("2x Tenstorrent Blackhole P150a"))
    );
    assert_eq!(snap.fleet_vram_total_mib, 57_344 + 102_400 + 65_536);
    assert_eq!(snap.fleet_vram_headroom_mib, 53_248 + 86_016 + 61_440);
    Ok(())
}

#[test]
fn b6_detached_compute_offer_stays_authoritative_and_slurm_gres_strips_parens() -> Result<(), String>
{
    let observed_at_ms = 1_796_800_000_000_u64;
    // aspen3 publishes a live compute_offer where ALL accelerators are detached/faulted;
    // even though Slurm still lists static gres and 104 GiB RAM (Strix Halo heuristic),
    // the live compute_offer must remain authoritative (0 attached GPUs, 0 VRAM headroom).
    let machines = json!({
        "machines": [
            {
                "machine": "aspen3",
                "health": "available",
                "state": "reporting",
                "draining": false,
                "sessions": 1,
                "pressure": {
                    "cpu_permille": 100,
                    "memory_permille": 200,
                    "compute_offer": {
                        "schema": "molten.compute.offer.v1",
                        "host_id": "aspen3",
                        "revision": 9,
                        "topology_generation": 4,
                        "observed_at_ms": observed_at_ms,
                        "accelerators": [
                            {
                                "device_id": "usb4-rtx5080",
                                "kind": "nvidia_cuda_gpu",
                                "label": "RTX 5080 eGPU",
                                "vram_total_mib": 16384,
                                "vram_used_mib": 0,
                                "compute_util_permille": 0,
                                "unified_memory_pool": false,
                                "hotplug_state": "detached",
                                "generation_epoch": 2
                            }
                        ],
                        "warm_model_digests": [],
                        "kv_cache_prefixes": [],
                        "peer_links": []
                    }
                }
            }
        ]
    });
    let slurm_nodes = parse_sinfo_output(
        "\
aspen3|compute|0/32/0/32|106496|gpu:rtx5080:1(S:0-1)|idle
gpu-node-a|compute|0/16/0/16|65536|gpu:rtx5080:1(S:0-1)|idle
gpu-node-b|compute|0/16/0/16|65536|gpu:a100:2(IDX:0-1)|idle
",
    );

    let snap = build_pulse_snapshot(PulseInputs {
        observed_at_ms,
        claims_json: None,
        machines_json: Some(&machines),
        cas_online_by_host: &BTreeMap::new(),
        local: &LocalHostTelemetry::default(),
        swarm_news: Vec::new(),
        deploy_receipts: Vec::new(),
        lattice_runs: Vec::new(),
        ai_subscriptions: Vec::new(),
        slurm_nodes,
    });

    let aspen3 = snap
        .compute_capacity
        .iter()
        .find(|c| c.host == "aspen3")
        .ok_or_else(|| "missing aspen3 capacity".to_owned())?;
    assert_eq!(aspen3.accelerator_count, 0);
    assert_eq!(aspen3.gpu_mem_total_mib, Some(0));
    assert_eq!(aspen3.vram_headroom_mib, Some(0));
    assert!(!aspen3.unified_memory_pool);
    assert!(!aspen3.inference_ready);
    assert!(!aspen3.training_ready);

    // Hosts without compute_offer parse parenthesized Slurm GRES suffixes accurately.
    let node_a = snap
        .compute_capacity
        .iter()
        .find(|c| c.host == "gpu-node-a")
        .ok_or_else(|| "missing gpu-node-a capacity".to_owned())?;
    assert_eq!(node_a.accelerator_count, 1);

    let node_b = snap
        .compute_capacity
        .iter()
        .find(|c| c.host == "gpu-node-b")
        .ok_or_else(|| "missing gpu-node-b capacity".to_owned())?;
    assert_eq!(node_b.accelerator_count, 2);

    // Fleet total: 0 (aspen3 detached offer) + 1 (gpu-node-a) + 2 (gpu-node-b) = 3.
    assert_eq!(snap.fleet_max_gpus, 3);
    Ok(())
}
