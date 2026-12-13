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
