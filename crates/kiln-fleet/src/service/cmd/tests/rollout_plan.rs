//! Unit and CLI-dispatch tests for `speculative-plan` and `canary-plan` (`--local` and `--live`).

fn write_json_fixture(dir: &std::path::Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap_or_else(|error| unreachable!("{error}"));
    path.to_string_lossy().into_owned()
}

fn fleet_speculative_input(
    cached_closures: serde_json::Value,
    extra_builders: bool,
) -> serde_json::Value {
    let mut builders = vec![
        serde_json::json!({
            "machine": "aspen1",
            "arch": "x86_64-linux",
            "healthy": true,
            "paused": false,
            "active_slots": 1,
            "max_slots": 4,
            "iroh_endpoint_id": "iroh-aspen1"
        }),
        serde_json::json!({
            "machine": "aspen2",
            "arch": "x86_64-linux",
            "healthy": true,
            "paused": false,
            "active_slots": 0,
            "max_slots": 4,
            "iroh_endpoint_id": "iroh-aspen2"
        }),
        serde_json::json!({
            "machine": "britton-mac-pro",
            "arch": "aarch64-linux",
            "healthy": true,
            "paused": false,
            "active_slots": 0,
            "max_slots": 2,
            "iroh_endpoint_id": "iroh-mac-pro"
        }),
    ];
    if extra_builders {
        builders.reverse();
    }
    serde_json::json!({
        "commit": {
            "repo": "onixcomputer/onix-core",
            "change_id": "kvwllrqv",
            "commit_sha": "deadbeef0123456789",
            "affected_hosts": [
                {
                    "host": "britton-mac-pro",
                    "target_arch": "aarch64-linux",
                    "priority": 50
                },
                {
                    "host": "aspen2",
                    "target_arch": "x86_64-linux",
                    "priority": 100
                },
                {
                    "host": "aspen1",
                    "target_arch": "x86_64-linux",
                    "priority": 80,
                    "cas_publish_target": "iroh-cas://aspen-override"
                }
            ]
        },
        "builders": builders,
        "cached_closures": cached_closures
    })
}

fn three_wave_canary_plan(fence_epoch: u64) -> serde_json::Value {
    let gates = serde_json::json!([
        "tailscale",
        "onix_creds_agent",
        "aspen_vault",
        "onix_watchdog"
    ]);
    serde_json::json!({
        "rollout_id": "rollout-wave27-fleet",
        "commit_sha": "deadbeef0123456789",
        "fence_epoch": fence_epoch,
        "waves": [
            {
                "name": "wave0-canary-aspen2",
                "hosts": [
                    {
                        "host": "aspen2",
                        "previous_generation": "/nix/var/nix/profiles/system-41-link"
                    }
                ],
                "required_health_gates": gates,
                "watchdog_timeout_ms": 60_000
            },
            {
                "name": "wave1-aspen1",
                "hosts": [
                    {
                        "host": "aspen1",
                        "previous_generation": "/nix/var/nix/profiles/system-52-link"
                    }
                ],
                "required_health_gates": gates,
                "watchdog_timeout_ms": 60_000
            },
            {
                "name": "wave2-britton-mac-pro",
                "hosts": [
                    {
                        "host": "britton-mac-pro",
                        "previous_generation": "/nix/var/nix/profiles/system-18-link"
                    }
                ],
                "required_health_gates": gates,
                "watchdog_timeout_ms": 90_000
            }
        ]
    })
}

fn wave_success_events(fence: u64, wave_idx: usize, host: &str) -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({
            "host_deploy_succeeded": {
                "event_fence": fence,
                "wave_idx": wave_idx,
                "host": host
            }
        }),
        serde_json::json!({
            "health_check_reported": {
                "event_fence": fence,
                "wave_idx": wave_idx,
                "host": host,
                "gate": "tailscale",
                "healthy": true
            }
        }),
        serde_json::json!({
            "health_check_reported": {
                "event_fence": fence,
                "wave_idx": wave_idx,
                "host": host,
                "gate": "onix_creds_agent",
                "healthy": true
            }
        }),
        serde_json::json!({
            "health_check_reported": {
                "event_fence": fence,
                "wave_idx": wave_idx,
                "host": host,
                "gate": "aspen_vault",
                "healthy": true
            }
        }),
        serde_json::json!({
            "health_check_reported": {
                "event_fence": fence,
                "wave_idx": wave_idx,
                "host": host,
                "gate": "onix_watchdog",
                "healthy": true
            }
        }),
        serde_json::json!({
            "advance_wave": {
                "event_fence": fence
            }
        }),
    ]
}

#[test]
fn speculative_plan_routes_multi_arch_builders_and_deduplicates_cached_closures() {
    let raw = fleet_speculative_input(serde_json::json!([]), false).to_string();
    let raw_reversed = fleet_speculative_input(serde_json::json!([]), true).to_string();

    let planned = super::super::decode::rollout_plan::evaluate_speculative_plan_local(&raw)
        .unwrap_or_else(|error| unreachable!("expected valid speculative plan, got {error}"));
    let planned_reversed =
        super::super::decode::rollout_plan::evaluate_speculative_plan_local(&raw_reversed)
            .unwrap_or_else(|error| unreachable!("expected valid speculative plan, got {error}"));
    assert_eq!(planned, planned_reversed);

    assert_eq!(
        planned.get("schema").and_then(serde_json::Value::as_str),
        Some("kiln.fleet-speculative-local.v1")
    );
    assert_eq!(
        planned.get("job_count").and_then(serde_json::Value::as_u64),
        Some(3)
    );
    assert_eq!(
        planned
            .get("skipped_count")
            .and_then(serde_json::Value::as_u64),
        Some(0)
    );

    let jobs = planned
        .get("jobs")
        .and_then(serde_json::Value::as_array)
        .unwrap_or_else(|| unreachable!("jobs array missing"));
    assert_eq!(jobs.len(), 3);

    // Priority 100: aspen2 (x86_64) -> aspen2 x86_64 builder.
    let job0 = jobs.first().unwrap_or_else(|| unreachable!());
    assert_eq!(
        job0.get("target_host").and_then(serde_json::Value::as_str),
        Some("aspen2")
    );
    assert_eq!(
        job0.get("target_arch").and_then(serde_json::Value::as_str),
        Some("x86_64-linux")
    );
    assert_eq!(
        job0.get("assigned_builder")
            .and_then(serde_json::Value::as_str),
        Some("aspen2")
    );

    // Priority 80: aspen1 (x86_64) -> aspen1 x86_64 builder.
    let job1 = jobs.get(1).unwrap_or_else(|| unreachable!());
    assert_eq!(
        job1.get("target_host").and_then(serde_json::Value::as_str),
        Some("aspen1")
    );
    assert_eq!(
        job1.get("target_arch").and_then(serde_json::Value::as_str),
        Some("x86_64-linux")
    );
    assert_eq!(
        job1.get("assigned_builder")
            .and_then(serde_json::Value::as_str),
        Some("aspen1")
    );
    assert_eq!(
        job1.get("cas_publish_target")
            .and_then(serde_json::Value::as_str),
        Some("iroh-cas://aspen-override")
    );

    // Priority 50: britton-mac-pro (aarch64) -> britton-mac-pro aarch64 builder.
    let job2 = jobs.get(2).unwrap_or_else(|| unreachable!());
    assert_eq!(
        job2.get("target_host").and_then(serde_json::Value::as_str),
        Some("britton-mac-pro")
    );
    assert_eq!(
        job2.get("target_arch").and_then(serde_json::Value::as_str),
        Some("aarch64-linux")
    );
    assert_eq!(
        job2.get("assigned_builder")
            .and_then(serde_json::Value::as_str),
        Some("britton-mac-pro")
    );

    // Deduplicate cached closure: aspen2 already cached at commit_sha.
    let cached_raw = fleet_speculative_input(
        serde_json::json!([
            {
                "commit_sha": "deadbeef0123456789",
                "target_host": "aspen2"
            }
        ]),
        false,
    )
    .to_string();
    let cached_plan =
        super::super::decode::rollout_plan::evaluate_speculative_plan_local(&cached_raw)
            .unwrap_or_else(|error| unreachable!("expected valid cached plan, got {error}"));
    assert_eq!(
        cached_plan
            .get("job_count")
            .and_then(serde_json::Value::as_u64),
        Some(2)
    );
    assert_eq!(
        cached_plan
            .get("skipped_count")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    let skipped = cached_plan
        .get("skipped")
        .and_then(serde_json::Value::as_array)
        .unwrap_or_else(|| unreachable!("skipped array missing"));
    let first_skip = skipped.first().unwrap_or_else(|| unreachable!());
    assert_eq!(
        first_skip
            .get("target_host")
            .and_then(serde_json::Value::as_str),
        Some("aspen2")
    );
    assert_eq!(
        first_skip.get("reason"),
        Some(&serde_json::json!({
            "already_cached": {
                "commit_sha": "deadbeef0123456789"
            }
        }))
    );

    // CLI dispatch end-to-end exit 0.
    let dir = tempfile::tempdir().unwrap_or_else(|error| unreachable!("{error}"));
    let input_path = write_json_fixture(dir.path(), "speculative.json", &cached_raw);
    assert_eq!(
        super::super::main_with(&super::args(&[
            "speculative-plan",
            "--local",
            "--input",
            &input_path,
        ])),
        super::super::EXIT_OK
    );
}

#[test]
fn speculative_plan_rejects_malformed_json_unknown_fields_and_invalid_cli_args() {
    let malformed =
        super::super::decode::rollout_plan::evaluate_speculative_plan_local("{not-json");
    assert!(matches!(
        malformed,
        Err(ref value) if value.get("code").and_then(serde_json::Value::as_str) == Some("fleet_speculative_input")
    ));

    let mut unknown_top = fleet_speculative_input(serde_json::json!([]), false);
    if let Some(obj) = unknown_top.as_object_mut() {
        obj.insert("unexpected_field".into(), serde_json::json!(true));
    }
    let unknown_err = super::super::decode::rollout_plan::evaluate_speculative_plan_local(
        &unknown_top.to_string(),
    );
    assert!(matches!(
        unknown_err,
        Err(ref value) if value.get("code").and_then(serde_json::Value::as_str) == Some("fleet_speculative_input")
    ));

    // Duplicate builder machine rejected fail-closed.
    let dup_builders = serde_json::json!({
        "commit": {
            "repo": "onixcomputer/onix-core",
            "change_id": "kvwllrqv",
            "commit_sha": "deadbeef0123456789",
            "affected_hosts": []
        },
        "builders": [
            {
                "machine": "aspen1",
                "arch": "x86_64-linux",
                "healthy": true,
                "active_slots": 0,
                "max_slots": 4,
                "iroh_endpoint_id": "iroh-aspen1"
            },
            {
                "machine": "aspen1",
                "arch": "x86_64-linux",
                "healthy": true,
                "active_slots": 0,
                "max_slots": 4,
                "iroh_endpoint_id": "iroh-aspen1"
            }
        ],
        "cached_closures": []
    })
    .to_string();
    let dup_err =
        super::super::decode::rollout_plan::evaluate_speculative_plan_local(&dup_builders);
    assert!(matches!(
        dup_err,
        Err(ref value) if value.get("code").and_then(serde_json::Value::as_str) == Some("fleet_speculative_invalid")
    ));

    let dir = tempfile::tempdir().unwrap_or_else(|error| unreachable!("{error}"));
    let bad_path = write_json_fixture(dir.path(), "bad-spec.json", &unknown_top.to_string());
    assert_eq!(
        super::super::main_with(&super::args(&[
            "speculative-plan",
            "--local",
            "--input",
            &bad_path,
        ])),
        super::super::EXIT_REFUSED
    );
    assert_eq!(
        super::super::main_with(&super::args(&["speculative-plan", "--input", &bad_path])),
        super::super::EXIT_USAGE
    );
    assert_eq!(
        super::super::main_with(&super::args(&["speculative-plan", "--local"])),
        super::super::EXIT_USAGE
    );
    assert_eq!(
        super::super::main_with(&super::args(&[
            "speculative-plan",
            "--local",
            "--local",
            "--input",
            &bad_path,
        ])),
        super::super::EXIT_USAGE
    );
    assert_eq!(
        super::super::main_with(&super::args(&[
            "speculative-plan",
            "--local",
            "--input",
            "/nonexistent/speculative-plan.json",
        ])),
        super::super::EXIT_REFUSED
    );
}

#[test]
fn canary_plan_happy_path_three_wave_fleet_rollout_completes() {
    let mut events = vec![
        serde_json::json!({ "start": { "event_fence": 100 } }),
        serde_json::json!({ "fence_acquired": { "event_fence": 100 } }),
    ];
    events.extend(wave_success_events(101, 0, "aspen2"));
    events.extend(wave_success_events(102, 1, "aspen1"));
    events.extend(wave_success_events(103, 2, "britton-mac-pro"));

    let input = serde_json::json!({
        "plan": three_wave_canary_plan(100),
        "events": events
    })
    .to_string();

    let result = super::super::decode::rollout_plan::evaluate_canary_plan_local(&input)
        .unwrap_or_else(|error| unreachable!("expected completed rollout, got {error}"));

    assert_eq!(
        result.get("schema").and_then(serde_json::Value::as_str),
        Some("kiln.fleet-canary-local.v1")
    );
    assert_eq!(result.get("state"), Some(&serde_json::json!("completed")));
    assert_eq!(
        result.get("active_fence_epoch"),
        Some(&serde_json::json!(103))
    );
    assert_eq!(
        result.get("completed_waves"),
        Some(&serde_json::json!([0, 1, 2]))
    );
    assert_eq!(
        result.get("halted_subsequent_waves"),
        Some(&serde_json::json!([]))
    );
    assert_eq!(result.get("rollback_hosts"), Some(&serde_json::json!([])));

    let commands = result
        .get("commands")
        .and_then(serde_json::Value::as_array)
        .unwrap_or_else(|| unreachable!("commands array missing"));
    assert_eq!(commands.len(), 8);
    assert!(
        commands
            .first()
            .is_some_and(|c| c.get("acquire_fleet_fence").is_some())
    );
    assert!(
        commands
            .last()
            .is_some_and(|c| c.get("release_fleet_fence").is_some())
    );

    let deployed_hosts: Vec<&str> = commands
        .iter()
        .filter_map(|cmd| {
            cmd.get("deploy_host")
                .and_then(|inner| inner.get("host"))
                .and_then(serde_json::Value::as_str)
        })
        .collect();
    assert_eq!(deployed_hosts, vec!["aspen2", "aspen1", "britton-mac-pro"]);

    let dir = tempfile::tempdir().unwrap_or_else(|error| unreachable!("{error}"));
    let input_path = write_json_fixture(dir.path(), "canary-happy.json", &input);
    assert_eq!(
        super::super::main_with(&super::args(&[
            "canary-plan",
            "--local",
            "--input",
            &input_path,
        ])),
        super::super::EXIT_OK
    );
}

#[test]
fn canary_plan_failed_canary_aborts_rolls_back_aspen2_and_never_touches_subsequent_waves() {
    let input = serde_json::json!({
        "plan": three_wave_canary_plan(200),
        "events": [
            { "start": { "event_fence": 200 } },
            { "fence_acquired": { "event_fence": 200 } },
            {
                "host_deploy_succeeded": {
                    "event_fence": 201,
                    "wave_idx": 0,
                    "host": "aspen2"
                }
            },
            {
                "health_check_reported": {
                    "event_fence": 201,
                    "wave_idx": 0,
                    "host": "aspen2",
                    "gate": "tailscale",
                    "healthy": true
                }
            },
            {
                "health_check_reported": {
                    "event_fence": 201,
                    "wave_idx": 0,
                    "host": "aspen2",
                    "gate": "aspen_vault",
                    "healthy": false,
                    "detail": "vault sealed after activation"
                }
            }
        ]
    })
    .to_string();

    let result = super::super::decode::rollout_plan::evaluate_canary_plan_local(&input)
        .unwrap_or_else(|error| unreachable!("expected aborted rollback output, got {error}"));

    let aborted = result
        .get("state")
        .and_then(|s| s.get("aborted_and_rolled_back"))
        .unwrap_or_else(|| unreachable!("expected aborted_and_rolled_back state, got {result}"));
    assert_eq!(
        aborted
            .get("failed_wave")
            .and_then(serde_json::Value::as_u64),
        Some(0)
    );
    assert_eq!(
        aborted
            .get("failed_host")
            .and_then(serde_json::Value::as_str),
        Some("aspen2")
    );
    assert_eq!(
        result.get("rollback_hosts"),
        Some(&serde_json::json!(["aspen2"]))
    );
    assert_eq!(
        result.get("halted_subsequent_waves"),
        Some(&serde_json::json!([
            "wave1-aspen1",
            "wave2-britton-mac-pro"
        ]))
    );

    let commands = result
        .get("commands")
        .and_then(serde_json::Value::as_array)
        .unwrap_or_else(|| unreachable!("commands array missing"));

    // Explicit RollbackHost(aspen2) emitted with previous_generation.
    assert!(commands.iter().any(|cmd| {
        cmd == &serde_json::json!({
            "rollback_host": {
                "host": "aspen2",
                "target_generation": "/nix/var/nix/profiles/system-41-link"
            }
        })
    }));
    // Fleet fence released after rollback.
    assert!(
        commands
            .last()
            .is_some_and(|c| c.get("release_fleet_fence").is_some())
    );

    // Subsequent waves (aspen1, britton-mac-pro) are NEVER deployed, verified, or rolled back.
    for cmd in commands {
        for key in ["deploy_host", "verify_health_gates", "rollback_host"] {
            if let Some(host) = cmd
                .get(key)
                .and_then(|inner| inner.get("host"))
                .and_then(serde_json::Value::as_str)
            {
                assert_ne!(
                    host, "aspen1",
                    "aspen1 must never be touched after canary fail"
                );
                assert_ne!(
                    host, "britton-mac-pro",
                    "britton-mac-pro must never be touched after canary fail"
                );
            }
        }
    }

    let dir = tempfile::tempdir().unwrap_or_else(|error| unreachable!("{error}"));
    let input_path = write_json_fixture(dir.path(), "canary-abort.json", &input);
    assert_eq!(
        super::super::main_with(&super::args(&[
            "canary-plan",
            "--local",
            "--input",
            &input_path,
        ])),
        super::super::EXIT_OK
    );
}

#[test]
fn canary_plan_rejects_stale_fence_epoch_invalid_plan_and_unknown_fields() {
    // 1. Stale Kiln fence_epoch rejected fail-closed.
    let stale_fence_input = serde_json::json!({
        "plan": three_wave_canary_plan(50),
        "events": [
            { "start": { "event_fence": 55 } },
            { "fence_acquired": { "event_fence": 54 } }
        ]
    })
    .to_string();
    let stale_err =
        super::super::decode::rollout_plan::evaluate_canary_plan_local(&stale_fence_input);
    assert!(matches!(
        stale_err,
        Err(ref value)
            if value.get("code").and_then(serde_json::Value::as_str) == Some("fleet_canary_stale_fence")
                && value.get("event_index").and_then(serde_json::Value::as_u64) == Some(1)
    ));

    // 2. Invalid plan (empty waves) rejected fail-closed.
    let invalid_plan_input = serde_json::json!({
        "plan": {
            "rollout_id": "bad-rollout",
            "commit_sha": "deadbeef",
            "fence_epoch": 1,
            "waves": []
        },
        "events": []
    })
    .to_string();
    let plan_err =
        super::super::decode::rollout_plan::evaluate_canary_plan_local(&invalid_plan_input);
    assert!(matches!(
        plan_err,
        Err(ref value) if value.get("code").and_then(serde_json::Value::as_str) == Some("fleet_canary_invalid_plan")
    ));

    // 3. Unknown field rejected fail-closed.
    let unknown_field_input = serde_json::json!({
        "plan": three_wave_canary_plan(50),
        "events": [],
        "rogue_field": 42
    })
    .to_string();
    let unknown_err =
        super::super::decode::rollout_plan::evaluate_canary_plan_local(&unknown_field_input);
    assert!(matches!(
        unknown_err,
        Err(ref value) if value.get("code").and_then(serde_json::Value::as_str) == Some("fleet_canary_input")
    ));

    // CLI dispatch returns non-zero on all failure modes.
    let dir = tempfile::tempdir().unwrap_or_else(|error| unreachable!("{error}"));
    let stale_path = write_json_fixture(dir.path(), "canary-stale.json", &stale_fence_input);
    let unknown_path = write_json_fixture(dir.path(), "canary-unknown.json", &unknown_field_input);
    assert_eq!(
        super::super::main_with(&super::args(&[
            "canary-plan",
            "--local",
            "--input",
            &stale_path,
        ])),
        super::super::EXIT_REFUSED
    );
    assert_eq!(
        super::super::main_with(&super::args(&[
            "canary-plan",
            "--local",
            "--input",
            &unknown_path,
        ])),
        super::super::EXIT_REFUSED
    );
    assert_eq!(
        super::super::main_with(&super::args(&["canary-plan", "--input", &stale_path])),
        super::super::EXIT_USAGE
    );
    assert_eq!(
        super::super::main_with(&super::args(&[
            "canary-plan",
            "--local",
            "--input",
            "/nonexistent/canary-plan.json",
        ])),
        super::super::EXIT_REFUSED
    );
}

#[test]
fn local_canary_plan_evaluates_watchdog_probes_and_refuses_use_live_fleet_offline() {
    // 1. Degraded probe holds within retry budget, while stale probe triggers AutoRollback.
    let degraded_input = serde_json::json!({
        "plan": three_wave_canary_plan(300),
        "events": [
            { "start": { "event_fence": 300 } },
            { "fence_acquired": { "event_fence": 300 } },
            {
                "host_deploy_succeeded": {
                    "event_fence": 300,
                    "wave_idx": 0,
                    "host": "aspen2"
                }
            }
        ],
        "watchdog_probes": [
            {
                "host": "aspen2",
                "systemd_units_active": false,
                "failed_units": ["onix-creds-agent.service"],
                "creds_agent_healthy": false,
                "vault_unsealed": true,
                "tailscale_reachable": true,
                "generation_digest": "sha256:gen42",
                "probe_age_secs": 5,
                "retry_attempt": 0
            }
        ],
        "watchdog_policy": {
            "max_probe_age_secs": 60,
            "expected_generation_digest": "sha256:gen42",
            "max_degraded_retries": 2
        }
    })
    .to_string();
    let deg_res = super::super::decode::rollout_plan::evaluate_canary_plan_local(&degraded_input)
        .unwrap_or_else(|error| unreachable!("expected degraded hold output, got {error}"));
    assert_eq!(
        deg_res.pointer("/state/awaiting_health_proof/wave_idx"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        deg_res.pointer("/watchdog_evaluations/0/outcome"),
        Some(&serde_json::json!("degraded"))
    );
    assert_eq!(
        deg_res.pointer("/watchdog_evaluations/0/action/hold_and_retry/remaining_retries"),
        Some(&serde_json::json!(1))
    );

    // 2. Offline --local refuses use_live_fleet: true fail-closed on both planners.
    let live_spec = serde_json::json!({
        "use_live_fleet": true,
        "commit": {
            "repo": "onixcomputer/onix-core",
            "change_id": "kvwllrqv",
            "commit_sha": "deadbeef0123456789",
            "affected_hosts": []
        }
    })
    .to_string();
    let live_spec_err =
        super::super::decode::rollout_plan::evaluate_speculative_plan_local(&live_spec);
    assert!(matches!(
        live_spec_err,
        Err(ref value) if value.get("code").and_then(serde_json::Value::as_str) == Some("fleet_speculative_input")
    ));

    let live_canary = serde_json::json!({
        "use_live_fleet": true,
        "plan": three_wave_canary_plan(10)
    })
    .to_string();
    let live_canary_err =
        super::super::decode::rollout_plan::evaluate_canary_plan_local(&live_canary);
    assert!(matches!(
        live_canary_err,
        Err(ref value) if value.get("code").and_then(serde_json::Value::as_str) == Some("fleet_canary_input")
    ));
}

struct LoopbackLiveFleet {
    _dir: tempfile::TempDir,
    service: std::sync::Arc<crate::api::Service>,
    url: String,
}

fn spawn_live_rollout_loopback_fleet() -> Result<LoopbackLiveFleet, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixcomputer/onix-core".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    std::fs::write(
        dir.path().join("enrollment.json"),
        serde_json::to_vec(&enrollment)?,
    )?;
    let ep_aspen1 = "1111111111111111111111111111111111111111111111111111111111111111";
    let ep_aspen2 = "2222222222222222222222222222222222222222222222222222222222222222";
    let ep_mac_pro = "3333333333333333333333333333333333333333333333333333333333333333";
    let cfg_json = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "britton-desktop",
        "listen": ["127.0.0.1:0"],
        "peers": {
            "aspen1.tail.ts.net": "aspen1",
            "aspen2.tail.ts.net": "aspen2",
            "britton-mac-pro.tail.ts.net": "britton-mac-pro"
        },
        "iroh_peers": {
            ep_aspen1: "aspen1",
            ep_aspen2: "aspen2",
            ep_mac_pro: "britton-mac-pro"
        },
        "operators": ["britton-desktop"],
        "tailscale": "/run/current-system/sw/bin/tailscale",
        "implementer": {
            "database": dir.path().join("implementer.sqlite"),
            "enrollment": dir.path().join("enrollment.json"),
        },
        "inventory": dir.path().join("inventory.json"),
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "authority_operator": "britton-desktop",
    });
    let parsed = crate::config::FleetConfig::from_json(&serde_json::to_vec(&cfg_json)?)?;
    let service = std::sync::Arc::new(crate::api::Service::new(parsed)?);
    let listeners = crate::server::bind(&["127.0.0.1:0".parse()?])?;
    let address = listeners
        .first()
        .ok_or("missing loopback listener")?
        .local_addr()?;
    let _threads = crate::server::spawn(listeners, &service)?;
    Ok(LoopbackLiveFleet {
        _dir: dir,
        service,
        url: format!("http://{address}"),
    })
}

