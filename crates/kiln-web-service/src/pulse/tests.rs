use std::collections::BTreeMap;

use serde_json::json;

use super::core::{
    DeployReceiptSummary, DrmGpuReading, FleetPulseSnapshot, LatticeRunSummary, LocalHostTelemetry,
    PulseInputs, RawReceiptInput, SwarmNewsSummary, apply_lattice_run_show_summary,
    build_pulse_snapshot, bytes_to_mib, compute_config_synced, count_active_agents_by_host,
    format_epoch_ms_rfc3339_utc, is_vmm_process_name, parse_active_agents,
    parse_and_sort_deploy_receipts, parse_lattice_run_json, parse_lattice_run_show_summary,
    parse_lattice_runs_list_output, parse_swarm_news_json, parse_sysfs_u64, path_basename,
    sanitize_swarm_author, select_primary_drm_gpu, DEPLOY_RECEIPT_SCHEMA, FLEET_PULSE_SCHEMA,
    MAX_ACTIVE_AGENTS, MAX_DEPLOY_RECEIPTS, MAX_LATTICE_RUNS, MAX_PULSE_HOSTS, MAX_SWARM_NEWS,
    MAX_TOUCHED_SAMPLE, SHIP_RECEIPT_SCHEMA,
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
    let first_scanned = scanned.first().ok_or_else(|| "missing scanned[0]".to_owned())?;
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
            current_system_gen: Some("gen-42".to_owned()),
        },
        swarm_news: Vec::new(),
        deploy_receipts: Vec::new(),
        lattice_runs: Vec::new(),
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
    let decoded: FleetPulseSnapshot =
        serde_json::from_str(data_line).map_err(|e| e.to_string())?;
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

    let oldest = runs.last().ok_or_else(|| "missing runs.last()".to_owned())?;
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
    });
    let ids: Vec<&str> = snap.lattice_runs.iter().map(|r| r.run_id.as_str()).collect();
    assert_eq!(ids, vec!["100", "99", "9"]);
    let verdicts: Vec<&str> = snap.lattice_runs.iter().map(|r| r.verdict.as_str()).collect();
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
fn select_primary_drm_gpu_prefers_discrete_vram_and_tiebreaks_deterministically() -> Result<(), String>
{
    assert_eq!(select_primary_drm_gpu(&[]), None);
    assert_eq!(
        select_primary_drm_gpu(&[DrmGpuReading {
            card_name: "card0".to_owned(),
            gpu_util_pct: None,
            vram_used_mib: None,
            vram_total_mib: None,
        }]),
        None
    );

    // 2 GiB iGPU on card0 must not shadow 32 GiB discrete GPU on card1 even if card0 is busier.
    let igpu = DrmGpuReading {
        card_name: "card0".to_owned(),
        gpu_util_pct: Some(50),
        vram_used_mib: Some(104),
        vram_total_mib: Some(2048),
    };
    let discrete = DrmGpuReading {
        card_name: "card1".to_owned(),
        gpu_util_pct: Some(12),
        vram_used_mib: Some(4096),
        vram_total_mib: Some(32_768),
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
    };
    let gpu_busy = DrmGpuReading {
        card_name: "card1".to_owned(),
        gpu_util_pct: Some(88),
        vram_used_mib: Some(12_000),
        vram_total_mib: Some(24_576),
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
    };
    let card0 = DrmGpuReading {
        card_name: "card0".to_owned(),
        gpu_util_pct: Some(20),
        vram_used_mib: Some(2048),
        vram_total_mib: Some(16_384),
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
    std::fs::write(c0_dev.join("mem_info_vram_used"), format!("{}\n", 104 * mib))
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

    let (util, used, total) = super::read_local_drm_gpu_telemetry(drm.path());
    assert_eq!((util, used, total), (Some(64), Some(8192), Some(24_576)));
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
    assert_eq!(parse_lattice_run_show_summary(show_running), Some((4, 4, None)));

    // 4. Failures > nodes saturates nodes_passed to 0.
    let show_saturating = "lifecycle terminal=true finished_epoch_ms=999 nodes=3 failures=9 cache_hits=0\n";
    assert_eq!(
        parse_lattice_run_show_summary(show_saturating),
        Some((0, 3, Some(999)))
    );

    // 5. Negative / malformed cases return None.
    assert_eq!(parse_lattice_run_show_summary(""), None);
    assert_eq!(parse_lattice_run_show_summary("run 121 valid=true\nowner unscoped\n"), None);
    assert_eq!(parse_lattice_run_show_summary("lifecycle terminal=true nodes=10\n"), None);
    assert_eq!(parse_lattice_run_show_summary("lifecycle terminal=true failures=0\n"), None);
    assert_eq!(
        parse_lattice_run_show_summary("lifecycle terminal=true nodes=abc failures=0\n"),
        None
    );
    assert_eq!(
        parse_lattice_run_show_summary("lifecycle terminal=true nodes=10 failures=bad\n"),
        None
    );

    // 6. End-to-end enrichment via apply_lattice_run_show_summary populates nodes + RFC 3339 finished_at.
    let mut runs = parse_lattice_runs_list_output(
        "run 121 | kiln-coevolution-gate | succeeded | attrs={}\n",
    );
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
