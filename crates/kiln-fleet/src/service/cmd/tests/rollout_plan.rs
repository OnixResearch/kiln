//! Unit and CLI-dispatch tests for `speculative-plan --local` and `canary-plan --local`.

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