fn report_live_host_status(
    client: &crate::client::ApiClient,
    machine: &str,
    rev: &str,
    generation: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let payload = serde_json::json!({
        "observed_rev": rev,
        "observed_generation": generation,
        "system_path": format!("/nix/store/00000000000000000000000000000000-nixos-system-{machine}"),
        "conditions": [
            {
                "kind": "ready",
                "status": "true",
                "observed_generation": generation,
                "reason": "systemd ready",
                "updated_ms": crate::log::now_ms()
            },
            {
                "kind": "smoke_passed",
                "status": "true",
                "observed_generation": generation,
                "reason": "onix-watchdog green",
                "updated_ms": crate::log::now_ms()
            }
        ]
    });
    let (status, body) = client.request(
        "POST",
        &format!("/v1/machines/{machine}/status"),
        Some(&payload),
    )?;
    assert_eq!(status, 200, "failed to report status for {machine}: {body}");
    Ok(())
}

#[test]
fn live_cli_decoders_build_expected_requests_and_reject_invalid_flags() {
    let spec_req =
        super::super::decode::rollout_plan::parse_speculative_plan_live(&super::args(&[
            "--live",
            "--rev",
            "deadbeef0123456789",
            "--arch",
            "x86_64-linux,aarch64-linux",
            "--server",
            "http://127.0.0.1:8095",
        ]));
    assert_eq!(
        spec_req,
        Ok(Ok(super::super::args::ParsedRequest {
            server: Some("http://127.0.0.1:8095".to_owned()),
            method: "POST",
            path: "/v1/fleet/speculative-plan".to_owned(),
            body: Some(serde_json::json!({
                "commit_rev": "deadbeef0123456789",
                "use_live_fleet": true,
                "arches": ["x86_64-linux", "aarch64-linux"],
            })),
        }))
    );

    let spec_repo_req =
        super::super::decode::rollout_plan::parse_speculative_plan_live(&super::args(&[
            "--live",
            "--rev",
            "abc12345",
            "--repo",
            "OnixResearch/kiln",
            "--change-id",
            "kvwllrqv",
        ]));
    assert_eq!(
        spec_repo_req,
        Ok(Ok(super::super::args::ParsedRequest {
            server: None,
            method: "POST",
            path: "/v1/fleet/speculative-plan".to_owned(),
            body: Some(serde_json::json!({
                "commit_rev": "abc12345",
                "use_live_fleet": true,
                "repo": "OnixResearch/kiln",
                "change_id": "kvwllrqv",
            })),
        }))
    );

    // Reject invalid live speculative-plan flag combinations fail-closed.
    for bad in [
        &["--live"][..],
        &["--live", "--live", "--rev", "abc123"][..],
        &["--live", "--local", "--rev", "abc123"][..],
        &["--live", "--rev", ""][..],
        &["--live", "--rev", "has space"][..],
        &["--live", "--rev", "abc123", "--arch", "riscv64-linux"][..],
        &["--live", "--rev", "abc123", "--arch", ""][..],
        &["--live", "--rev", "abc123", "--input", "/tmp/a.json"][..],
        &["--live", "--input", "/tmp/a.json", "--arch", "x86_64-linux"][..],
    ] {
        assert!(
            super::super::decode::rollout_plan::parse_speculative_plan_live(&super::args(bad))
                .is_err(),
            "expected usage error for {bad:?}"
        );
    }

    // Canary --live hydrates use_live_fleet: true into the JSON input object.
    let dir = tempfile::tempdir().unwrap_or_else(|error| unreachable!("{error}"));
    let canary_body = serde_json::json!({
        "plan": three_wave_canary_plan(700),
        "events": [
            { "start": { "event_fence": 700 } },
            { "fence_acquired": { "event_fence": 700 } }
        ]
    });
    let canary_path = write_json_fixture(dir.path(), "canary-live.json", &canary_body.to_string());
    let canary_req = super::super::decode::rollout_plan::parse_canary_plan_live(&super::args(&[
        "--live",
        "--input",
        &canary_path,
        "--server",
        "http://127.0.0.1:8095",
    ]));
    let expected_canary_body = serde_json::json!({
        "plan": three_wave_canary_plan(700),
        "events": [
            { "start": { "event_fence": 700 } },
            { "fence_acquired": { "event_fence": 700 } }
        ],
        "use_live_fleet": true
    });
    assert_eq!(
        canary_req,
        Ok(Ok(super::super::args::ParsedRequest {
            server: Some("http://127.0.0.1:8095".to_owned()),
            method: "POST",
            path: "/v1/fleet/canary-plan".to_owned(),
            body: Some(expected_canary_body),
        }))
    );

    // Reject invalid live canary-plan flags.
    for bad in [
        &["--live"][..],
        &["--live", "--live", "--input", &canary_path][..],
        &["--live", "--local", "--input", &canary_path][..],
        &["--live", "--input", &canary_path, "--rev", "abc"][..],
    ] {
        assert!(
            super::super::decode::rollout_plan::parse_canary_plan_live(&super::args(bad)).is_err(),
            "expected usage error for {bad:?}"
        );
    }
    assert_eq!(
        super::super::main_with(&super::args(&[
            "canary-plan",
            "--live",
            "--input",
            "/nonexistent/canary-live.json",
            "--server",
            "http://127.0.0.1:9",
        ])),
        super::super::EXIT_REFUSED
    );
}

#[test]
fn live_cli_speculative_and_canary_plan_roundtrip_against_loopback_server()
-> Result<(), Box<dyn std::error::Error>> {
    let fleet = spawn_live_rollout_loopback_fleet()?;
    let client = crate::client::ApiClient::new(&fleet.url)?;

    report_live_host_status(&client, "britton-desktop", "base-rev", 10)?;
    report_live_host_status(&client, "aspen1", "base-rev", 52)?;
    report_live_host_status(&client, "aspen2", "base-rev", 41)?;
    report_live_host_status(&client, "britton-mac-pro", "base-rev", 18)?;

    // Pause aspen1 and claim-fence britton-desktop on the live server.
    let (pause_status, _) = client.request(
        "POST",
        "/v1/machines/aspen1/pause",
        Some(&serde_json::json!({ "reason": "live cli test pause" })),
    )?;
    assert_eq!(pause_status, 200);
    let (claim_status, _) = client.request(
        "POST",
        "/v1/claims",
        Some(&serde_json::json!({
            "scope": "britton-desktop system",
            "purpose": "live cli fence test",
            "tool": "onix-deploy",
            "session": "live-cli-test",
            "lease_minutes": 15
        })),
    )?;
    assert_eq!(claim_status, 201);

    // 1. CLI `speculative-plan --live --rev ... --arch ... --server ...` end-to-end exit 0.
    let spec_args = super::args(&[
        "speculative-plan",
        "--live",
        "--rev",
        "deadbeef0123456789",
        "--arch",
        "x86_64-linux,aarch64-linux",
        "--server",
        &fleet.url,
    ]);
    assert_eq!(super::super::main_with(&spec_args), super::super::EXIT_OK);

    // Verify exact server response for the CLI-constructed speculative-plan payload.
    let parsed_spec = super::super::decode::rollout_plan::parse_speculative_plan_live(
        spec_args.get(1..).unwrap_or(&[]),
    )
    .map_err(|usage| usage.0)?
    .map_err(|err| err.to_string())?;
    let (spec_status, spec_body) = client.request(
        parsed_spec.method,
        &parsed_spec.path,
        parsed_spec.body.as_ref(),
    )?;
    assert_eq!(
        spec_status, 200,
        "live speculative-plan failed: {spec_body}"
    );
    assert_eq!(
        spec_body.get("schema").and_then(serde_json::Value::as_str),
        Some("kiln.fleet-speculative.v1")
    );
    assert_eq!(
        spec_body
            .get("commit_sha")
            .and_then(serde_json::Value::as_str),
        Some("deadbeef0123456789")
    );
    let jobs = spec_body
        .get("jobs")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing jobs array")?;
    assert_eq!(jobs.len(), 4);
    for job in jobs {
        let assigned = job
            .get("assigned_builder")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing assigned_builder")?;
        assert_ne!(assigned, "aspen1", "paused aspen1 must not be assigned");
        assert_ne!(
            assigned, "britton-desktop",
            "fenced britton-desktop must not be assigned"
        );
    }

    // Arch filter (`--arch aarch64-linux`) schedules ONLY aarch64-linux targets.
    let arm_req = super::super::decode::rollout_plan::parse_speculative_plan_live(&super::args(&[
        "--live",
        "--rev",
        "deadbeef0123456789",
        "--arch",
        "aarch64-linux",
        "--server",
        &fleet.url,
    ]))
    .map_err(|usage| usage.0)?
    .map_err(|err| err.to_string())?;
    let (arm_status, arm_body) =
        client.request(arm_req.method, &arm_req.path, arm_req.body.as_ref())?;
    assert_eq!(arm_status, 200);
    assert_eq!(
        arm_body
            .get("job_count")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    assert_eq!(
        arm_body.pointer("/jobs/0/assigned_builder"),
        Some(&serde_json::json!("britton-mac-pro"))
    );

    // 2. CLI `canary-plan --live --input PATH --server ...` hydrates use_live_fleet: true
    //    and gates Wave 1 onto paused aspen1 fail-closed!
    let dir = tempfile::tempdir()?;
    let canary_input = serde_json::json!({
        "plan": three_wave_canary_plan(800),
        "events": [
            { "start": { "event_fence": 800 } },
            { "fence_acquired": { "event_fence": 800 } },
            {
                "host_deploy_succeeded": {
                    "event_fence": 800,
                    "wave_idx": 0,
                    "host": "aspen2"
                }
            },
            {
                "watchdog_probe_reported": {
                    "event_fence": 800,
                    "wave_idx": 0,
                    "probe": {
                        "host": "aspen2",
                        "systemd_units_active": true,
                        "creds_agent_healthy": true,
                        "vault_unsealed": true,
                        "tailscale_reachable": true,
                        "generation_digest": "sha256:gen42",
                        "probe_age_secs": 3
                    },
                    "policy": {
                        "max_probe_age_secs": 60,
                        "expected_generation_digest": "sha256:gen42"
                    }
                }
            },
            { "advance_wave": { "event_fence": 800 } }
        ]
    });
    let canary_path = write_json_fixture(
        dir.path(),
        "canary-live-roundtrip.json",
        &canary_input.to_string(),
    );
    let canary_args = super::args(&[
        "canary-plan",
        "--live",
        "--input",
        &canary_path,
        "--server",
        &fleet.url,
    ]);
    assert_eq!(super::super::main_with(&canary_args), super::super::EXIT_OK);

    let parsed_canary = super::super::decode::rollout_plan::parse_canary_plan_live(
        canary_args.get(1..).unwrap_or(&[]),
    )
    .map_err(|usage| usage.0)?
    .map_err(|err| err.to_string())?;
    let (canary_status, canary_body) = client.request(
        parsed_canary.method,
        &parsed_canary.path,
        parsed_canary.body.as_ref(),
    )?;
    assert_eq!(canary_status, 200, "live canary-plan failed: {canary_body}");
    assert_eq!(
        canary_body
            .get("schema")
            .and_then(serde_json::Value::as_str),
        Some("kiln.fleet-canary.v1")
    );
    assert_eq!(
        canary_body.pointer("/state/aborted_and_rolled_back/failed_host"),
        Some(&serde_json::json!("aspen1"))
    );
    assert_eq!(
        canary_body.pointer("/live_fleet/blocked_hosts"),
        Some(&serde_json::json!(["aspen1"]))
    );
    Ok(())
}

#[test]
fn aspen2_canary_cutover_probe_json_conforms_to_live_canary_plan_api()
-> Result<(), Box<dyn std::error::Error>> {
    const ASPEN2_GEN_DIGEST: &str =
        "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system-aspen2";
    // Verbatim JSON emitted by `onixos/tools/canary-cutover-aspen2.nu --probe-only --json`
    // against pre-cutover `aspen2`.
    const PRE_CUTOVER_ASPEN2_PROBE_JSON: &str = r#"{
  "host": "aspen2",
  "systemd_units_active": false,
  "failed_units": [],
  "creds_agent_healthy": false,
  "vault_unsealed": false,
  "tailscale_reachable": true,
  "generation_digest": "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system-aspen2",
  "probe_age_secs": 0,
  "max_probe_age_secs": 60
}"#;

    // Strict `#[serde(deny_unknown_fields)]` struct conformance check.
    let parsed_probe: kiln_fleet_core::canary_rollout::WatchdogHealthProbe =
        serde_json::from_str(PRE_CUTOVER_ASPEN2_PROBE_JSON)?;
    assert_eq!(parsed_probe.host, "aspen2");
    assert_eq!(
        parsed_probe.generation_digest.as_deref(),
        Some(ASPEN2_GEN_DIGEST)
    );

    let fleet = spawn_live_rollout_loopback_fleet()?;
    let client = crate::client::ApiClient::new(&fleet.url)?;
    report_live_host_status(&client, "britton-desktop", "base-rev", 10)?;
    report_live_host_status(&client, "aspen1", "base-rev", 52)?;
    report_live_host_status(&client, "aspen2", "base-rev", 41)?;
    report_live_host_status(&client, "britton-mac-pro", "base-rev", 18)?;

    let pre_probe_value: serde_json::Value = serde_json::from_str(PRE_CUTOVER_ASPEN2_PROBE_JSON)?;
    let pre_cutover_req = serde_json::json!({
        "use_live_fleet": true,
        "plan": three_wave_canary_plan(900),
        "events": [
            { "start": { "event_fence": 900 } },
            { "fence_acquired": { "event_fence": 900 } },
            {
                "host_deploy_succeeded": {
                    "event_fence": 900,
                    "wave_idx": 0,
                    "host": "aspen2"
                }
            }
        ],
        "watchdog_probes": [pre_probe_value],
        "watchdog_policy": {
            "max_probe_age_secs": 60,
            "expected_generation_digest": ASPEN2_GEN_DIGEST
        }
    });

    // 1. Pre-cutover aspen2 probe deserializes cleanly and triggers fail-closed AutoRollback
    //    citing VaultSealed, CredsAgentUnhealthy, and SystemdUnitsInactive.
    let (pre_status, pre_body) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&pre_cutover_req))?;
    assert_eq!(
        pre_status, 200,
        "pre-cutover canary-plan failed: {pre_body}"
    );
    assert_eq!(
        pre_body.pointer("/watchdog_evaluations/0/host"),
        Some(&serde_json::json!("aspen2"))
    );
    assert_eq!(
        pre_body.pointer("/watchdog_evaluations/0/outcome"),
        Some(&serde_json::json!("failed"))
    );
    assert_eq!(
        pre_body.pointer("/watchdog_evaluations/0/action"),
        Some(&serde_json::json!("auto_rollback"))
    );
    let reasons = pre_body
        .pointer("/watchdog_evaluations/0/reasons")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing watchdog_evaluations[0].reasons")?;
    assert!(
        reasons.contains(&serde_json::json!("vault_sealed")),
        "expected VaultSealed in reasons: {reasons:?}"
    );
    assert!(
        reasons.contains(&serde_json::json!("creds_agent_unhealthy")),
        "expected CredsAgentUnhealthy in reasons: {reasons:?}"
    );
    assert!(
        reasons.contains(&serde_json::json!("systemd_units_inactive")),
        "expected SystemdUnitsInactive in reasons: {reasons:?}"
    );
    assert_eq!(
        pre_body.pointer("/state/aborted_and_rolled_back/failed_wave"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        pre_body.pointer("/state/aborted_and_rolled_back/failed_host"),
        Some(&serde_json::json!("aspen2"))
    );
    assert_eq!(
        pre_body.get("rollback_hosts"),
        Some(&serde_json::json!(["aspen2"]))
    );
    assert_eq!(
        pre_body.get("halted_subsequent_waves"),
        Some(&serde_json::json!([
            "wave1-aspen1",
            "wave2-britton-mac-pro"
        ]))
    );

    // 2. Post-cutover healthy aspen2 probe JSON with matching expected_generation_digest
    //    produces AdvanceNextWave and advances Wave 0.
    let post_cutover_probe = serde_json::json!({
        "host": "aspen2",
        "systemd_units_active": true,
        "failed_units": [],
        "creds_agent_healthy": true,
        "vault_unsealed": true,
        "tailscale_reachable": true,
        "generation_digest": ASPEN2_GEN_DIGEST,
        "expected_generation_digest": ASPEN2_GEN_DIGEST,
        "probe_age_secs": 0,
        "max_probe_age_secs": 60
    });
    let post_cutover_req = serde_json::json!({
        "use_live_fleet": true,
        "plan": three_wave_canary_plan(901),
        "events": [
            { "start": { "event_fence": 901 } },
            { "fence_acquired": { "event_fence": 901 } },
            {
                "host_deploy_succeeded": {
                    "event_fence": 901,
                    "wave_idx": 0,
                    "host": "aspen2"
                }
            }
        ],
        "watchdog_probes": [post_cutover_probe],
        "watchdog_policy": {
            "max_probe_age_secs": 60,
            "expected_generation_digest": ASPEN2_GEN_DIGEST
        }
    });
    let (post_status, post_body) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&post_cutover_req))?;
    assert_eq!(
        post_status, 200,
        "post-cutover canary-plan failed: {post_body}"
    );
    assert_eq!(
        post_body.pointer("/watchdog_evaluations/0/host"),
        Some(&serde_json::json!("aspen2"))
    );
    assert_eq!(
        post_body.pointer("/watchdog_evaluations/0/outcome"),
        Some(&serde_json::json!("healthy"))
    );
    assert_eq!(
        post_body.pointer("/watchdog_evaluations/0/action"),
        Some(&serde_json::json!("advance_next_wave"))
    );
    assert_eq!(
        post_body.get("completed_waves"),
        Some(&serde_json::json!([0]))
    );
    assert_eq!(
        post_body.get("rollback_hosts"),
        Some(&serde_json::json!([]))
    );

    // 3. Any extra/unknown field in the probe JSON fails closed with HTTP 400.
    let mut extra_field_probe: serde_json::Value =
        serde_json::from_str(PRE_CUTOVER_ASPEN2_PROBE_JSON)?;
    if let Some(obj) = extra_field_probe.as_object_mut() {
        obj.insert("unexpected_extra_field".to_owned(), serde_json::json!(true));
    }
    let bad_probe_req = serde_json::json!({
        "use_live_fleet": true,
        "plan": three_wave_canary_plan(902),
        "events": [
            { "start": { "event_fence": 902 } },
            { "fence_acquired": { "event_fence": 902 } }
        ],
        "watchdog_probes": [extra_field_probe]
    });
    let (bad_status, bad_body) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&bad_probe_req))?;
    assert_eq!(
        bad_status, 400,
        "unknown field in watchdog probe must fail closed with HTTP 400, got: {bad_body}"
    );
    assert_eq!(
        bad_body.get("code").and_then(serde_json::Value::as_str),
        Some("fleet_canary_input")
    );
    Ok(())
}

#[test]
fn cli_report_watchdog_probe_and_watchdog_probes_roundtrip_over_loopback_http()
-> Result<(), Box<dyn std::error::Error>> {
    const ASPEN2_GEN_DIGEST: &str =
        "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system-aspen2";
    const PRE_CUTOVER_ASPEN2_PROBE_JSON: &str = r#"{
  "host": "aspen2",
  "systemd_units_active": false,
  "failed_units": [],
  "creds_agent_healthy": false,
  "vault_unsealed": false,
  "tailscale_reachable": true,
  "generation_digest": "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system-aspen2",
  "probe_age_secs": 0,
  "max_probe_age_secs": 60
}"#;

    // 1. `--input -` and `--stdin` both parse verbatim `canary-cutover-aspen2.nu --probe-only --json`.
    let mut stdin_dash = std::io::Cursor::new(PRE_CUTOVER_ASPEN2_PROBE_JSON.as_bytes());
    let req_dash = super::super::decode::rollout_plan::parse_report_watchdog_probe_with_reader(
        &[
            "--input".to_owned(),
            "-".to_owned(),
            "--server".to_owned(),
            "http://127.0.0.1:9".to_owned(),
        ],
        &mut stdin_dash,
    )
    .map_err(|usage| usage.0)?
    .map_err(|err| err.to_string())?;
    assert_eq!(req_dash.method, "POST");
    assert_eq!(req_dash.path, "/v1/fleet/watchdog-probe");
    assert_eq!(
        req_dash
            .body
            .as_ref()
            .and_then(|v| v.get("host"))
            .and_then(serde_json::Value::as_str),
        Some("aspen2")
    );

    let mut stdin_flag = std::io::Cursor::new(PRE_CUTOVER_ASPEN2_PROBE_JSON.as_bytes());
    let req_stdin = super::super::decode::rollout_plan::parse_report_watchdog_probe_with_reader(
        &["--stdin".to_owned()],
        &mut stdin_flag,
    )
    .map_err(|usage| usage.0)?
    .map_err(|err| err.to_string())?;
    assert_eq!(req_stdin.path, "/v1/fleet/watchdog-probe");

    // 2. Mutual exclusion and missing input fail with Usage errors.
    let mut empty_stdin = std::io::Cursor::new(b"" as &[u8]);
    assert!(
        super::super::decode::rollout_plan::parse_report_watchdog_probe_with_reader(
            &[],
            &mut empty_stdin,
        )
        .is_err()
    );
    assert!(
        super::super::decode::rollout_plan::parse_report_watchdog_probe_with_reader(
            &["--input".to_owned(), "-".to_owned(), "--stdin".to_owned(),],
            &mut empty_stdin,
        )
        .is_err()
    );

    // 3. Unknown fields fail closed in CLI parser before hitting HTTP.
    let bad_json = r#"{
  "host": "aspen2",
  "systemd_units_active": true,
  "creds_agent_healthy": true,
  "vault_unsealed": true,
  "tailscale_reachable": true,
  "probe_age_secs": 0,
  "unexpected_extra": 123
}"#;
    let mut bad_stdin = std::io::Cursor::new(bad_json.as_bytes());
    let bad_outcome = super::super::decode::rollout_plan::parse_report_watchdog_probe_with_reader(
        &["--input".to_owned(), "-".to_owned()],
        &mut bad_stdin,
    )
    .map_err(|usage| usage.0)?;
    assert!(
        bad_outcome.is_err(),
        "unknown field must be refused fail-closed"
    );

    // 4. End-to-end loopback HTTP round-trip via `main_with`:
    //    - `kiln-fleet report-watchdog-probe --input <FILE> --server <URL>` (raw pre-cutover probe)
    //    - `kiln-fleet report-watchdog-probe --input <FILE> --server <URL>` (healthy post-cutover envelope)
    //    - `kiln-fleet watchdog-probes --server <URL>`
    let fleet = spawn_live_rollout_loopback_fleet()?;
    let tmp = tempfile::tempdir()?;
    let pre_file = tmp.path().join("aspen2-pre.json");
    std::fs::write(&pre_file, PRE_CUTOVER_ASPEN2_PROBE_JSON)?;
    let pre_exit = super::super::main_with(&[
        "report-watchdog-probe".to_owned(),
        "--input".to_owned(),
        pre_file.display().to_string(),
        "--server".to_owned(),
        fleet.url.clone(),
    ]);
    assert_eq!(pre_exit, super::super::EXIT_OK);

    let client = crate::client::ApiClient::new(&fleet.url)?;
    let (list_status_1, list_body_1) = client.request("GET", "/v1/fleet/watchdog-probes", None)?;
    assert_eq!(list_status_1, 200);
    assert_eq!(list_body_1.get("count"), Some(&serde_json::json!(1)));
    assert_eq!(
        list_body_1.pointer("/probes/0/evaluation/action"),
        Some(&serde_json::json!("auto_rollback"))
    );

    let healthy_envelope_file = tmp.path().join("aspen2-healthy-envelope.json");
    std::fs::write(
        &healthy_envelope_file,
        serde_json::to_vec(&serde_json::json!({
            "probe": {
                "host": "aspen2",
                "systemd_units_active": true,
                "failed_units": [],
                "creds_agent_healthy": true,
                "vault_unsealed": true,
                "tailscale_reachable": true,
                "generation_digest": ASPEN2_GEN_DIGEST,
                "probe_age_secs": 0,
                "max_probe_age_secs": 60
            },
            "policy": {
                "max_probe_age_secs": 60,
                "expected_generation_digest": ASPEN2_GEN_DIGEST,
                "max_degraded_retries": 0
            }
        }))?,
    )?;
    let post_exit = super::super::main_with(&[
        "report-watchdog-probe".to_owned(),
        "--input".to_owned(),
        healthy_envelope_file.display().to_string(),
        "--server".to_owned(),
        fleet.url.clone(),
    ]);
    assert_eq!(post_exit, super::super::EXIT_OK);

    let list_exit = super::super::main_with(&[
        "watchdog-probes".to_owned(),
        "--server".to_owned(),
        fleet.url.clone(),
    ]);
    assert_eq!(list_exit, super::super::EXIT_OK);

    let (list_status_2, list_body_2) = client.request("GET", "/v1/fleet/watchdog-probes", None)?;
    assert_eq!(list_status_2, 200);
    assert_eq!(list_body_2.get("count"), Some(&serde_json::json!(1)));
    assert_eq!(
        list_body_2.pointer("/probes/0/evaluation/action"),
        Some(&serde_json::json!("advance_next_wave"))
    );

    // 5. CLI rejects bad file containing unknown fields with EXIT_REFUSED.
    let bad_file = tmp.path().join("aspen2-bad.json");
    std::fs::write(&bad_file, bad_json)?;
    let bad_exit = super::super::main_with(&[
        "report-watchdog-probe".to_owned(),
        "--input".to_owned(),
        bad_file.display().to_string(),
        "--server".to_owned(),
        fleet.url,
    ]);
    assert_eq!(bad_exit, super::super::EXIT_REFUSED);
    Ok(())
}

#[test]
fn cli_rollout_status_decodes_and_roundtrips_over_loopback_http()
-> Result<(), Box<dyn std::error::Error>> {
    // 1. Decode valid forms with and without --server.
    let no_server =
        super::super::decode::rollout_plan::parse_rollout_status(&[]).map_err(|usage| usage.0)?;
    assert_eq!(no_server.method, "GET");
    assert_eq!(no_server.path, "/v1/fleet/rollout/status");
    assert!(no_server.server.is_none());
    assert!(no_server.body.is_none());

    let with_server = super::super::decode::rollout_plan::parse_rollout_status(&[
        "--server".to_owned(),
        "http://127.0.0.1:8095".to_owned(),
    ])
    .map_err(|usage| usage.0)?;
    assert_eq!(with_server.method, "GET");
    assert_eq!(with_server.path, "/v1/fleet/rollout/status");
    assert_eq!(with_server.server.as_deref(), Some("http://127.0.0.1:8095"));

    let with_since_seq = super::super::decode::rollout_plan::parse_rollout_status(&[
        "--since-seq".to_owned(),
        "5".to_owned(),
    ])
    .map_err(|usage| usage.0)?;
    assert_eq!(with_since_seq.method, "GET");
    assert_eq!(with_since_seq.path, "/v1/fleet/rollout/status?since_seq=5");
    assert!(with_since_seq.server.is_none());
    assert!(with_since_seq.body.is_none());

    let with_since_seq_and_server = super::super::decode::rollout_plan::parse_rollout_status(&[
        "--since-seq".to_owned(),
        "0".to_owned(),
        "--server".to_owned(),
        "http://127.0.0.1:8095".to_owned(),
    ])
    .map_err(|usage| usage.0)?;
    assert_eq!(
        with_since_seq_and_server.path,
        "/v1/fleet/rollout/status?since_seq=0"
    );
    assert_eq!(
        with_since_seq_and_server.server.as_deref(),
        Some("http://127.0.0.1:8095")
    );

    // 2. Reject unknown flags and invalid --since-seq values fail-closed.
    for bad_args in [
        vec!["--bogus".to_owned(), "1".to_owned()],
        vec!["--since-seq".to_owned(), "abc".to_owned()],
        vec!["--since-seq".to_owned(), "-1".to_owned()],
        vec!["--since-seq".to_owned(), "+5".to_owned()],
        vec!["--since-seq".to_owned(), String::new()],
        vec!["--since-seq".to_owned()],
        vec![
            "--since-seq".to_owned(),
            "1".to_owned(),
            "--since-seq".to_owned(),
            "2".to_owned(),
        ],
    ] {
        assert!(
            super::super::decode::rollout_plan::parse_rollout_status(&bad_args).is_err(),
            "expected parse_rollout_status to reject {bad_args:?}"
        );
    }
    assert_eq!(
        super::super::main_with(&["rollout-status".to_owned(), "--bogus".to_owned()]),
        super::super::EXIT_USAGE
    );
    assert_eq!(
        super::super::main_with(&[
            "rollout-status".to_owned(),
            "--since-seq".to_owned(),
            "abc".to_owned(),
        ]),
        super::super::EXIT_USAGE
    );

    // 3. End-to-end loopback HTTP roundtrip via `kiln-fleet rollout-status [--since-seq N] --server <URL>`
    //    and `ApiClient::rollout_status()` / `ApiClient::rollout_status_since(...)`.
    let fleet = spawn_live_rollout_loopback_fleet()?;
    let exit_code = super::super::main_with(&[
        "rollout-status".to_owned(),
        "--server".to_owned(),
        fleet.url.clone(),
    ]);
    assert_eq!(exit_code, super::super::EXIT_OK);

    let since_exit_code = super::super::main_with(&[
        "rollout-status".to_owned(),
        "--since-seq".to_owned(),
        "0".to_owned(),
        "--server".to_owned(),
        fleet.url.clone(),
    ]);
    assert_eq!(since_exit_code, super::super::EXIT_OK);

    let client = crate::client::ApiClient::new(&fleet.url)?;
    let (status, body) = client.rollout_status()?;
    assert_eq!(status, 200);
    assert_eq!(
        body.get("schema"),
        Some(&serde_json::json!("kiln.fleet-rollout-status.v1"))
    );
    assert_eq!(
        body.pointer("/policy/speculative_admission_mode"),
        Some(&serde_json::json!("dry_run_plan_only"))
    );
    assert_eq!(
        body.pointer("/loop_state/ticks_total"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        body.pointer("/loop_state/dedup_ring_capacity"),
        Some(&serde_json::json!(128))
    );
    assert!(body.pointer("/loop_state/filtered_since_seq").is_none());
    assert!(body.pointer("/loop_state/cursor_gap_detected").is_none());
    assert_eq!(
        body.pointer("/watchdog_inbox/count"),
        Some(&serde_json::json!(0))
    );

    let (since_status, since_body) = client.rollout_status_since(Some(5))?;
    assert_eq!(since_status, 200);
    assert_eq!(
        since_body.pointer("/loop_state/filtered_since_seq"),
        Some(&serde_json::json!(5))
    );
    assert_eq!(
        since_body.pointer("/loop_state/cursor_gap_detected"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        since_body.pointer("/loop_state/recent_transitions"),
        Some(&serde_json::json!([]))
    );
    Ok(())
}

#[test]
fn rollout_status_follow_flag_validation_and_bounds() {
    use super::super::decode::rollout_plan::{RolloutStatusCommand, parse_rollout_status_command};
    use super::super::live::rollout_follow::RolloutFollowConfig;

    // Valid --follow configurations (defaults, lower/upper bounds, flag ordering).
    assert_eq!(
        parse_rollout_status_command(&super::args(&["--follow"])),
        Ok(RolloutStatusCommand::Follow(RolloutFollowConfig {
            server: None,
            initial_since_seq: None,
            interval_ms: 1_000,
            max_polls: None,
            hosts: Vec::new(),
            until_settled: false,
        }))
    );
    assert_eq!(
        parse_rollout_status_command(&super::args(&[
            "--follow",
            "--interval-ms",
            "50",
            "--max-polls",
            "1",
        ])),
        Ok(RolloutStatusCommand::Follow(RolloutFollowConfig {
            server: None,
            initial_since_seq: None,
            interval_ms: 50,
            max_polls: Some(1),
            hosts: Vec::new(),
            until_settled: false,
        }))
    );
    assert_eq!(
        parse_rollout_status_command(&super::args(&[
            "--interval-ms",
            "60000",
            "--max-polls",
            "10000",
            "--since-seq",
            "42",
            "--server",
            "http://127.0.0.1:8095",
            "--follow",
        ])),
        Ok(RolloutStatusCommand::Follow(RolloutFollowConfig {
            server: Some("http://127.0.0.1:8095".to_owned()),
            initial_since_seq: Some(42),
            interval_ms: 60_000,
            max_polls: Some(10_000),
            hosts: Vec::new(),
            until_settled: false,
        }))
    );

    // Single-shot mode without --follow stays unchanged.
    assert_eq!(
        parse_rollout_status_command(&super::args(&["--since-seq", "7"])),
        Ok(RolloutStatusCommand::Once(
            super::super::args::ParsedRequest {
                server: None,
                method: "GET",
                path: "/v1/fleet/rollout/status?since_seq=7".to_owned(),
                body: None,
            }
        ))
    );

    // Fail-closed rejections: missing --follow, out-of-range bounds, non-digits, duplicates, unknown flags.
    for bad in [
        &["--interval-ms", "100"][..],
        &["--max-polls", "5"][..],
        &["--since-seq", "5", "--interval-ms", "100"][..],
        &["--since-seq", "5", "--max-polls", "2"][..],
        &["--follow", "--follow"][..],
        &["--follow", "--interval-ms", "0"][..],
        &["--follow", "--interval-ms", "49"][..],
        &["--follow", "--interval-ms", "60001"][..],
        &["--follow", "--interval-ms", "-50"][..],
        &["--follow", "--interval-ms", "+50"][..],
        &["--follow", "--interval-ms", "abc"][..],
        &["--follow", "--interval-ms", ""][..],
        &["--follow", "--interval-ms"][..],
        &["--follow", "--interval-ms", "50", "--interval-ms", "100"][..],
        &["--follow", "--max-polls", "0"][..],
        &["--follow", "--max-polls", "10001"][..],
        &["--follow", "--max-polls", "-1"][..],
        &["--follow", "--max-polls", "+1"][..],
        &["--follow", "--max-polls", "abc"][..],
        &["--follow", "--max-polls", ""][..],
        &["--follow", "--max-polls"][..],
        &["--follow", "--max-polls", "1", "--max-polls", "2"][..],
        &["--follow", "--since-seq", "-1"][..],
        &["--follow", "--since-seq", "+5"][..],
        &["--follow", "--since-seq", "abc"][..],
        &["--interval-ms", "--follow", "100"][..],
        &["--follow", "--unknown", "1"][..],
    ] {
        assert!(
            parse_rollout_status_command(&super::args(bad)).is_err(),
            "expected usage error for {bad:?}"
        );
    }

    // Top-level CLI returns EXIT_USAGE fail-closed for invalid follow flags.
    for cli_bad in [
        &["rollout-status", "--interval-ms", "100"][..],
        &["rollout-status", "--max-polls", "3"][..],
        &["rollout-status", "--follow", "--interval-ms", "49"][..],
        &["rollout-status", "--follow", "--interval-ms", "60001"][..],
        &["rollout-status", "--follow", "--max-polls", "0"][..],
        &["rollout-status", "--follow", "--max-polls", "10001"][..],
    ] {
        assert_eq!(
            super::super::main_with(&super::args(cli_bad)),
            super::super::EXIT_USAGE,
            "expected EXIT_USAGE for {cli_bad:?}"
        );
    }
}

#[test]
fn rollout_status_follow_cursor_advancement_idle_suppression_gap_and_errors()
-> Result<(), Box<dyn std::error::Error>> {
    use super::super::live::rollout_follow::{
        ROLLOUT_STATUS_STREAM_SCHEMA, RolloutFollowConfig, advance_cursor, run_follow_loop,
    };

    // 1. Pure monotonic cursor advancement rules.
    assert_eq!(advance_cursor(None, None, 0, false), 0);
    assert_eq!(advance_cursor(None, Some(5), 5, false), 5);
    assert_eq!(advance_cursor(Some(5), Some(7), 7, false), 7);
    assert_eq!(advance_cursor(Some(5), None, 5, false), 5);
    assert_eq!(advance_cursor(Some(99), None, 5, false), 99);
    assert_eq!(advance_cursor(Some(5), Some(80), 80, true), 80);
    assert_eq!(advance_cursor(Some(5), None, 80, true), 80);

    // 2. Deterministic multi-poll stream: initial empty poll, idle suppression,
    //    incremental events, eviction gap warning + resync, and clean recovery.
    let make_snapshot = |total: u64,
                         since_seq: Option<u64>,
                         gap: Option<bool>,
                         seqs: &[u64]|
     -> serde_json::Value {
        let transitions: Vec<serde_json::Value> = seqs
            .iter()
            .map(|seq| {
                serde_json::json!({
                    "seq": seq,
                    "observed_ms": 1_000 + seq,
                    "kind": "watchdog_canary_advanced",
                    "detail": format!("event-{seq}"),
                })
            })
            .collect();
        let mut loop_state = serde_json::json!({
            "transitions_total": total,
            "transition_ring_capacity": 64,
            "recent_transitions": transitions,
        });
        if let Some(obj) = loop_state.as_object_mut() {
            if let Some(cursor) = since_seq {
                obj.insert("filtered_since_seq".to_owned(), serde_json::json!(cursor));
            }
            if let Some(g) = gap {
                obj.insert("cursor_gap_detected".to_owned(), serde_json::json!(g));
            }
        }
        serde_json::json!({
            "schema": "kiln.fleet-rollout-status.v1",
            "loop_state": loop_state,
        })
    };

    let responses = std::collections::VecDeque::from(vec![
        Ok((200, make_snapshot(0, None, None, &[]))),
        Ok((200, make_snapshot(0, Some(0), Some(false), &[]))),
        Ok((200, make_snapshot(2, Some(0), Some(false), &[1, 2]))),
        Ok((200, make_snapshot(18, Some(2), Some(true), &[17, 18]))),
        Ok((200, make_snapshot(18, Some(18), Some(false), &[]))),
    ]);
    let mut responses = responses;
    let mut requested_cursors = Vec::new();
    let mut sleeps = Vec::new();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();

    let cfg = RolloutFollowConfig {
        server: None,
        initial_since_seq: None,
        interval_ms: 75,
        max_polls: Some(5),
        hosts: Vec::new(),
        until_settled: false,
    };
    let exit_code = run_follow_loop(
        &cfg,
        |since_seq| {
            requested_cursors.push(since_seq);
            responses
                .pop_front()
                .unwrap_or_else(|| Err("unexpected extra poll".to_owned()))
        },
        |duration| sleeps.push(duration),
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(exit_code, super::super::EXIT_OK);
    assert_eq!(
        requested_cursors,
        vec![None, Some(0), Some(0), Some(2), Some(18)]
    );
    assert_eq!(sleeps.len(), 4);
    assert!(
        sleeps
            .iter()
            .all(|d| *d == std::time::Duration::from_millis(75))
    );

    let stdout_str = String::from_utf8(stdout)?;
    let lines: Vec<serde_json::Value> = stdout_str
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<Vec<_>, _>>()?;
    // Polls 2 and 5 are idle and suppressed -> only polls 1, 3, and 4 emit NDJSON lines.
    assert_eq!(lines.len(), 3, "expected 3 emitted NDJSON lines: {lines:?}");

    let line0 = lines.first().ok_or("missing line 0")?;
    assert_eq!(
        line0.get("schema"),
        Some(&serde_json::json!(ROLLOUT_STATUS_STREAM_SCHEMA))
    );
    assert_eq!(line0.get("poll"), Some(&serde_json::json!(1)));
    assert_eq!(
        line0.get("requested_since_seq"),
        Some(&serde_json::json!(null))
    );
    assert_eq!(line0.get("cursor_seq"), Some(&serde_json::json!(0)));
    assert_eq!(
        line0.get("cursor_gap_detected"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        line0.get("new_transitions_count"),
        Some(&serde_json::json!(0))
    );

    let line1 = lines.get(1).ok_or("missing line 1")?;
    assert_eq!(line1.get("poll"), Some(&serde_json::json!(3)));
    assert_eq!(
        line1.get("requested_since_seq"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(line1.get("cursor_seq"), Some(&serde_json::json!(2)));
    assert_eq!(
        line1.get("new_transitions_count"),
        Some(&serde_json::json!(2))
    );

    let line2 = lines.get(2).ok_or("missing line 2")?;
    assert_eq!(line2.get("poll"), Some(&serde_json::json!(4)));
    assert_eq!(
        line2.get("requested_since_seq"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(line2.get("cursor_seq"), Some(&serde_json::json!(18)));
    assert_eq!(
        line2.get("cursor_gap_detected"),
        Some(&serde_json::json!(true))
    );

    let stderr_str = String::from_utf8(stderr)?;
    let stderr_lines: Vec<&str> = stderr_str.lines().collect();
    assert_eq!(
        stderr_lines.len(),
        1,
        "expected exactly one gap warning on stderr: {stderr_lines:?}"
    );
    let warning = stderr_lines.first().copied().unwrap_or("");
    assert!(warning.contains("warning: rollout transition cursor gap detected"));
    assert!(warning.contains("requested since_seq=2"));
    assert!(warning.contains("earliest retained seq=17"));
    assert!(warning.contains("resynced cursor_seq=18"));

    // 3. Non-200 HTTP response fails closed immediately without sleeping.
    let mut err_stdout = Vec::new();
    let mut err_stderr = Vec::new();
    let mut err_sleeps = 0_u64;
    let status_exit = run_follow_loop(
        &cfg,
        |_| Ok((503, serde_json::json!({ "error": "service unavailable" }))),
        |_| err_sleeps += 1,
        &mut err_stdout,
        &mut err_stderr,
    );
    assert_eq!(status_exit, super::super::EXIT_REFUSED);
    assert_eq!(err_sleeps, 0);
    assert!(err_stdout.is_empty());
    let err_json: serde_json::Value = serde_json::from_slice(&err_stderr)?;
    assert_eq!(err_json.get("status"), Some(&serde_json::json!(503)));

    // 4. Transport error fails closed immediately without sleeping.
    let mut transport_stdout = Vec::new();
    let mut transport_stderr = Vec::new();
    let mut transport_sleeps = 0_u64;
    let transport_exit = run_follow_loop(
        &cfg,
        |_| Err("connection refused".to_owned()),
        |_| transport_sleeps += 1,
        &mut transport_stdout,
        &mut transport_stderr,
    );
    assert_eq!(transport_exit, super::super::EXIT_REFUSED);
    assert_eq!(transport_sleeps, 0);
    assert!(transport_stdout.is_empty());
    let transport_json: serde_json::Value = serde_json::from_slice(&transport_stderr)?;
    assert_eq!(
        transport_json.get("error"),
        Some(&serde_json::json!("connection refused"))
    );
    Ok(())
}

#[test]
fn cli_rollout_status_follow_streams_incremental_updates_and_resyncs_after_ring_eviction()
-> Result<(), Box<dyn std::error::Error>> {
    use super::super::live::rollout_follow::{
        ROLLOUT_STATUS_STREAM_SCHEMA, RolloutFollowConfig, run_follow_loop,
    };

    const UNHEALTHY_PROBE_JSON: &str = r#"{
      "host": "aspen2",
      "systemd_units_active": false,
      "failed_units": ["onix-creds-agent.service"],
      "creds_agent_healthy": false,
      "vault_unsealed": false,
      "tailscale_reachable": true,
      "generation_digest": "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system-aspen2",
      "probe_age_secs": 0,
      "max_probe_age_secs": 60
    }"#;
    const HEALTHY_PROBE_JSON: &str = r#"{
      "host": "aspen2",
      "systemd_units_active": true,
      "failed_units": [],
      "creds_agent_healthy": true,
      "vault_unsealed": true,
      "tailscale_reachable": true,
      "generation_digest": "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system-aspen2",
      "probe_age_secs": 0,
      "max_probe_age_secs": 60
    }"#;

    let base_ms = crate::log::now_ms();
    let fleet = spawn_live_rollout_loopback_fleet()?;
    let client = crate::client::ApiClient::new(&fleet.url)?;
    let mut dispatcher = crate::dispatch::Dispatcher::new(std::sync::Arc::clone(&fleet.service))?;
    dispatcher.set_pressure_sampling_enabled(false);

    let commit1 = "dddddddddddddddddddddddddddddddddddddddd";
    report_live_host_status(&client, "aspen1", commit1, 1)?;
    report_live_host_status(&client, "aspen2", commit1, 1)?;
    report_live_host_status(&client, "britton-mac-pro", commit1, 1)?;

    let checkout_dir = tempfile::tempdir()?;
    let git_dir = checkout_dir.path().join(".git");
    std::fs::create_dir_all(git_dir.join("refs/heads"))?;
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;
    let checkout_str = checkout_dir.path().display().to_string();

    let (reload_status, reload_body) = client.request(
        "POST",
        "/v1/config/reload",
        Some(&serde_json::json!({
            "autonomous_rollout_enabled": true,
            "autonomous_rollout_checkout": checkout_str,
            "speculative_admission_mode": "admit_to_fleet_work"
        })),
    )?;
    assert_eq!(reload_status, 200, "config reload failed: {reload_body}");

    // Seed initial transitions: seq 1..=3.
    let _ = dispatcher.tick(base_ms + 1_000)?;

    let unhealthy_probe: serde_json::Value = serde_json::from_str(UNHEALTHY_PROBE_JSON)?;
    let healthy_probe: serde_json::Value = serde_json::from_str(HEALTHY_PROBE_JSON)?;

    let follow_cfg = RolloutFollowConfig {
        server: Some(fleet.url.clone()),
        initial_since_seq: None,
        interval_ms: 50,
        max_polls: Some(6),
        hosts: Vec::new(),
        until_settled: false,
    };

    let mut requested_cursors = Vec::new();
    let mut sleep_step = 0_u64;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut driver_error: Option<String> = None;

    let exit_code = run_follow_loop(
        &follow_cfg,
        |since_seq| {
            requested_cursors.push(since_seq);
            client.rollout_status_since(since_seq)
        },
        |_interval| {
            sleep_step += 1;
            let step_result: Result<(), String> = match sleep_step {
                // Between poll 1 & poll 2: trigger 2 live transitions (seq 4, 5).
                1 => (|| {
                    let (st1, _) = client.request(
                        "POST",
                        "/v1/fleet/watchdog-probe",
                        Some(&unhealthy_probe),
                    )?;
                    if st1 != 200 {
                        return Err(format!("probe 1 failed with HTTP {st1}"));
                    }
                    dispatcher
                        .tick(base_ms + 2_000)
                        .map_err(|e| e.to_string())?;
                    let (st2, _) =
                        client.request("POST", "/v1/fleet/watchdog-probe", Some(&healthy_probe))?;
                    if st2 != 200 {
                        return Err(format!("probe 2 failed with HTTP {st2}"));
                    }
                    dispatcher
                        .tick(base_ms + 3_000)
                        .map_err(|e| e.to_string())?;
                    Ok(())
                })(),
                // Between poll 2 & poll 3: idle (no new transitions).
                2 => Ok(()),
                // Between poll 3 & poll 4: drive 75 transitions -> total 80, evicting seq 1..=16.
                3 => (|| {
                    for idx in 0..75_u64 {
                        let (st, _) = client.request(
                            "POST",
                            "/v1/fleet/watchdog-probe",
                            Some(&healthy_probe),
                        )?;
                        if st != 200 {
                            return Err(format!("eviction probe {idx} failed with HTTP {st}"));
                        }
                        dispatcher
                            .tick(base_ms + 10_000 + idx * 100)
                            .map_err(|e| e.to_string())?;
                    }
                    Ok(())
                })(),
                // Between poll 4 & poll 5: idle after gap resync (must stay silent & not repeat warning).
                4 => Ok(()),
                // Between poll 5 & poll 6: drive 1 new transition (seq 81) after resync.
                5 => (|| {
                    let (st, _) =
                        client.request("POST", "/v1/fleet/watchdog-probe", Some(&healthy_probe))?;
                    if st != 200 {
                        return Err(format!("post-resync probe failed with HTTP {st}"));
                    }
                    dispatcher
                        .tick(base_ms + 30_000)
                        .map_err(|e| e.to_string())?;
                    Ok(())
                })(),
                _ => Ok(()),
            };
            if let Err(err) = step_result {
                driver_error = Some(err);
            }
        },
        &mut stdout,
        &mut stderr,
    );
    assert!(driver_error.is_none(), "driver error: {driver_error:?}");
    assert_eq!(exit_code, super::super::EXIT_OK);
    assert_eq!(
        requested_cursors,
        vec![None, Some(3), Some(5), Some(5), Some(80), Some(80)]
    );

    let extract_new_seqs = |line: &serde_json::Value| -> Vec<u64> {
        line.get("new_transitions")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.get("seq").and_then(serde_json::Value::as_u64))
                    .collect()
            })
            .unwrap_or_default()
    };

    let stdout_str = String::from_utf8(stdout)?;
    let emitted: Vec<serde_json::Value> = stdout_str
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<Vec<_>, _>>()?;
    // Polls 3 and 5 were idle and produced zero stdout lines.
    assert_eq!(
        emitted.len(),
        4,
        "expected 4 emitted NDJSON lines (polls 1, 2, 4, 6), got {}",
        emitted.len()
    );

    // Poll 1: initial snapshot + seq 1..=3.
    let p1 = emitted.first().ok_or("missing poll 1 line")?;
    assert_eq!(
        p1.get("schema"),
        Some(&serde_json::json!(ROLLOUT_STATUS_STREAM_SCHEMA))
    );
    assert_eq!(p1.get("poll"), Some(&serde_json::json!(1)));
    assert_eq!(p1.get("cursor_seq"), Some(&serde_json::json!(3)));
    assert_eq!(
        p1.get("cursor_gap_detected"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(extract_new_seqs(p1), vec![1, 2, 3]);

    // Poll 2: incremental seq 4..=5.
    let p2 = emitted.get(1).ok_or("missing poll 2 line")?;
    assert_eq!(p2.get("poll"), Some(&serde_json::json!(2)));
    assert_eq!(p2.get("requested_since_seq"), Some(&serde_json::json!(3)));
    assert_eq!(p2.get("cursor_seq"), Some(&serde_json::json!(5)));
    assert_eq!(
        p2.get("cursor_gap_detected"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(extract_new_seqs(p2), vec![4, 5]);

    // Poll 4: ring eviction -> cursor_gap_detected: true, retained 17..=80, cursor resyncs to 80.
    let p4 = emitted.get(2).ok_or("missing poll 4 line")?;
    assert_eq!(p4.get("poll"), Some(&serde_json::json!(4)));
    assert_eq!(p4.get("requested_since_seq"), Some(&serde_json::json!(5)));
    assert_eq!(p4.get("cursor_seq"), Some(&serde_json::json!(80)));
    assert_eq!(
        p4.get("cursor_gap_detected"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(extract_new_seqs(p4), (17..=80_u64).collect::<Vec<_>>());

    // Poll 6: clean incremental delivery after resync -> seq 81 with cursor_gap_detected: false.
    let p6 = emitted.get(3).ok_or("missing poll 6 line")?;
    assert_eq!(p6.get("poll"), Some(&serde_json::json!(6)));
    assert_eq!(p6.get("requested_since_seq"), Some(&serde_json::json!(80)));
    assert_eq!(p6.get("cursor_seq"), Some(&serde_json::json!(81)));
    assert_eq!(
        p6.get("cursor_gap_detected"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(extract_new_seqs(p6), vec![81]);

    // Stderr contains exactly ONE gap warning (not repeated on poll 5 or poll 6).
    let stderr_str = String::from_utf8(stderr)?;
    let stderr_lines: Vec<&str> = stderr_str.lines().collect();
    assert_eq!(
        stderr_lines.len(),
        1,
        "expected exactly one cursor gap warning on stderr: {stderr_lines:?}"
    );
    let warning = stderr_lines.first().copied().unwrap_or("");
    assert!(warning.contains("warning: rollout transition cursor gap detected"));
    assert!(warning.contains("requested since_seq=5"));
    assert!(warning.contains("earliest retained seq=17"));
    assert!(warning.contains("resynced cursor_seq=80"));

    // End-to-end CLI dispatch `kiln-fleet rollout-status --follow --interval-ms 50 --max-polls 4`.
    assert_eq!(
        super::super::main_with(&super::args(&[
            "rollout-status",
            "--follow",
            "--interval-ms",
            "50",
            "--max-polls",
            "4",
            "--server",
            &fleet.url,
        ])),
        super::super::EXIT_OK
    );

    // Unreachable server fails closed immediately with EXIT_REFUSED.
    assert_eq!(
        super::super::main_with(&super::args(&[
            "rollout-status",
            "--follow",
            "--interval-ms",
            "50",
            "--max-polls",
            "2",
            "--server",
            "http://127.0.0.1:9",
        ])),
        super::super::EXIT_REFUSED
    );
    Ok(())
}

#[test]
fn rollout_status_follow_host_and_until_settled_flag_validation() {
    use super::super::decode::rollout_plan::{RolloutStatusCommand, parse_rollout_status_command};
    use super::super::live::rollout_follow::{
        MAX_FOLLOW_HOST_BYTES, MAX_FOLLOW_HOSTS, RolloutFollowConfig,
    };

    let max_host = "a".repeat(MAX_FOLLOW_HOST_BYTES);
    let oversized_host = "a".repeat(MAX_FOLLOW_HOST_BYTES + 1);

    // Valid --host and --until-settled combinations (including repeatable multi-host,
    // declared order preservation, arbitrary flag ordering, max host length, and max count).
    assert_eq!(
        parse_rollout_status_command(&super::args(&["--follow", "--host", "aspen2"])),
        Ok(RolloutStatusCommand::Follow(RolloutFollowConfig {
            server: None,
            initial_since_seq: None,
            interval_ms: 1_000,
            max_polls: None,
            hosts: vec!["aspen2".to_owned()],
            until_settled: false,
        }))
    );
    assert_eq!(
        parse_rollout_status_command(&super::args(&[
            "--follow",
            "--host",
            "aspen2",
            "--until-settled",
        ])),
        Ok(RolloutStatusCommand::Follow(RolloutFollowConfig {
            server: None,
            initial_since_seq: None,
            interval_ms: 1_000,
            max_polls: None,
            hosts: vec!["aspen2".to_owned()],
            until_settled: true,
        }))
    );
    assert_eq!(
        parse_rollout_status_command(&super::args(&[
            "--follow",
            "--host",
            "aspen2",
            "--host",
            "aspen1",
            "--host",
            "britton-mac-pro",
            "--until-settled",
        ])),
        Ok(RolloutStatusCommand::Follow(RolloutFollowConfig {
            server: None,
            initial_since_seq: None,
            interval_ms: 1_000,
            max_polls: None,
            hosts: vec![
                "aspen2".to_owned(),
                "aspen1".to_owned(),
                "britton-mac-pro".to_owned(),
            ],
            until_settled: true,
        }))
    );
    assert_eq!(
        parse_rollout_status_command(&super::args(&[
            "--until-settled",
            "--host",
            "britton-mac-pro.local",
            "--interval-ms",
            "50",
            "--max-polls",
            "8",
            "--since-seq",
            "12",
            "--server",
            "http://127.0.0.1:8095",
            "--follow",
        ])),
        Ok(RolloutStatusCommand::Follow(RolloutFollowConfig {
            server: Some("http://127.0.0.1:8095".to_owned()),
            initial_since_seq: Some(12),
            interval_ms: 50,
            max_polls: Some(8),
            hosts: vec!["britton-mac-pro.local".to_owned()],
            until_settled: true,
        }))
    );
    assert_eq!(
        parse_rollout_status_command(&super::args(&["--follow", "--host", &max_host])),
        Ok(RolloutStatusCommand::Follow(RolloutFollowConfig {
            server: None,
            initial_since_seq: None,
            interval_ms: 1_000,
            max_polls: None,
            hosts: vec![max_host],
            until_settled: false,
        }))
    );

    // Exact MAX_FOLLOW_HOSTS distinct hosts accepted in declared order; MAX_FOLLOW_HOSTS + 1 rejected.
    let mut max_hosts_args = vec!["--follow".to_owned()];
    let mut expected_max_hosts = Vec::with_capacity(MAX_FOLLOW_HOSTS);
    for idx in 0..MAX_FOLLOW_HOSTS {
        let h = format!("host-{idx:02}");
        max_hosts_args.push("--host".to_owned());
        max_hosts_args.push(h.clone());
        expected_max_hosts.push(h);
    }
    assert_eq!(
        parse_rollout_status_command(&max_hosts_args),
        Ok(RolloutStatusCommand::Follow(RolloutFollowConfig {
            server: None,
            initial_since_seq: None,
            interval_ms: 1_000,
            max_polls: None,
            hosts: expected_max_hosts,
            until_settled: false,
        }))
    );
    let mut too_many_hosts_args = max_hosts_args;
    too_many_hosts_args.push("--host".to_owned());
    too_many_hosts_args.push("host-overflow".to_owned());
    assert!(
        parse_rollout_status_command(&too_many_hosts_args).is_err(),
        "expected > MAX_FOLLOW_HOSTS hosts to be rejected"
    );

    // Fail-closed rejections for --host and --until-settled misuse, duplicates, or invalid hostnames.
    for bad in [
        vec!["--host".to_owned(), "aspen2".to_owned()],
        vec!["--until-settled".to_owned()],
        vec![
            "--host".to_owned(),
            "aspen2".to_owned(),
            "--until-settled".to_owned(),
        ],
        vec![
            "--since-seq".to_owned(),
            "5".to_owned(),
            "--host".to_owned(),
            "aspen2".to_owned(),
        ],
        vec!["--follow".to_owned(), "--until-settled".to_owned()],
        vec!["--follow".to_owned(), "--host".to_owned()],
        vec!["--follow".to_owned(), "--host".to_owned(), String::new()],
        vec![
            "--follow".to_owned(),
            "--host".to_owned(),
            "aspen 2".to_owned(),
        ],
        vec![
            "--follow".to_owned(),
            "--host".to_owned(),
            "aspen\t2".to_owned(),
        ],
        vec![
            "--follow".to_owned(),
            "--host".to_owned(),
            "aspen\n2".to_owned(),
        ],
        vec![
            "--follow".to_owned(),
            "--host".to_owned(),
            "aspen\x002".to_owned(),
        ],
        vec![
            "--follow".to_owned(),
            "--host".to_owned(),
            "aspen/2".to_owned(),
        ],
        vec![
            "--follow".to_owned(),
            "--host".to_owned(),
            "-aspen2".to_owned(),
        ],
        vec![
            "--follow".to_owned(),
            "--host".to_owned(),
            "--until-settled".to_owned(),
        ],
        vec!["--follow".to_owned(), "--host".to_owned(), oversized_host],
        vec![
            "--follow".to_owned(),
            "--host".to_owned(),
            "aspen2".to_owned(),
            "--host".to_owned(),
            "aspen2".to_owned(),
        ],
        vec![
            "--follow".to_owned(),
            "--host".to_owned(),
            "aspen2".to_owned(),
            "--host".to_owned(),
            "aspen1".to_owned(),
            "--host".to_owned(),
            "aspen2".to_owned(),
        ],
        vec![
            "--follow".to_owned(),
            "--host".to_owned(),
            "aspen2".to_owned(),
            "--host".to_owned(),
            "aspen/1".to_owned(),
        ],
        vec![
            "--follow".to_owned(),
            "--host".to_owned(),
            "aspen2".to_owned(),
            "--until-settled".to_owned(),
            "--until-settled".to_owned(),
        ],
    ] {
        assert!(
            parse_rollout_status_command(&bad).is_err(),
            "expected usage error for {bad:?}"
        );
    }

    for cli_bad in [
        &["rollout-status", "--host", "aspen2"][..],
        &["rollout-status", "--until-settled"][..],
        &["rollout-status", "--follow", "--until-settled"][..],
        &["rollout-status", "--follow", "--host", ""][..],
        &["rollout-status", "--follow", "--host", "aspen/2"][..],
        &["rollout-status", "--follow", "--host", "aspen 2"][..],
        &[
            "rollout-status",
            "--follow",
            "--host",
            "aspen2",
            "--host",
            "aspen2",
        ][..],
    ] {
        assert_eq!(
            super::super::main_with(&super::args(cli_bad)),
            super::super::EXIT_USAGE,
            "expected EXIT_USAGE for {cli_bad:?}"
        );
    }
    let mut cli_too_many = vec!["rollout-status".to_owned()];
    cli_too_many.extend(too_many_hosts_args);
    assert_eq!(
        super::super::main_with(&cli_too_many),
        super::super::EXIT_USAGE,
        "expected EXIT_USAGE for > MAX_FOLLOW_HOSTS"
    );
}

#[test]
fn rollout_status_follow_host_filtering_and_settlement_unit_logic()
-> Result<(), Box<dyn std::error::Error>> {
    use super::super::live::rollout_follow::{
        HostSettlementState, ROLLOUT_STATUS_STREAM_SCHEMA, RolloutFollowConfig,
        evaluate_host_settlement, run_follow_loop,
    };

    let probe_entry = |host: &str,
                       outcome: &str,
                       action: serde_json::Value,
                       summary: &str|
     -> serde_json::Value {
        serde_json::json!({
            "probe": { "host": host },
            "ingested_at_ms": 1_000,
            "evaluation": {
                "host": host,
                "outcome": outcome,
                "action": action,
                "summary": summary,
            }
        })
    };

    let make_snap = |total: u64,
                     since_seq: Option<u64>,
                     transitions: Vec<serde_json::Value>,
                     probes: Vec<serde_json::Value>|
     -> serde_json::Value {
        let mut loop_state = serde_json::json!({
            "transitions_total": total,
            "transition_ring_capacity": 64,
            "recent_transitions": transitions,
        });
        if let (Some(obj), Some(cursor)) = (loop_state.as_object_mut(), since_seq) {
            obj.insert("filtered_since_seq".to_owned(), serde_json::json!(cursor));
            obj.insert("cursor_gap_detected".to_owned(), serde_json::json!(false));
        }
        serde_json::json!({
            "schema": "kiln.fleet-rollout-status.v1",
            "loop_state": loop_state,
            "watchdog_inbox": {
                "count": probes.len(),
                "max_hosts": 64,
                "probes": probes,
            }
        })
    };

    // 1. Pure evaluate_host_settlement matrix.
    let empty = make_snap(0, None, vec![], vec![]);
    assert_eq!(
        evaluate_host_settlement("aspen2", &[], &empty),
        HostSettlementState::Pending
    );

    // Other-host probe must not settle aspen2.
    let other_host_healthy = make_snap(
        0,
        None,
        vec![],
        vec![probe_entry(
            "aspen1",
            "healthy",
            serde_json::json!("advance_next_wave"),
            "aspen1 healthy",
        )],
    );
    assert_eq!(
        evaluate_host_settlement("aspen2", &[], &other_host_healthy),
        HostSettlementState::Pending
    );

    // Healthy probe with advance_next_wave -> SettledHealthy.
    let aspen2_healthy = make_snap(
        0,
        None,
        vec![],
        vec![probe_entry(
            "aspen2",
            "healthy",
            serde_json::json!("advance_next_wave"),
            "onix-watchdog health gate passed for `aspen2`",
        )],
    );
    assert_eq!(
        evaluate_host_settlement("aspen2", &[], &aspen2_healthy),
        HostSettlementState::SettledHealthy
    );

    // Degraded probe with hold_and_retry -> stays Pending.
    let aspen2_degraded = make_snap(
        0,
        None,
        vec![],
        vec![probe_entry(
            "aspen2",
            "degraded",
            serde_json::json!({ "hold_and_retry": { "next_attempt": 1, "remaining_retries": 1 } }),
            "onix-watchdog gate degraded",
        )],
    );
    assert_eq!(
        evaluate_host_settlement("aspen2", &[], &aspen2_degraded),
        HostSettlementState::Pending
    );

    // Production failed + auto_rollback -> SettledFailed("auto_rollback").
    let aspen2_auto_rollback = make_snap(
        0,
        None,
        vec![],
        vec![probe_entry(
            "aspen2",
            "failed",
            serde_json::json!("auto_rollback"),
            "onix-watchdog gate failed on `aspen2`: aspen-vault sealed",
        )],
    );
    assert_eq!(
        evaluate_host_settlement("aspen2", &[], &aspen2_auto_rollback),
        HostSettlementState::SettledFailed("auto_rollback".to_owned())
    );

    // Defensive rollback_required / unhealthy / stale verdicts fail closed.
    let aspen2_rollback_req = make_snap(
        0,
        None,
        vec![],
        vec![probe_entry(
            "aspen2",
            "unhealthy",
            serde_json::json!("rollback_required"),
            "rollback required",
        )],
    );
    assert_eq!(
        evaluate_host_settlement("aspen2", &[], &aspen2_rollback_req),
        HostSettlementState::SettledFailed("rollback_required".to_owned())
    );
    let aspen2_stale = make_snap(
        0,
        None,
        vec![],
        vec![probe_entry(
            "aspen2",
            "stale",
            serde_json::json!("hold"),
            "probe stale",
        )],
    );
    assert_eq!(
        evaluate_host_settlement("aspen2", &[], &aspen2_stale),
        HostSettlementState::SettledFailed("stale".to_owned())
    );

    // Transition-only settlement without probe, and conflict precedence.
    let adv_tx = vec![serde_json::json!({
        "seq": 5,
        "kind": "watchdog_canary_advanced",
        "host": "aspen2",
        "detail": "advanced"
    })];
    let rb_tx = vec![serde_json::json!({
        "seq": 6,
        "kind": "watchdog_canary_rolled_back",
        "host": "aspen2",
        "detail": "rolled back"
    })];
    let non_terminal_tx = vec![serde_json::json!({
        "seq": 3,
        "kind": "speculative_work_admitted",
        "host": "aspen2",
        "detail": "admitted"
    })];
    assert_eq!(
        evaluate_host_settlement("aspen2", &non_terminal_tx, &empty),
        HostSettlementState::Pending
    );
    assert_eq!(
        evaluate_host_settlement("aspen2", &adv_tx, &empty),
        HostSettlementState::SettledHealthy
    );
    assert_eq!(
        evaluate_host_settlement("aspen2", &rb_tx, &empty),
        HostSettlementState::SettledFailed("watchdog_canary_rolled_back".to_owned())
    );
    // Conflicting failed probe overrides an advance transition fail-closed.
    assert_eq!(
        evaluate_host_settlement("aspen2", &adv_tx, &aspen2_auto_rollback),
        HostSettlementState::SettledFailed("auto_rollback".to_owned())
    );
    // Current degraded probe overrides an older advance transition (stays Pending).
    assert_eq!(
        evaluate_host_settlement("aspen2", &adv_tx, &aspen2_degraded),
        HostSettlementState::Pending
    );

    // 2. Host filtering with monotonic unfiltered cursor advancement (--host without --until-settled).
    let mut filter_responses = std::collections::VecDeque::from(vec![
        Ok((
            200,
            make_snap(
                2,
                None,
                vec![
                    serde_json::json!({"seq": 1, "kind": "watchdog_canary_advanced", "host": "aspen1", "detail": "a1"}),
                    serde_json::json!({"seq": 2, "kind": "speculative_work_admitted", "host": "aspen2", "detail": "a2"}),
                ],
                vec![],
            ),
        )),
        // Poll 2: noisy aspen1-only events -> MUST advance cursor to 4 while suppressing stdout line.
        Ok((
            200,
            make_snap(
                4,
                Some(2),
                vec![
                    serde_json::json!({"seq": 3, "kind": "watchdog_canary_advanced", "host": "aspen1", "detail": "a1-2"}),
                    serde_json::json!({"seq": 4, "kind": "watchdog_canary_advanced", "host": "aspen1", "detail": "a1-3"}),
                ],
                vec![],
            ),
        )),
        // Poll 3: aspen2 event arrives -> cursor must have requested Some(4).
        Ok((
            200,
            make_snap(
                5,
                Some(4),
                vec![
                    serde_json::json!({"seq": 5, "kind": "watchdog_canary_advanced", "host": "aspen2", "detail": "a2-2"}),
                ],
                vec![],
            ),
        )),
    ]);
    let mut filter_cursors = Vec::new();
    let mut filter_stdout = Vec::new();
    let mut filter_stderr = Vec::new();
    let filter_cfg = RolloutFollowConfig {
        server: None,
        initial_since_seq: None,
        interval_ms: 50,
        max_polls: Some(3),
        hosts: vec!["aspen2".to_owned()],
        until_settled: false,
    };
    let filter_exit = run_follow_loop(
        &filter_cfg,
        |since_seq| {
            filter_cursors.push(since_seq);
            filter_responses
                .pop_front()
                .unwrap_or_else(|| Err("unexpected extra poll".to_owned()))
        },
        |_| {},
        &mut filter_stdout,
        &mut filter_stderr,
    );
    assert_eq!(filter_exit, super::super::EXIT_OK);
    assert_eq!(filter_cursors, vec![None, Some(2), Some(4)]);
    assert!(filter_stderr.is_empty());
    let filter_lines: Vec<serde_json::Value> = String::from_utf8(filter_stdout)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(filter_lines.len(), 2, "poll 2 should be suppressed");
    let fl0 = filter_lines.first().ok_or("missing line 0")?;
    assert_eq!(
        fl0.get("schema"),
        Some(&serde_json::json!(ROLLOUT_STATUS_STREAM_SCHEMA))
    );
    assert_eq!(fl0.get("host"), Some(&serde_json::json!("aspen2")));
    assert!(fl0.get("hosts").is_none());
    assert!(fl0.get("host_states").is_none());
    assert!(fl0.get("settled").is_none());
    assert_eq!(fl0.get("cursor_seq"), Some(&serde_json::json!(2)));
    assert_eq!(
        fl0.get("new_transitions_count"),
        Some(&serde_json::json!(1))
    );
    let fl1 = filter_lines.get(1).ok_or("missing line 1")?;
    assert_eq!(fl1.get("poll"), Some(&serde_json::json!(3)));
    assert_eq!(fl1.get("requested_since_seq"), Some(&serde_json::json!(4)));
    assert_eq!(fl1.get("cursor_seq"), Some(&serde_json::json!(5)));
    assert_eq!(
        fl1.get("new_transitions_count"),
        Some(&serde_json::json!(1))
    );

    // 3. Healthy settlement exits 0 early before max_polls.
    let mut healthy_responses = std::collections::VecDeque::from(vec![
        Ok((200, make_snap(1, None, vec![], vec![]))),
        Ok((
            200,
            make_snap(
                2,
                Some(1),
                vec![
                    serde_json::json!({"seq": 2, "kind": "watchdog_canary_advanced", "host": "aspen1", "detail": "noise"}),
                ],
                vec![probe_entry(
                    "aspen1",
                    "healthy",
                    serde_json::json!("advance_next_wave"),
                    "aspen1 ok",
                )],
            ),
        )),
        Ok((200, aspen2_healthy)),
    ]);
    let mut healthy_sleeps = 0_u64;
    let mut healthy_stdout = Vec::new();
    let mut healthy_stderr = Vec::new();
    let settled_cfg = RolloutFollowConfig {
        server: None,
        initial_since_seq: None,
        interval_ms: 50,
        max_polls: Some(6),
        hosts: vec!["aspen2".to_owned()],
        until_settled: true,
    };
    let healthy_exit = run_follow_loop(
        &settled_cfg,
        |_| {
            healthy_responses
                .pop_front()
                .unwrap_or_else(|| Err("unexpected extra poll".to_owned()))
        },
        |_| healthy_sleeps += 1,
        &mut healthy_stdout,
        &mut healthy_stderr,
    );
    assert_eq!(healthy_exit, super::super::EXIT_OK);
    assert_eq!(healthy_sleeps, 2);
    assert!(healthy_stderr.is_empty());
    let healthy_lines: Vec<serde_json::Value> = String::from_utf8(healthy_stdout)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(healthy_lines.len(), 2);
    let final_healthy = healthy_lines.last().ok_or("missing final healthy line")?;
    assert_eq!(final_healthy.get("poll"), Some(&serde_json::json!(3)));
    assert_eq!(
        final_healthy.get("host"),
        Some(&serde_json::json!("aspen2"))
    );
    assert_eq!(
        final_healthy.get("settled"),
        Some(&serde_json::json!("healthy"))
    );

    // 4. Rollback/unhealthy settlement exits EXIT_REFUSED immediately with 1-line stderr summary.
    let mut failed_responses = std::collections::VecDeque::from(vec![
        Ok((200, empty.clone())),
        Ok((200, aspen2_auto_rollback)),
    ]);
    let mut failed_sleeps = 0_u64;
    let mut failed_stdout = Vec::new();
    let mut failed_stderr = Vec::new();
    let failed_exit = run_follow_loop(
        &settled_cfg,
        |_| {
            failed_responses
                .pop_front()
                .unwrap_or_else(|| Err("unexpected extra poll".to_owned()))
        },
        |_| failed_sleeps += 1,
        &mut failed_stdout,
        &mut failed_stderr,
    );
    assert_eq!(failed_exit, super::super::EXIT_REFUSED);
    assert_eq!(failed_sleeps, 1);
    let failed_lines: Vec<serde_json::Value> = String::from_utf8(failed_stdout)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(failed_lines.len(), 2);
    let final_failed = failed_lines.last().ok_or("missing final failed line")?;
    assert_eq!(final_failed.get("poll"), Some(&serde_json::json!(2)));
    assert_eq!(
        final_failed.get("settled"),
        Some(&serde_json::json!("auto_rollback"))
    );
    let failed_stderr_str = String::from_utf8(failed_stderr)?;
    let failed_stderr_lines: Vec<&str> = failed_stderr_str.lines().collect();
    assert_eq!(failed_stderr_lines.len(), 1);
    let summary_line = failed_stderr_lines.first().copied().unwrap_or("");
    assert!(summary_line.contains("aspen2"));
    assert!(summary_line.contains("auto_rollback"));
    assert!(summary_line.contains("aspen-vault sealed"));

    // 5. Fail-closed timeout when --max-polls is exhausted while still Pending.
    let mut timeout_stdout = Vec::new();
    let mut timeout_stderr = Vec::new();
    let mut timeout_polls = 0_u64;
    let timeout_cfg = RolloutFollowConfig {
        server: None,
        initial_since_seq: None,
        interval_ms: 50,
        max_polls: Some(2),
        hosts: vec!["aspen2".to_owned()],
        until_settled: true,
    };
    let timeout_exit = run_follow_loop(
        &timeout_cfg,
        |_| {
            timeout_polls += 1;
            Ok((200, empty.clone()))
        },
        |_| {},
        &mut timeout_stdout,
        &mut timeout_stderr,
    );
    assert_eq!(timeout_exit, super::super::EXIT_REFUSED);
    assert_eq!(timeout_polls, 2);
    let timeout_err: serde_json::Value = serde_json::from_slice(&timeout_stderr)?;
    let timeout_msg = timeout_err
        .get("error")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    assert!(
        timeout_msg.contains("aspen2") && timeout_msg.contains("2 polls"),
        "unexpected timeout error: {timeout_err}"
    );
    assert_eq!(timeout_err.get("host"), Some(&serde_json::json!("aspen2")));
    assert_eq!(timeout_err.get("max_polls"), Some(&serde_json::json!(2)));

    // 6. Programmatic guard: until_settled without host fails closed immediately without polling.
    let mut bad_stdout = Vec::new();
    let mut bad_stderr = Vec::new();
    let mut bad_polls = 0_u64;
    let bad_cfg = RolloutFollowConfig {
        server: None,
        initial_since_seq: None,
        interval_ms: 50,
        max_polls: Some(2),
        hosts: Vec::new(),
        until_settled: true,
    };
    let bad_exit = run_follow_loop(
        &bad_cfg,
        |_| {
            bad_polls += 1;
            Ok((200, empty.clone()))
        },
        |_| {},
        &mut bad_stdout,
        &mut bad_stderr,
    );
    assert_eq!(bad_exit, super::super::EXIT_REFUSED);
    assert_eq!(bad_polls, 0);
    assert!(bad_stdout.is_empty());
    let bad_err: serde_json::Value = serde_json::from_slice(&bad_stderr)?;
    assert!(
        bad_err
            .get("error")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|msg| msg.contains("--host"))
    );
    Ok(())
}

#[test]
fn cli_rollout_status_follow_host_until_settled_loopback_e2e()
-> Result<(), Box<dyn std::error::Error>> {
    use super::super::live::rollout_follow::{
        ROLLOUT_STATUS_STREAM_SCHEMA, RolloutFollowConfig, run_follow_loop,
    };

    let make_probe = |host: &str, healthy: bool, vault_unsealed: bool| -> serde_json::Value {
        serde_json::json!({
            "host": host,
            "systemd_units_active": healthy,
            "failed_units": if healthy { serde_json::json!([]) } else { serde_json::json!(["onix-creds-agent.service"]) },
            "creds_agent_healthy": healthy,
            "vault_unsealed": vault_unsealed,
            "tailscale_reachable": true,
            "generation_digest": "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system",
            "probe_age_secs": 0,
            "max_probe_age_secs": 60
        })
    };

    struct LiveRolloutFixture {
        fleet: LoopbackLiveFleet,
        client: crate::client::ApiClient,
        dispatcher: crate::dispatch::Dispatcher,
        _checkout: tempfile::TempDir,
        base_ms: u64,
    }

    let setup_live_fleet =
        |commit: &str| -> Result<LiveRolloutFixture, Box<dyn std::error::Error>> {
            let base_ms = crate::log::now_ms();
            let fleet = spawn_live_rollout_loopback_fleet()?;
            let client = crate::client::ApiClient::new(&fleet.url)?;
            let mut dispatcher =
                crate::dispatch::Dispatcher::new(std::sync::Arc::clone(&fleet.service))?;
            dispatcher.set_pressure_sampling_enabled(false);

            report_live_host_status(&client, "aspen1", commit, 1)?;
            report_live_host_status(&client, "aspen2", commit, 1)?;
            report_live_host_status(&client, "britton-mac-pro", commit, 1)?;

            let checkout_dir = tempfile::tempdir()?;
            let git_dir = checkout_dir.path().join(".git");
            std::fs::create_dir_all(git_dir.join("refs/heads"))?;
            std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
            std::fs::write(git_dir.join("refs/heads/main"), format!("{commit}\n"))?;
            let checkout_str = checkout_dir.path().display().to_string();

            let (reload_status, reload_body) = client.request(
                "POST",
                "/v1/config/reload",
                Some(&serde_json::json!({
                    "autonomous_rollout_enabled": true,
                    "autonomous_rollout_checkout": checkout_str,
                    "speculative_admission_mode": "admit_to_fleet_work"
                })),
            )?;
            assert_eq!(reload_status, 200, "config reload failed: {reload_body}");
            let _ = dispatcher.tick(base_ms + 1_000)?;
            Ok(LiveRolloutFixture {
                fleet,
                client,
                dispatcher,
                _checkout: checkout_dir,
                base_ms,
            })
        };

    // 1. Healthy canary path: pending poll 1, noisy aspen1 filtered out on poll 2,
    //    degraded hold_and_retry stays pending on poll 3, healthy aspen2 probe on poll 4 -> EXIT_OK.
    {
        let LiveRolloutFixture {
            fleet,
            client,
            mut dispatcher,
            _checkout,
            base_ms,
        } = setup_live_fleet("eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee")?;
        let aspen1_healthy = make_probe("aspen1", true, true);
        let aspen2_degraded_envelope = serde_json::json!({
            "probe": {
                "host": "aspen2",
                "systemd_units_active": false,
                "failed_units": ["onix-creds-agent.service"],
                "creds_agent_healthy": false,
                "vault_unsealed": true,
                "tailscale_reachable": true,
                "generation_digest": "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system",
                "probe_age_secs": 0,
                "max_probe_age_secs": 60,
                "retry_attempt": 0
            },
            "policy": {
                "max_probe_age_secs": 60,
                "max_degraded_retries": 2
            }
        });
        let aspen2_healthy = make_probe("aspen2", true, true);

        let cfg = RolloutFollowConfig {
            server: Some(fleet.url.clone()),
            initial_since_seq: None,
            interval_ms: 50,
            max_polls: Some(8),
            hosts: vec!["aspen2".to_owned()],
            until_settled: true,
        };
        let mut requested_cursors = Vec::new();
        let mut sleep_step = 0_u64;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut driver_error: Option<String> = None;

        let exit_code = run_follow_loop(
            &cfg,
            |since_seq| {
                requested_cursors.push(since_seq);
                client.rollout_status_since(since_seq)
            },
            |_| {
                sleep_step += 1;
                let res: Result<(), String> = match sleep_step {
                    // Between poll 1 & poll 2: noisy aspen1 transition (seq 4) must be filtered out.
                    1 => (|| {
                        let (st, _) = client.request(
                            "POST",
                            "/v1/fleet/watchdog-probe",
                            Some(&aspen1_healthy),
                        )?;
                        if st != 200 {
                            return Err(format!("aspen1 probe failed with HTTP {st}"));
                        }
                        dispatcher
                            .tick(base_ms + 2_000)
                            .map_err(|e| e.to_string())?;
                        Ok(())
                    })(),
                    // Between poll 2 & poll 3: degraded aspen2 within retry budget stays Pending.
                    2 => (|| {
                        let (st, _) = client.request(
                            "POST",
                            "/v1/fleet/watchdog-probe",
                            Some(&aspen2_degraded_envelope),
                        )?;
                        if st != 200 {
                            return Err(format!("aspen2 degraded probe failed with HTTP {st}"));
                        }
                        dispatcher
                            .tick(base_ms + 3_000)
                            .map_err(|e| e.to_string())?;
                        Ok(())
                    })(),
                    // Between poll 3 & poll 4: healthy aspen2 probe arrives -> settles healthy!
                    3 => (|| {
                        let (st, _) = client.request(
                            "POST",
                            "/v1/fleet/watchdog-probe",
                            Some(&aspen2_healthy),
                        )?;
                        if st != 200 {
                            return Err(format!("aspen2 healthy probe failed with HTTP {st}"));
                        }
                        dispatcher
                            .tick(base_ms + 4_000)
                            .map_err(|e| e.to_string())?;
                        Ok(())
                    })(),
                    _ => Ok(()),
                };
                if let Err(err) = res {
                    driver_error = Some(err);
                }
            },
            &mut stdout,
            &mut stderr,
        );
        assert!(driver_error.is_none(), "driver error: {driver_error:?}");
        assert_eq!(exit_code, super::super::EXIT_OK);
        assert_eq!(sleep_step, 3, "should settle on poll 4 before max_polls=8");
        assert_eq!(
            requested_cursors,
            vec![None, Some(3), Some(4), Some(4)],
            "cursor must advance past filtered aspen1 seq 4"
        );
        assert!(stderr.is_empty());

        let emitted: Vec<serde_json::Value> = String::from_utf8(stdout)?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<Vec<_>, _>>()?;
        // Poll 1 emits initial state; polls 2 & 3 have no aspen2 transitions and are Pending -> suppressed; poll 4 settles healthy.
        assert_eq!(emitted.len(), 2, "expected polls 1 and 4: {emitted:?}");
        let p1 = emitted.first().ok_or("missing poll 1")?;
        assert_eq!(
            p1.get("schema"),
            Some(&serde_json::json!(ROLLOUT_STATUS_STREAM_SCHEMA))
        );
        assert_eq!(p1.get("poll"), Some(&serde_json::json!(1)));
        assert_eq!(p1.get("host"), Some(&serde_json::json!("aspen2")));
        assert!(p1.get("settled").is_none());
        assert_eq!(p1.get("new_transitions_count"), Some(&serde_json::json!(0)));
        let p4 = emitted.get(1).ok_or("missing poll 4")?;
        assert_eq!(p4.get("poll"), Some(&serde_json::json!(4)));
        assert_eq!(p4.get("host"), Some(&serde_json::json!("aspen2")));
        assert_eq!(p4.get("settled"), Some(&serde_json::json!("healthy")));
        assert_eq!(p4.get("cursor_seq"), Some(&serde_json::json!(5)));
        assert_eq!(p4.get("new_transitions_count"), Some(&serde_json::json!(1)));

        // Top-level CLI dispatch settles healthy immediately with EXIT_OK.
        assert_eq!(
            super::super::main_with(&super::args(&[
                "rollout-status",
                "--follow",
                "--host",
                "aspen2",
                "--until-settled",
                "--interval-ms",
                "50",
                "--max-polls",
                "2",
                "--server",
                &fleet.url,
            ])),
            super::super::EXIT_OK
        );
    }

    // 2. Unhealthy/rollback canary path: unhealthy probe on aspen2 -> auto_rollback + EXIT_REFUSED.
    {
        let LiveRolloutFixture {
            fleet,
            client,
            mut dispatcher,
            _checkout,
            base_ms,
        } = setup_live_fleet("ffffffffffffffffffffffffffffffffffffffff")?;
        let aspen2_unhealthy = make_probe("aspen2", false, false);

        let cfg = RolloutFollowConfig {
            server: Some(fleet.url.clone()),
            initial_since_seq: None,
            interval_ms: 50,
            max_polls: Some(8),
            hosts: vec!["aspen2".to_owned()],
            until_settled: true,
        };
        let mut sleep_step = 0_u64;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut driver_error: Option<String> = None;

        let exit_code = run_follow_loop(
            &cfg,
            |since_seq| client.rollout_status_since(since_seq),
            |_| {
                sleep_step += 1;
                if sleep_step == 1 {
                    let res: Result<(), String> = (|| {
                        let (st, _) = client.request(
                            "POST",
                            "/v1/fleet/watchdog-probe",
                            Some(&aspen2_unhealthy),
                        )?;
                        if st != 200 {
                            return Err(format!("aspen2 unhealthy probe failed with HTTP {st}"));
                        }
                        dispatcher
                            .tick(base_ms + 2_000)
                            .map_err(|e| e.to_string())?;
                        Ok(())
                    })();
                    if let Err(err) = res {
                        driver_error = Some(err);
                    }
                }
            },
            &mut stdout,
            &mut stderr,
        );
        assert!(driver_error.is_none(), "driver error: {driver_error:?}");
        assert_eq!(exit_code, super::super::EXIT_REFUSED);
        assert_eq!(sleep_step, 1, "should abort immediately on poll 2");

        let emitted: Vec<serde_json::Value> = String::from_utf8(stdout)?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(emitted.len(), 2);
        let p2 = emitted.get(1).ok_or("missing poll 2")?;
        assert_eq!(p2.get("poll"), Some(&serde_json::json!(2)));
        assert_eq!(p2.get("host"), Some(&serde_json::json!("aspen2")));
        assert_eq!(p2.get("settled"), Some(&serde_json::json!("auto_rollback")));

        let stderr_str = String::from_utf8(stderr)?;
        let stderr_lines: Vec<&str> = stderr_str.lines().collect();
        assert_eq!(stderr_lines.len(), 1);
        let summary = stderr_lines.first().copied().unwrap_or("");
        assert!(summary.contains("aspen2"));
        assert!(summary.contains("auto_rollback"));
        assert!(summary.contains("aspen-vault sealed"));

        // Top-level CLI dispatch fails closed immediately with EXIT_REFUSED.
        assert_eq!(
            super::super::main_with(&super::args(&[
                "rollout-status",
                "--follow",
                "--host",
                "aspen2",
                "--until-settled",
                "--interval-ms",
                "50",
                "--max-polls",
                "2",
                "--server",
                &fleet.url,
            ])),
            super::super::EXIT_REFUSED
        );
    }

    // 3. Timeout path: no probe arrives within --max-polls 2 -> EXIT_REFUSED with JSON timeout error.
    {
        let LiveRolloutFixture {
            fleet,
            client,
            dispatcher: _dispatcher,
            _checkout,
            base_ms: _base_ms,
        } = setup_live_fleet("1111111111111111111111111111111111111111")?;
        let cfg = RolloutFollowConfig {
            server: Some(fleet.url.clone()),
            initial_since_seq: None,
            interval_ms: 50,
            max_polls: Some(2),
            hosts: vec!["aspen2".to_owned()],
            until_settled: true,
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let exit_code = run_follow_loop(
            &cfg,
            |since_seq| client.rollout_status_since(since_seq),
            |_| {},
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(exit_code, super::super::EXIT_REFUSED);
        let err_json: serde_json::Value = serde_json::from_slice(&stderr)?;
        let msg = err_json
            .get("error")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        assert!(
            msg.contains("aspen2") && msg.contains("did not settle within 2 polls"),
            "unexpected timeout stderr JSON: {err_json}"
        );

        // Top-level CLI dispatch fails closed on timeout with EXIT_REFUSED.
        assert_eq!(
            super::super::main_with(&super::args(&[
                "rollout-status",
                "--follow",
                "--host",
                "aspen2",
                "--until-settled",
                "--interval-ms",
                "50",
                "--max-polls",
                "2",
                "--server",
                &fleet.url,
            ])),
            super::super::EXIT_REFUSED
        );
    }
    Ok(())
}

#[test]
fn rollout_status_follow_multi_host_wave_settlement_unit_logic()
-> Result<(), Box<dyn std::error::Error>> {
    use super::super::live::rollout_follow::{
        HostSettlementState, ROLLOUT_STATUS_STREAM_SCHEMA, RolloutFollowConfig,
        WaveSettlementState, evaluate_wave_settlement, run_follow_loop,
    };

    let probe_entry = |host: &str,
                       outcome: &str,
                       action: serde_json::Value,
                       summary: &str|
     -> serde_json::Value {
        serde_json::json!({
            "probe": { "host": host },
            "ingested_at_ms": 1_000,
            "evaluation": {
                "host": host,
                "outcome": outcome,
                "action": action,
                "summary": summary,
            }
        })
    };

    let make_snap = |total: u64,
                     since_seq: Option<u64>,
                     transitions: Vec<serde_json::Value>,
                     probes: Vec<serde_json::Value>|
     -> serde_json::Value {
        let mut loop_state = serde_json::json!({
            "transitions_total": total,
            "transition_ring_capacity": 64,
            "recent_transitions": transitions,
        });
        if let (Some(obj), Some(cursor)) = (loop_state.as_object_mut(), since_seq) {
            obj.insert("filtered_since_seq".to_owned(), serde_json::json!(cursor));
            obj.insert("cursor_gap_detected".to_owned(), serde_json::json!(false));
        }
        serde_json::json!({
            "schema": "kiln.fleet-rollout-status.v1",
            "loop_state": loop_state,
            "watchdog_inbox": {
                "count": probes.len(),
                "max_hosts": 64,
                "probes": probes,
            }
        })
    };

    let wave_hosts = vec!["aspen2".to_owned(), "aspen1".to_owned()];

    // 1. Empty wave fails closed to Pending (never vacuously SettledHealthy).
    let empty_snap = make_snap(0, None, vec![], vec![]);
    let empty_eval = evaluate_wave_settlement(&[], &[], &empty_snap);
    assert_eq!(empty_eval.state, WaveSettlementState::Pending);
    assert!(empty_eval.host_states.is_empty());

    // 2. All pending.
    let all_pending = evaluate_wave_settlement(&wave_hosts, &[], &empty_snap);
    assert_eq!(all_pending.state, WaveSettlementState::Pending);
    assert_eq!(
        all_pending.host_states_json(),
        serde_json::json!({ "aspen1": "pending", "aspen2": "pending" })
    );
    assert_eq!(
        all_pending.pending_hosts(&wave_hosts),
        vec!["aspen2".to_owned(), "aspen1".to_owned()]
    );

    // 3. Partial healthy (aspen2 healthy, aspen1 still pending) -> stays Pending.
    let aspen2_only_healthy = make_snap(
        1,
        None,
        vec![],
        vec![probe_entry(
            "aspen2",
            "healthy",
            serde_json::json!("advance_next_wave"),
            "aspen2 healthy",
        )],
    );
    let partial_eval = evaluate_wave_settlement(&wave_hosts, &[], &aspen2_only_healthy);
    assert_eq!(partial_eval.state, WaveSettlementState::Pending);
    assert_eq!(
        partial_eval.host_states.get("aspen2"),
        Some(&HostSettlementState::SettledHealthy)
    );
    assert_eq!(
        partial_eval.host_states.get("aspen1"),
        Some(&HostSettlementState::Pending)
    );
    assert_eq!(
        partial_eval.host_states_json(),
        serde_json::json!({ "aspen1": "pending", "aspen2": "healthy" })
    );
    assert_eq!(
        partial_eval.pending_hosts(&wave_hosts),
        vec!["aspen1".to_owned()]
    );

    // 4. All healthy -> SettledHealthy.
    let both_healthy = make_snap(
        2,
        Some(1),
        vec![],
        vec![
            probe_entry(
                "aspen2",
                "healthy",
                serde_json::json!("advance_next_wave"),
                "aspen2 healthy",
            ),
            probe_entry(
                "aspen1",
                "healthy",
                serde_json::json!("advance_next_wave"),
                "aspen1 healthy",
            ),
        ],
    );
    let all_healthy_eval = evaluate_wave_settlement(&wave_hosts, &[], &both_healthy);
    assert_eq!(all_healthy_eval.state, WaveSettlementState::SettledHealthy);
    assert_eq!(
        all_healthy_eval.host_states_json(),
        serde_json::json!({ "aspen1": "healthy", "aspen2": "healthy" })
    );
    assert!(all_healthy_eval.pending_hosts(&wave_hosts).is_empty());

    // 5. 1 healthy + 1 failed -> fail-fast SettledFailed naming failed host.
    let aspen1_failed = make_snap(
        3,
        Some(1),
        vec![],
        vec![
            probe_entry(
                "aspen2",
                "healthy",
                serde_json::json!("advance_next_wave"),
                "aspen2 healthy",
            ),
            probe_entry(
                "aspen1",
                "failed",
                serde_json::json!("auto_rollback"),
                "onix-watchdog gate failed on `aspen1`: aspen-vault sealed",
            ),
        ],
    );
    let fail_fast_eval = evaluate_wave_settlement(&wave_hosts, &[], &aspen1_failed);
    assert_eq!(
        fail_fast_eval.state,
        WaveSettlementState::SettledFailed {
            host: "aspen1".to_owned(),
            reason: "auto_rollback".to_owned(),
        }
    );
    assert_eq!(
        fail_fast_eval.host_states_json(),
        serde_json::json!({ "aspen1": "auto_rollback", "aspen2": "healthy" })
    );

    // 6. Both failed -> deterministically picks first failed host in declared order
    //    while recording every host's failure state in host_states.
    let both_failed = make_snap(
        4,
        Some(1),
        vec![],
        vec![
            probe_entry(
                "aspen2",
                "stale",
                serde_json::json!("hold"),
                "aspen2 probe stale",
            ),
            probe_entry(
                "aspen1",
                "failed",
                serde_json::json!("auto_rollback"),
                "aspen1 failed",
            ),
        ],
    );
    let both_failed_eval = evaluate_wave_settlement(&wave_hosts, &[], &both_failed);
    assert_eq!(
        both_failed_eval.state,
        WaveSettlementState::SettledFailed {
            host: "aspen2".to_owned(),
            reason: "stale".to_owned(),
        }
    );
    assert_eq!(
        both_failed_eval.host_states_json(),
        serde_json::json!({ "aspen1": "auto_rollback", "aspen2": "stale" })
    );

    // 7. Incremental progress emission in run_follow_loop (probe-only state transition with
    //    no new transitions still emits progress line; unchanged poll with unrelated host
    //    noise advances cursor while suppressing duplicate line; final healthy settles EXIT_OK).
    let mut progress_responses = std::collections::VecDeque::from(vec![
        // Poll 1: both pending -> emits initial line.
        Ok((200, make_snap(1, None, vec![], vec![]))),
        // Poll 2: probe-only aspen2 -> healthy (0 new transitions!) -> MUST emit progress line!
        Ok((
            200,
            make_snap(
                1,
                Some(1),
                vec![],
                vec![probe_entry(
                    "aspen2",
                    "healthy",
                    serde_json::json!("advance_next_wave"),
                    "aspen2 ok",
                )],
            ),
        )),
        // Poll 3: unchanged host_states + noisy britton-mac-pro transition -> MUST advance cursor to 3 & suppress stdout!
        Ok((
            200,
            make_snap(
                3,
                Some(1),
                vec![
                    serde_json::json!({"seq": 2, "kind": "watchdog_canary_advanced", "host": "britton-mac-pro", "detail": "noise"}),
                    serde_json::json!({"seq": 3, "kind": "speculative_work_admitted", "host": "britton-mac-pro", "detail": "noise2"}),
                ],
                vec![
                    probe_entry(
                        "aspen2",
                        "healthy",
                        serde_json::json!("advance_next_wave"),
                        "aspen2 ok",
                    ),
                    probe_entry(
                        "britton-mac-pro",
                        "healthy",
                        serde_json::json!("advance_next_wave"),
                        "mac ok",
                    ),
                ],
            ),
        )),
        // Poll 4: aspen1 settles healthy -> emits final settled line and exits EXIT_OK.
        Ok((
            200,
            make_snap(
                3,
                Some(3),
                vec![],
                vec![
                    probe_entry(
                        "aspen2",
                        "healthy",
                        serde_json::json!("advance_next_wave"),
                        "aspen2 ok",
                    ),
                    probe_entry(
                        "aspen1",
                        "healthy",
                        serde_json::json!("advance_next_wave"),
                        "aspen1 ok",
                    ),
                ],
            ),
        )),
    ]);

    let wave_cfg = RolloutFollowConfig {
        server: None,
        initial_since_seq: None,
        interval_ms: 50,
        max_polls: Some(8),
        hosts: wave_hosts,
        until_settled: true,
    };
    let mut requested_cursors = Vec::new();
    let mut sleeps = 0_u64;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let exit_code = run_follow_loop(
        &wave_cfg,
        |since_seq| {
            requested_cursors.push(since_seq);
            progress_responses
                .pop_front()
                .unwrap_or_else(|| Err("unexpected extra poll".to_owned()))
        },
        |_| sleeps += 1,
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(exit_code, super::super::EXIT_OK);
    assert_eq!(sleeps, 3);
    assert_eq!(requested_cursors, vec![None, Some(1), Some(1), Some(3)]);
    assert!(stderr.is_empty());

    let lines: Vec<serde_json::Value> = String::from_utf8(stdout)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<Vec<_>, _>>()?;
    // Poll 1 (initial), Poll 2 (aspen2 pending -> healthy progress), Poll 4 (all healthy settled). Poll 3 suppressed!
    assert_eq!(lines.len(), 3, "expected polls 1, 2, and 4: {lines:?}");

    let l0 = lines.first().ok_or("missing line 0")?;
    assert_eq!(
        l0.get("schema"),
        Some(&serde_json::json!(ROLLOUT_STATUS_STREAM_SCHEMA))
    );
    assert_eq!(l0.get("poll"), Some(&serde_json::json!(1)));
    assert!(l0.get("host").is_none());
    assert_eq!(
        l0.get("hosts"),
        Some(&serde_json::json!(["aspen2", "aspen1"]))
    );
    assert_eq!(
        l0.get("host_states"),
        Some(&serde_json::json!({"aspen1": "pending", "aspen2": "pending"}))
    );
    assert!(l0.get("settled").is_none());

    let l1 = lines.get(1).ok_or("missing line 1")?;
    assert_eq!(l1.get("poll"), Some(&serde_json::json!(2)));
    assert_eq!(
        l1.get("host_states"),
        Some(&serde_json::json!({"aspen1": "pending", "aspen2": "healthy"}))
    );
    assert!(l1.get("settled").is_none());

    let l2 = lines.get(2).ok_or("missing line 2")?;
    assert_eq!(l2.get("poll"), Some(&serde_json::json!(4)));
    assert_eq!(l2.get("requested_since_seq"), Some(&serde_json::json!(3)));
    assert_eq!(l2.get("settled"), Some(&serde_json::json!("healthy")));
    assert!(l2.get("failed_host").is_none());
    assert_eq!(
        l2.get("host_states"),
        Some(&serde_json::json!({"aspen1": "healthy", "aspen2": "healthy"}))
    );

    Ok(())
}

#[test]
fn cli_rollout_status_follow_multi_host_wave_loopback_e2e() -> Result<(), Box<dyn std::error::Error>>
{
    use super::super::live::rollout_follow::{
        ROLLOUT_STATUS_STREAM_SCHEMA, RolloutFollowConfig, run_follow_loop,
    };

    let make_probe = |host: &str, healthy: bool, vault_unsealed: bool| -> serde_json::Value {
        serde_json::json!({
            "host": host,
            "systemd_units_active": healthy,
            "failed_units": if healthy { serde_json::json!([]) } else { serde_json::json!(["onix-creds-agent.service"]) },
            "creds_agent_healthy": healthy,
            "vault_unsealed": vault_unsealed,
            "tailscale_reachable": true,
            "generation_digest": "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system",
            "probe_age_secs": 0,
            "max_probe_age_secs": 60
        })
    };

    struct LiveWaveFixture {
        fleet: LoopbackLiveFleet,
        client: crate::client::ApiClient,
        dispatcher: crate::dispatch::Dispatcher,
        _checkout: tempfile::TempDir,
        base_ms: u64,
    }

    let setup_live_fleet = |commit: &str| -> Result<LiveWaveFixture, Box<dyn std::error::Error>> {
        let base_ms = crate::log::now_ms();
        let fleet = spawn_live_rollout_loopback_fleet()?;
        let client = crate::client::ApiClient::new(&fleet.url)?;
        let mut dispatcher =
            crate::dispatch::Dispatcher::new(std::sync::Arc::clone(&fleet.service))?;
        dispatcher.set_pressure_sampling_enabled(false);

        report_live_host_status(&client, "aspen1", commit, 1)?;
        report_live_host_status(&client, "aspen2", commit, 1)?;
        report_live_host_status(&client, "britton-mac-pro", commit, 1)?;

        let checkout_dir = tempfile::tempdir()?;
        let git_dir = checkout_dir.path().join(".git");
        std::fs::create_dir_all(git_dir.join("refs/heads"))?;
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
        std::fs::write(git_dir.join("refs/heads/main"), format!("{commit}\n"))?;
        let checkout_str = checkout_dir.path().display().to_string();

        let (reload_status, reload_body) = client.request(
            "POST",
            "/v1/config/reload",
            Some(&serde_json::json!({
                "autonomous_rollout_enabled": true,
                "autonomous_rollout_checkout": checkout_str,
                "speculative_admission_mode": "admit_to_fleet_work"
            })),
        )?;
        assert_eq!(reload_status, 200, "config reload failed: {reload_body}");
        let _ = dispatcher.tick(base_ms + 1_000)?;
        Ok(LiveWaveFixture {
            fleet,
            client,
            dispatcher,
            _checkout: checkout_dir,
            base_ms,
        })
    };

    // 1. Multi-host all-healthy wave (--host aspen2 --host aspen1 --until-settled):
    //    - poll 1: both pending (emits initial line)
    //    - between poll 1 & 2: noisy britton-mac-pro probe+tick filtered out (poll 2 suppressed, cursor advances!)
    //    - between poll 2 & 3: aspen2 settles healthy (poll 3 emits progress line, keeps waiting!)
    //    - between poll 3 & 4: aspen1 settles healthy (poll 4 emits final settled line, exits EXIT_OK!)
    {
        let LiveWaveFixture {
            fleet,
            client,
            mut dispatcher,
            _checkout,
            base_ms,
        } = setup_live_fleet("2222222222222222222222222222222222222222")?;
        let mac_healthy = make_probe("britton-mac-pro", true, true);
        let aspen2_healthy = make_probe("aspen2", true, true);
        let aspen1_healthy = make_probe("aspen1", true, true);

        let cfg = RolloutFollowConfig {
            server: Some(fleet.url.clone()),
            initial_since_seq: None,
            interval_ms: 50,
            max_polls: Some(8),
            hosts: vec!["aspen2".to_owned(), "aspen1".to_owned()],
            until_settled: true,
        };
        let mut requested_cursors = Vec::new();
        let mut sleep_step = 0_u64;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut driver_error: Option<String> = None;

        let exit_code = run_follow_loop(
            &cfg,
            |since_seq| {
                requested_cursors.push(since_seq);
                client.rollout_status_since(since_seq)
            },
            |_| {
                sleep_step += 1;
                let res: Result<(), String> = match sleep_step {
                    1 => (|| {
                        let (st, _) = client.request(
                            "POST",
                            "/v1/fleet/watchdog-probe",
                            Some(&mac_healthy),
                        )?;
                        if st != 200 {
                            return Err(format!("britton-mac-pro probe failed with HTTP {st}"));
                        }
                        dispatcher
                            .tick(base_ms + 2_000)
                            .map_err(|e| e.to_string())?;
                        Ok(())
                    })(),
                    2 => (|| {
                        let (st, _) = client.request(
                            "POST",
                            "/v1/fleet/watchdog-probe",
                            Some(&aspen2_healthy),
                        )?;
                        if st != 200 {
                            return Err(format!("aspen2 probe failed with HTTP {st}"));
                        }
                        dispatcher
                            .tick(base_ms + 3_000)
                            .map_err(|e| e.to_string())?;
                        Ok(())
                    })(),
                    3 => (|| {
                        let (st, _) = client.request(
                            "POST",
                            "/v1/fleet/watchdog-probe",
                            Some(&aspen1_healthy),
                        )?;
                        if st != 200 {
                            return Err(format!("aspen1 probe failed with HTTP {st}"));
                        }
                        dispatcher
                            .tick(base_ms + 4_000)
                            .map_err(|e| e.to_string())?;
                        Ok(())
                    })(),
                    _ => Ok(()),
                };
                if let Err(err) = res {
                    driver_error = Some(err);
                }
            },
            &mut stdout,
            &mut stderr,
        );
        assert!(driver_error.is_none(), "driver error: {driver_error:?}");
        assert_eq!(exit_code, super::super::EXIT_OK);
        assert_eq!(sleep_step, 3, "should settle on poll 4 before max_polls=8");
        assert_eq!(
            requested_cursors,
            vec![None, Some(3), Some(4), Some(5)],
            "cursor must advance monotonically past filtered britton-mac-pro seq 4"
        );
        assert!(stderr.is_empty());

        let emitted: Vec<serde_json::Value> = String::from_utf8(stdout)?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<Vec<_>, _>>()?;
        // Poll 1 (initial), Poll 3 (aspen2 healthy progress), Poll 4 (all healthy settled). Poll 2 suppressed!
        assert_eq!(emitted.len(), 3, "expected polls 1, 3, and 4: {emitted:?}");

        let p1 = emitted.first().ok_or("missing poll 1")?;
        assert_eq!(
            p1.get("schema"),
            Some(&serde_json::json!(ROLLOUT_STATUS_STREAM_SCHEMA))
        );
        assert_eq!(p1.get("poll"), Some(&serde_json::json!(1)));
        assert!(p1.get("host").is_none());
        assert_eq!(
            p1.get("hosts"),
            Some(&serde_json::json!(["aspen2", "aspen1"]))
        );
        assert_eq!(
            p1.get("host_states"),
            Some(&serde_json::json!({"aspen1": "pending", "aspen2": "pending"}))
        );
        assert!(p1.get("settled").is_none());

        let p3 = emitted.get(1).ok_or("missing poll 3")?;
        assert_eq!(p3.get("poll"), Some(&serde_json::json!(3)));
        assert_eq!(p3.get("requested_since_seq"), Some(&serde_json::json!(4)));
        assert_eq!(p3.get("cursor_seq"), Some(&serde_json::json!(5)));
        assert_eq!(
            p3.get("host_states"),
            Some(&serde_json::json!({"aspen1": "pending", "aspen2": "healthy"}))
        );
        assert!(p3.get("settled").is_none());
        assert_eq!(p3.get("new_transitions_count"), Some(&serde_json::json!(1)));

        let p4 = emitted.get(2).ok_or("missing poll 4")?;
        assert_eq!(p4.get("poll"), Some(&serde_json::json!(4)));
        assert_eq!(p4.get("requested_since_seq"), Some(&serde_json::json!(5)));
        assert_eq!(p4.get("cursor_seq"), Some(&serde_json::json!(6)));
        assert_eq!(
            p4.get("hosts"),
            Some(&serde_json::json!(["aspen2", "aspen1"]))
        );
        assert_eq!(
            p4.get("host_states"),
            Some(&serde_json::json!({"aspen1": "healthy", "aspen2": "healthy"}))
        );
        assert_eq!(p4.get("settled"), Some(&serde_json::json!("healthy")));
        assert!(p4.get("failed_host").is_none());

        // Top-level CLI dispatch settles multi-host wave immediately with EXIT_OK.
        assert_eq!(
            super::super::main_with(&super::args(&[
                "rollout-status",
                "--follow",
                "--host",
                "aspen2",
                "--host",
                "aspen1",
                "--until-settled",
                "--interval-ms",
                "50",
                "--max-polls",
                "2",
                "--server",
                &fleet.url,
            ])),
            super::super::EXIT_OK
        );
    }

    // 2. Multi-host fail-fast wave (--host aspen2 --host aspen1 --until-settled):
    //    aspen2 settles healthy, then aspen1 hits auto_rollback -> EXIT_REFUSED immediately
    //    with failed_host="aspen1", settled="auto_rollback", and 1-line stderr summary.
    {
        let LiveWaveFixture {
            fleet,
            client,
            mut dispatcher,
            _checkout,
            base_ms,
        } = setup_live_fleet("3333333333333333333333333333333333333333")?;
        let aspen2_healthy = make_probe("aspen2", true, true);
        let aspen1_unhealthy = make_probe("aspen1", false, false);

        let cfg = RolloutFollowConfig {
            server: Some(fleet.url.clone()),
            initial_since_seq: None,
            interval_ms: 50,
            max_polls: Some(8),
            hosts: vec!["aspen2".to_owned(), "aspen1".to_owned()],
            until_settled: true,
        };
        let mut sleep_step = 0_u64;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut driver_error: Option<String> = None;

        let exit_code = run_follow_loop(
            &cfg,
            |since_seq| client.rollout_status_since(since_seq),
            |_| {
                sleep_step += 1;
                let res: Result<(), String> = match sleep_step {
                    1 => (|| {
                        let (st, _) = client.request(
                            "POST",
                            "/v1/fleet/watchdog-probe",
                            Some(&aspen2_healthy),
                        )?;
                        if st != 200 {
                            return Err(format!("aspen2 probe failed with HTTP {st}"));
                        }
                        dispatcher
                            .tick(base_ms + 2_000)
                            .map_err(|e| e.to_string())?;
                        Ok(())
                    })(),
                    2 => (|| {
                        let (st, _) = client.request(
                            "POST",
                            "/v1/fleet/watchdog-probe",
                            Some(&aspen1_unhealthy),
                        )?;
                        if st != 200 {
                            return Err(format!("aspen1 unhealthy probe failed with HTTP {st}"));
                        }
                        dispatcher
                            .tick(base_ms + 3_000)
                            .map_err(|e| e.to_string())?;
                        Ok(())
                    })(),
                    _ => Ok(()),
                };
                if let Err(err) = res {
                    driver_error = Some(err);
                }
            },
            &mut stdout,
            &mut stderr,
        );
        assert!(driver_error.is_none(), "driver error: {driver_error:?}");
        assert_eq!(exit_code, super::super::EXIT_REFUSED);
        assert_eq!(sleep_step, 2, "should fail fast on poll 3");

        let emitted: Vec<serde_json::Value> = String::from_utf8(stdout)?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(emitted.len(), 3, "expected polls 1, 2, and 3: {emitted:?}");
        let p3 = emitted.get(2).ok_or("missing poll 3")?;
        assert_eq!(p3.get("poll"), Some(&serde_json::json!(3)));
        assert_eq!(
            p3.get("hosts"),
            Some(&serde_json::json!(["aspen2", "aspen1"]))
        );
        assert_eq!(p3.get("failed_host"), Some(&serde_json::json!("aspen1")));
        assert_eq!(p3.get("settled"), Some(&serde_json::json!("auto_rollback")));
        assert_eq!(
            p3.get("host_states"),
            Some(&serde_json::json!({"aspen1": "auto_rollback", "aspen2": "healthy"}))
        );

        let stderr_str = String::from_utf8(stderr)?;
        let stderr_lines: Vec<&str> = stderr_str.lines().collect();
        assert_eq!(stderr_lines.len(), 1);
        let summary = stderr_lines.first().copied().unwrap_or("");
        assert!(summary.contains("aspen1"));
        assert!(summary.contains("auto_rollback"));
        assert!(summary.contains("aspen-vault sealed"));

        // Top-level CLI dispatch fails fast immediately with EXIT_REFUSED.
        assert_eq!(
            super::super::main_with(&super::args(&[
                "rollout-status",
                "--follow",
                "--host",
                "aspen2",
                "--host",
                "aspen1",
                "--until-settled",
                "--interval-ms",
                "50",
                "--max-polls",
                "2",
                "--server",
                &fleet.url,
            ])),
            super::super::EXIT_REFUSED
        );
    }

    // 3. Multi-host timeout (--host aspen2 --host aspen1 --until-settled --max-polls 2):
    //    aspen2 is healthy, aspen1 stays pending -> EXIT_REFUSED with pending_hosts=["aspen1"] in stderr JSON.
    {
        let LiveWaveFixture {
            fleet,
            client,
            mut dispatcher,
            _checkout,
            base_ms,
        } = setup_live_fleet("4444444444444444444444444444444444444444")?;
        let aspen2_healthy = make_probe("aspen2", true, true);
        let (st, body) =
            client.request("POST", "/v1/fleet/watchdog-probe", Some(&aspen2_healthy))?;
        assert_eq!(st, 200, "aspen2 probe failed: {body}");
        let _ = dispatcher.tick(base_ms + 2_000)?;

        let cfg = RolloutFollowConfig {
            server: Some(fleet.url.clone()),
            initial_since_seq: None,
            interval_ms: 50,
            max_polls: Some(2),
            hosts: vec!["aspen2".to_owned(), "aspen1".to_owned()],
            until_settled: true,
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let exit_code = run_follow_loop(
            &cfg,
            |since_seq| client.rollout_status_since(since_seq),
            |_| {},
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(exit_code, super::super::EXIT_REFUSED);
        let err_json: serde_json::Value = serde_json::from_slice(&stderr)?;
        assert_eq!(
            err_json.get("pending_hosts"),
            Some(&serde_json::json!(["aspen1"]))
        );
        assert_eq!(
            err_json.get("hosts"),
            Some(&serde_json::json!(["aspen2", "aspen1"]))
        );
        assert_eq!(
            err_json.get("host_states"),
            Some(&serde_json::json!({"aspen1": "pending", "aspen2": "healthy"}))
        );
        assert_eq!(err_json.get("max_polls"), Some(&serde_json::json!(2)));
        let msg = err_json
            .get("error")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        assert!(
            msg.contains("aspen1") && msg.contains("did not settle within 2 polls"),
            "unexpected multi-host timeout stderr JSON: {err_json}"
        );

        // Top-level CLI dispatch fails closed on timeout with EXIT_REFUSED.
        assert_eq!(
            super::super::main_with(&super::args(&[
                "rollout-status",
                "--follow",
                "--host",
                "aspen2",
                "--host",
                "aspen1",
                "--until-settled",
                "--interval-ms",
                "50",
                "--max-polls",
                "2",
                "--server",
                &fleet.url,
            ])),
            super::super::EXIT_REFUSED
        );
    }
    Ok(())
}

#[test]
fn local_canary_plan_rising_tide_preflight_gate_enforces_anti_substitution_and_break_glass() {
    let gen_a = "a".repeat(64);
    let gen_stale = "b".repeat(64);
    let r1 = "1".repeat(64);
    let r2 = "2".repeat(64);
    let r3 = "3".repeat(64);

    let standard_policy = serde_json::json!({
        "required_classes": [
            "deterministic_chaoscontrol_vm",
            "fresh_physical_host",
            "cross_host_live"
        ],
        "expected_generation_blake3": gen_a,
        "allow_hardware_break_glass": false
    });

    // 1. All required classes passing with non-empty non_claims allows canary rollout.
    let valid_input = serde_json::json!({
        "plan": three_wave_canary_plan(500),
        "events": [
            { "start": { "event_fence": 500 } },
            { "fence_acquired": { "event_fence": 500 } }
        ],
        "rising_tide_policy": standard_policy,
        "rising_tide_receipts": [
            {
                "receipt_blake3": r1,
                "generation_blake3": gen_a,
                "verification_class": "deterministic_chaoscontrol_vm",
                "verdict": "pass",
                "non_claims": ["ChaosControl VM does not prove physical NIC drivers."]
            },
            {
                "receipt_blake3": r2,
                "generation_blake3": gen_a,
                "verification_class": "fresh_physical_host",
                "verdict": "pass",
                "non_claims": ["Physical boot on aspen2 does not prove remote quorum."]
            },
            {
                "receipt_blake3": r3,
                "generation_blake3": gen_a,
                "verification_class": "cross_host_live",
                "verdict": "pass",
                "non_claims": ["Read-only /onix/rescue/1 status probe does not mutate host state."]
            }
        ]
    })
    .to_string();
    let allowed = super::super::decode::rollout_plan::evaluate_canary_plan_local(&valid_input)
        .unwrap_or_else(|error| unreachable!("expected rising-tide allowed plan, got {error}"));
    assert_eq!(
        allowed.pointer("/rising_tide_gate/decision"),
        Some(&serde_json::json!("allow"))
    );

    // 2. Substitution attempt with loopback_unit + cassette_replay fails closed BEFORE rollout.
    let substituted = serde_json::json!({
        "plan": three_wave_canary_plan(501),
        "events": [
            { "start": { "event_fence": 501 } },
            { "fence_acquired": { "event_fence": 501 } }
        ],
        "rising_tide_policy": standard_policy,
        "rising_tide_receipts": [
            {
                "receipt_blake3": r1,
                "generation_blake3": gen_a,
                "verification_class": "loopback_unit",
                "verdict": "pass",
                "non_claims": ["Loopback unit test only."]
            },
            {
                "receipt_blake3": r2,
                "generation_blake3": gen_a,
                "verification_class": "cassette_replay",
                "verdict": "pass",
                "non_claims": ["Cassette replay only."]
            }
        ]
    })
    .to_string();
    let sub_err = super::super::decode::rollout_plan::evaluate_canary_plan_local(&substituted);
    assert!(matches!(
        sub_err,
        Err(ref body)
            if body.get("code").and_then(serde_json::Value::as_str)
                == Some("fleet_canary_rising_tide_denied")
                && body.pointer("/rising_tide_gate/decision")
                    == Some(&serde_json::json!("deny"))
    ));

    // 3. Stale generation, not-applicable, and empty non_claims fail closed.
    for bad_receipt in [
        serde_json::json!({
            "receipt_blake3": r1,
            "generation_blake3": gen_stale,
            "verification_class": "cross_host_live",
            "verdict": "pass",
            "non_claims": ["Stale generation receipt."]
        }),
        serde_json::json!({
            "receipt_blake3": r2,
            "generation_blake3": gen_a,
            "verification_class": "cross_host_live",
            "verdict": "not-applicable",
            "non_claims": ["Not applicable must never pass."]
        }),
        serde_json::json!({
            "receipt_blake3": r3,
            "generation_blake3": gen_a,
            "verification_class": "cross_host_live",
            "verdict": "pass",
            "non_claims": []
        }),
    ] {
        let bad_input = serde_json::json!({
            "plan": three_wave_canary_plan(502),
            "rising_tide_policy": {
                "required_classes": ["cross_host_live"],
                "expected_generation_blake3": gen_a,
                "allow_hardware_break_glass": false
            },
            "rising_tide_receipts": [bad_receipt]
        })
        .to_string();
        let err = super::super::decode::rollout_plan::evaluate_canary_plan_local(&bad_input);
        assert!(matches!(
            err,
            Err(ref body)
                if body.get("code").and_then(serde_json::Value::as_str)
                    == Some("fleet_canary_rising_tide_denied")
        ));
    }

    // 4. Supplying rising_tide_receipts without rising_tide_policy fails closed.
    let orphan_receipts = serde_json::json!({
        "plan": three_wave_canary_plan(503),
        "rising_tide_receipts": [
            {
                "receipt_blake3": r1,
                "generation_blake3": gen_a,
                "verification_class": "cross_host_live",
                "verdict": "pass",
                "non_claims": ["Orphan receipt."]
            }
        ]
    })
    .to_string();
    let orphan_err =
        super::super::decode::rollout_plan::evaluate_canary_plan_local(&orphan_receipts);
    assert!(matches!(
        orphan_err,
        Err(ref body)
            if body.get("code").and_then(serde_json::Value::as_str)
                == Some("fleet_canary_rising_tide_input")
    ));
}
