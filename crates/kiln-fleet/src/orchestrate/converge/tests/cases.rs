//! End-to-end drift rollout and subprocess driver validation tests.

use super::super::DeployDriver;

fn seed_host_a(store: &mut kiln_implementer::Implementer) -> super::TestResult {
    store.fleet_set_machine_spec(
        &kiln_fleet_core::drift::SpecUpdateRequest {
            machine: super::HOST_A.to_owned(),
            target_rev: "rev-2".to_owned(),
            target_flake_ref: "github:onix/onix-core/rev-2".to_owned(),
            expected_generation: None,
        },
        None,
        super::COORDINATOR,
        true,
        super::NOW_MS,
    )?;
    store.fleet_report_machine_status(
        kiln_fleet_core::drift::MachineObservedStatus {
            machine: super::HOST_A.to_owned(),
            observed_rev: Some("rev-1".to_owned()),
            observed_generation: 1,
            system_path: Some("/nix/store/old".to_owned()),
            conditions: vec![kiln_fleet_core::drift::MachineCondition {
                kind: kiln_fleet_core::drift::MachineConditionKind::Ready,
                status: kiln_fleet_core::drift::ConditionStatus::True,
                observed_generation: 1,
                reason: "ok".to_owned(),
                updated_ms: super::NOW_MS,
            }],
            reported_ms: super::NOW_MS,
        },
        super::NOW_MS,
    )?;
    Ok(())
}

fn verify_acquire_claim(
    executor: &mut super::super::ReconcileExecutor,
    store: &mut kiln_implementer::Implementer,
) -> super::TestResult {
    let rv1 = store.fleet_head_rv()?;
    let plan1 = kiln_fleet_core::reconciler::DriftReconcilePlan {
        actions: vec![
            kiln_fleet_core::reconciler::DriftReconcileAction::AcquireDeployClaim {
                machine: super::HOST_A.to_owned(),
                target_rev: "rev-2".to_owned(),
                spec_generation: 1,
            },
        ],
        in_sync_hosts: Vec::new(),
        drifted_hosts: vec![super::HOST_A.to_owned()],
        degraded_hosts: Vec::new(),
        unknown_hosts: Vec::new(),
    };
    let r1 = super::execute_drift_plan(executor, store, rv1, &plan1, super::NOW_MS + 10);
    assert!(!r1.aborted_on_conflict);
    assert!(matches!(
        r1.drift_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Executed { .. })
    ));
    assert_eq!(
        store.fleet_state()?.claims.live(super::NOW_MS + 10).count(),
        1
    );
    Ok(())
}

fn verify_pause_and_drain(
    executor: &mut super::super::ReconcileExecutor,
    store: &mut kiln_implementer::Implementer,
) -> super::TestResult {
    let rv2 = store.fleet_head_rv()?;
    let plan2 = kiln_fleet_core::reconciler::DriftReconcilePlan {
        actions: vec![
            kiln_fleet_core::reconciler::DriftReconcileAction::PauseHost {
                machine: super::HOST_A.to_owned(),
                reason: "rolling-deploy: rev-2".to_owned(),
            },
        ],
        ..super::empty_drift_plan()
    };
    let r2 = super::execute_drift_plan(executor, store, rv2, &plan2, super::NOW_MS + 20);
    assert!(!r2.aborted_on_conflict);
    assert!(matches!(
        r2.drift_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Executed { .. })
    ));
    assert!(matches!(
        store.fleet_scheduling_state()?.pauses.get(super::HOST_A),
        Some(kiln_fleet_core::scheduling::PauseState::Paused { .. })
    ));

    let rv3 = store.fleet_head_rv()?;
    let plan3 = kiln_fleet_core::reconciler::DriftReconcilePlan {
        actions: vec![
            kiln_fleet_core::reconciler::DriftReconcileAction::WaitDrain {
                machine: super::HOST_A.to_owned(),
                active_attempts: 2,
            },
        ],
        ..super::empty_drift_plan()
    };
    let r3 = super::execute_drift_plan(executor, store, rv3, &plan3, super::NOW_MS + 30);
    assert!(!r3.aborted_on_conflict);
    assert!(!r3.performed_mutation());
    assert!(matches!(
        r3.drift_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Deferred { .. })
    ));
    Ok(())
}

fn verify_deploy_and_resume(
    executor: &mut super::super::ReconcileExecutor,
    store: &mut kiln_implementer::Implementer,
    driver: &super::super::DryRunDeployDriver,
) -> super::TestResult {
    let rv4 = store.fleet_head_rv()?;
    let plan4 = kiln_fleet_core::reconciler::DriftReconcilePlan {
        actions: vec![
            kiln_fleet_core::reconciler::DriftReconcileAction::RunDeploy {
                machine: super::HOST_A.to_owned(),
                target_rev: "rev-2".to_owned(),
                target_flake_ref: "github:onix/onix-core/rev-2".to_owned(),
                spec_generation: 1,
            },
        ],
        ..super::empty_drift_plan()
    };
    let r4 = super::execute_drift_plan(executor, store, rv4, &plan4, super::NOW_MS + 40);
    assert!(!r4.aborted_on_conflict);
    assert!(matches!(
        r4.drift_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Executed { .. })
    ));
    assert_eq!(
        driver.recorded_actions(),
        vec![super::super::DryRunAction::Deploy {
            host: super::HOST_A.to_owned(),
            target_rev: "rev-2".to_owned(),
        }]
    );

    let rv5 = store.fleet_head_rv()?;
    let plan5 = kiln_fleet_core::reconciler::DriftReconcilePlan {
        actions: vec![
            kiln_fleet_core::reconciler::DriftReconcileAction::ResumeHost {
                machine: super::HOST_A.to_owned(),
                reason: "rollout-complete".to_owned(),
            },
        ],
        ..super::empty_drift_plan()
    };
    let r5 = super::execute_drift_plan(executor, store, rv5, &plan5, super::NOW_MS + 50);
    assert!(!r5.aborted_on_conflict);
    assert!(matches!(
        r5.drift_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Executed { .. })
    ));
    assert_eq!(
        store.fleet_scheduling_state()?.pauses.get(super::HOST_A),
        Some(&kiln_fleet_core::scheduling::PauseState::Active)
    );
    Ok(())
}

fn verify_halt_rollout(
    executor: &mut super::super::ReconcileExecutor,
    store: &mut kiln_implementer::Implementer,
) -> super::TestResult {
    let rv6 = store.fleet_head_rv()?;
    let plan6 = kiln_fleet_core::reconciler::DriftReconcilePlan {
        actions: vec![
            kiln_fleet_core::reconciler::DriftReconcileAction::HaltRollout {
                reason: kiln_fleet_core::reconciler::RolloutHaltReason::DegradedHosts {
                    hosts: vec![super::HOST_B.to_owned()],
                },
            },
            kiln_fleet_core::reconciler::DriftReconcileAction::RunDeploy {
                machine: super::HOST_A.to_owned(),
                target_rev: "rev-3".to_owned(),
                target_flake_ref: "github:onix/onix-core/rev-3".to_owned(),
                spec_generation: 2,
            },
        ],
        ..super::empty_drift_plan()
    };
    let r6 = super::execute_drift_plan(executor, store, rv6, &plan6, super::NOW_MS + 60);
    assert_eq!(r6.drift_results.len(), 1);
    assert!(matches!(
        r6.drift_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Halted { .. })
    ));
    Ok(())
}

#[test]
fn executes_all_drift_reconcile_actions_end_to_end_with_dry_run_driver() -> super::TestResult {
    let (_dir, mut store) = super::open_test_store()?;
    let driver = std::sync::Arc::new(super::super::DryRunDeployDriver::new());
    let mut executor = super::super::ReconcileExecutor::new(
        super::COORDINATOR,
        std::sync::Arc::clone(&driver) as std::sync::Arc<_>,
    );
    seed_host_a(&mut store)?;
    verify_acquire_claim(&mut executor, &mut store)?;
    verify_pause_and_drain(&mut executor, &mut store)?;
    verify_deploy_and_resume(&mut executor, &mut store, &driver)?;
    verify_halt_rollout(&mut executor, &mut store)?;
    Ok(())
}

#[test]
fn subprocess_driver_rejects_invalid_host_and_unconfigured_cleanup() {
    let driver = super::super::SubprocessDeployDriver::new(
        std::path::PathBuf::from("/nonexistent/onix-deploy"),
        std::path::PathBuf::from("/tmp"),
    )
    .with_max_output_bytes(32_768);
    assert!(driver.run_deploy("--bad-host", "rev-1").is_err());
    assert!(driver.run_deploy("aspen1", "--flag-injection").is_err());
    assert!(driver.run_deploy("aspen1", "rev with space").is_err());
    let cleanup_err = driver.cleanup_finalizer("att-1", "kiln.worktree/pruned");
    assert!(
        cleanup_err
            .as_ref()
            .is_err_and(|msg| msg.contains("reconcile_cleanup_unconfigured"))
    );

    let inputs = vec![kiln_fleet_core::reconciler::HostReconcileInput {
        machine: super::HOST_A.to_owned(),
        spec: None,
        status: None,
        pause: None,
        active_attempts: 0,
        system_claim_held: false,
    }];
    let policy = kiln_fleet_core::reconciler::RolloutPolicy {
        max_concurrent_rollouts: kiln_fleet_core::reconciler::DEFAULT_MAX_CONCURRENT_ROLLOUTS,
        stale_status_after_ms: kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS,
        halt_on_any_degraded: true,
    };
    let plan =
        kiln_fleet_core::reconciler::plan_drift_reconcile(&inputs, &[], &policy, super::NOW_MS);
    assert!(plan.actions.is_empty());
}

struct ClaimInspectDriver {
    fail_deploy: bool,
    seen: std::sync::Mutex<Vec<(String, Option<String>, Option<u64>)>>,
}

impl ClaimInspectDriver {
    fn new(fail_deploy: bool) -> Self {
        Self {
            fail_deploy,
            seen: std::sync::Mutex::new(Vec::new()),
        }
    }
}

impl DeployDriver for ClaimInspectDriver {
    fn run_deploy(&self, _host: &str, _target_rev: &str) -> Result<(), String> {
        if self.fail_deploy {
            Err("simulated deploy failure".to_owned())
        } else {
            Ok(())
        }
    }

    fn run_deploy_with_claim(
        &self,
        host: &str,
        target_rev: &str,
        claim_id: Option<&str>,
        claim_fence: Option<u64>,
    ) -> Result<(), String> {
        if let Ok(mut guard) = self.seen.lock() {
            guard.push((
                format!("{host}:{target_rev}"),
                claim_id.map(str::to_owned),
                claim_fence,
            ));
        }
        self.run_deploy(host, target_rev)
    }

    fn cleanup_finalizer(&self, _key: &str, _kind: &str) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn reconciler_passes_claim_metadata_and_releases_claim_on_both_success_and_failure()
-> super::TestResult {
    // 1. Deploy success releases the `<machine> system` claim deterministically.
    {
        let (_dir, mut store) = super::open_test_store()?;
        let driver = std::sync::Arc::new(ClaimInspectDriver::new(false));
        let mut executor = super::super::ReconcileExecutor::new(
            super::COORDINATOR,
            std::sync::Arc::clone(&driver) as std::sync::Arc<_>,
        );
        seed_host_a(&mut store)?;
        verify_acquire_claim(&mut executor, &mut store)?;
        assert_eq!(
            store.fleet_state()?.claims.live(super::NOW_MS + 15).count(),
            1
        );
        let rv = store.fleet_head_rv()?;
        let deploy_plan = kiln_fleet_core::reconciler::DriftReconcilePlan {
            actions: vec![
                kiln_fleet_core::reconciler::DriftReconcileAction::RunDeploy {
                    machine: super::HOST_A.to_owned(),
                    target_rev: "rev-2".to_owned(),
                    target_flake_ref: "github:onix/onix-core/rev-2".to_owned(),
                    spec_generation: 1,
                },
            ],
            ..super::empty_drift_plan()
        };
        let report = super::execute_drift_plan(
            &mut executor,
            &mut store,
            rv,
            &deploy_plan,
            super::NOW_MS + 20,
        );
        assert!(matches!(
            report.drift_results.first().map(|r| &r.outcome),
            Some(super::super::ActionExecutionOutcome::Executed { .. })
        ));
        assert_eq!(
            store.fleet_state()?.claims.live(super::NOW_MS + 25).count(),
            0,
            "deploy claim MUST be released after successful deploy"
        );
        let seen = driver.seen.lock().map(|g| g.clone()).unwrap_or_default();
        assert_eq!(seen.len(), 1);
        assert!(
            seen[0].1.is_some(),
            "KILN_DEPLOY_CLAIM_ID must be forwarded"
        );
        assert!(seen[0].2.is_some(), "KILN_DEPLOY_FENCE must be forwarded");
    }

    // 2. Deploy failure ALSO releases the `<machine> system` claim deterministically!
    {
        let (_dir, mut store) = super::open_test_store()?;
        let driver = std::sync::Arc::new(ClaimInspectDriver::new(true));
        let mut executor = super::super::ReconcileExecutor::new(
            super::COORDINATOR,
            std::sync::Arc::clone(&driver) as std::sync::Arc<_>,
        );
        seed_host_a(&mut store)?;
        verify_acquire_claim(&mut executor, &mut store)?;
        assert_eq!(
            store.fleet_state()?.claims.live(super::NOW_MS + 15).count(),
            1
        );
        let rv = store.fleet_head_rv()?;
        let deploy_plan = kiln_fleet_core::reconciler::DriftReconcilePlan {
            actions: vec![
                kiln_fleet_core::reconciler::DriftReconcileAction::RunDeploy {
                    machine: super::HOST_A.to_owned(),
                    target_rev: "rev-2".to_owned(),
                    target_flake_ref: "github:onix/onix-core/rev-2".to_owned(),
                    spec_generation: 1,
                },
            ],
            ..super::empty_drift_plan()
        };
        let report = super::execute_drift_plan(
            &mut executor,
            &mut store,
            rv,
            &deploy_plan,
            super::NOW_MS + 20,
        );
        assert!(matches!(
            report.drift_results.first().map(|r| &r.outcome),
            Some(super::super::ActionExecutionOutcome::Failed { .. })
        ));
        assert_eq!(
            store.fleet_state()?.claims.live(super::NOW_MS + 25).count(),
            0,
            "deploy claim MUST be released even when deploy fails"
        );
    }
    Ok(())
}

#[test]
fn subprocess_deploy_driver_propagates_safe_runtime_env_and_claim_vars() {
    let collected = super::super::spawn::collect_runtime_env_from(|key| match key {
        "PATH" => Some(std::ffi::OsString::from(
            "/run/current-system/sw/bin:/usr/bin",
        )),
        "HOME" => Some(std::ffi::OsString::from("/home/kiln")),
        "SSH_AUTH_SOCK" => Some(std::ffi::OsString::from("/run/user/1000/ssh-agent")),
        "SECRET_TOKEN" => Some(std::ffi::OsString::from("must-never-leak")),
        _ => None,
    });
    assert!(
        collected
            .iter()
            .any(|(k, v)| k == "PATH" && v == "/run/current-system/sw/bin:/usr/bin")
    );
    assert!(
        collected
            .iter()
            .any(|(k, v)| k == "HOME" && v == "/home/kiln")
    );
    assert!(
        collected
            .iter()
            .any(|(k, v)| k == "SSH_AUTH_SOCK" && v == "/run/user/1000/ssh-agent")
    );
    assert!(!collected.iter().any(|(k, _)| k == "SECRET_TOKEN"));

    // Fallback PATH when ambient PATH is missing.
    let fallback = super::super::spawn::collect_runtime_env_from(|_| None);
    assert!(
        fallback
            .iter()
            .any(|(k, v)| k == "PATH" && v.to_string_lossy().contains("/run/current-system/sw/bin"))
    );

    let driver = super::super::SubprocessDeployDriver::new(
        std::path::PathBuf::from("/run/current-system/sw/bin/onix-deploy"),
        std::path::PathBuf::from("/srv/onix-core"),
    )
    .with_env("HOME", "/home/kiln")
    .with_env("SSH_AUTH_SOCK", "/run/user/1000/ssh-agent");
    let env = driver.deploy_env_entries("rev-abc123", Some("claim-42"), Some(9));
    assert!(env.iter().any(|(k, _)| k == "PATH"));
    assert!(env.iter().any(|(k, v)| k == "HOME" && v == "/home/kiln"));
    assert!(
        env.iter()
            .any(|(k, v)| k == "SSH_AUTH_SOCK" && v == "/run/user/1000/ssh-agent")
    );
    assert!(
        env.iter()
            .any(|(k, v)| k == "KILN_TARGET_REV" && v == "rev-abc123")
    );
    assert!(
        env.iter()
            .any(|(k, v)| k == "KILN_DEPLOY_CLAIM_ID" && v == "claim-42")
    );
    assert!(
        env.iter()
            .any(|(k, v)| k == "KILN_DEPLOY_FENCE" && v == "9")
    );
}

struct ClusterTestNode {
    service: std::sync::Arc<crate::api::Service>,
    cluster: std::sync::Arc<crate::orchestrate::plane::cluster::ClusterCoordinator>,
    store: kiln_implementer::Implementer,
}

fn spawn_three_node_cluster(root: &std::path::Path) -> Result<Vec<ClusterTestNode>, String> {
    let ids = ["node-a", "node-b", "node-c"];
    let mut listeners = Vec::with_capacity(ids.len());
    let mut addrs = Vec::with_capacity(ids.len());
    for _ in &ids {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
        let addr = listener.local_addr().map_err(|err| err.to_string())?;
        listeners.push(listener);
        addrs.push(addr);
    }
    let key = crate::orchestrate::plane::cluster::ClusterKey::derive(
        b"converge-cluster-reconcile-test-secret",
    )
    .map_err(|err| format!("derive cluster key: {err}"))?;
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };

    let mut nodes = Vec::with_capacity(ids.len());
    for (idx, (node_id, listener)) in ids.into_iter().zip(listeners).enumerate() {
        let dir = root.join(node_id);
        std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
        std::fs::write(
            dir.join("enrollment.json"),
            serde_json::to_vec(&enrollment).map_err(|err| err.to_string())?,
        )
        .map_err(|err| err.to_string())?;
        let db_path = dir.join("implementer.sqlite");
        let cfg_json = serde_json::json!({
            "schema": "kiln.fleet.v1",
            "machine": super::COORDINATOR,
            "listen": ["127.0.0.1:0"],
            "peers": {},
            "operators": [super::COORDINATOR],
            "tailscale": "/run/current-system/sw/bin/tailscale",
            "implementer": {
                "database": db_path,
                "enrollment": dir.join("enrollment.json"),
            },
            "inventory": dir.join("inventory.json"),
            "swarm": null,
            "capture": null,
            "policy": {},
            "dispatch": { "enabled": false, "kinds": [] },
            "authority_operator": super::COORDINATOR,
        });
        let parsed = crate::config::FleetConfig::from_json(
            &serde_json::to_vec(&cfg_json).map_err(|err| err.to_string())?,
        )?;
        let service = std::sync::Arc::new(crate::api::Service::new(parsed)?);
        let mut peers = std::collections::BTreeMap::new();
        for (peer_idx, peer_id) in ids.iter().enumerate() {
            if peer_idx != idx {
                peers.insert((*peer_id).to_owned(), addrs[peer_idx]);
            }
        }
        let settings = crate::orchestrate::plane::cluster::ClusterSettings::new(
            node_id,
            addrs[idx],
            peers,
            key.clone(),
        )
        .with_listener(listener)
        .with_state_dir(dir.join("raft-state"))
        .with_bootstrap(idx == 0);
        let cluster = std::sync::Arc::new(
            crate::orchestrate::plane::cluster::ClusterCoordinator::start_with_snapshotter(
                settings,
                service.replica_applier(),
                service.replica_snapshotter(),
            )
            .map_err(|err| format!("start cluster coordinator {node_id}: {err}"))?,
        );
        service.attach_cluster(std::sync::Arc::clone(&cluster));
        let store = kiln_implementer::Implementer::open_with_local_operator(
            &db_path,
            enrollment.clone(),
            super::COORDINATOR,
        )?;
        nodes.push(ClusterTestNode {
            service,
            cluster,
            store,
        });
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !nodes.iter().any(|n| n.service.is_commit_authority())
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if !nodes.iter().any(|n| n.service.is_commit_authority()) {
        for node in &nodes {
            let _ = node.cluster.shutdown();
        }
        return Err("3-node cluster did not elect a Raft leader in time".to_owned());
    }
    Ok(nodes)
}

#[test]
fn cluster_mode_reconciler_replicates_pause_resume_and_deploy_claim_and_refuses_follower()
-> super::TestResult {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let mut nodes = spawn_three_node_cluster(dir.path())?;
    let empty_fin = super::empty_finalizer_plan();

    let result: super::TestResult = (|| {
        let leader_idx = nodes
            .iter()
            .position(|n| n.service.is_commit_authority())
            .ok_or("expected elected Raft leader")?;
        let follower_idx = nodes
            .iter()
            .position(|n| !n.service.is_commit_authority())
            .ok_or("expected Raft follower")?;

        // 1. Raft leader replicates AcquireDeployClaim, PauseHost (PauseBody), RunDeploy (claim release),
        //    and ResumeHost (ResumeBody) through real Service JSON deserialization without HTTP 400!
        {
            let leader = &mut nodes[leader_idx];
            seed_host_a(&mut leader.store)?;

            let driver = std::sync::Arc::new(ClaimInspectDriver::new(false));
            let mut executor = super::super::ReconcileExecutor::new(
                super::COORDINATOR,
                std::sync::Arc::clone(&driver) as std::sync::Arc<_>,
            );

            let rv = leader.store.fleet_head_rv()?;
            let plan = kiln_fleet_core::reconciler::DriftReconcilePlan {
                actions: vec![
                    kiln_fleet_core::reconciler::DriftReconcileAction::AcquireDeployClaim {
                        machine: super::HOST_A.to_owned(),
                        target_rev: "rev-2".to_owned(),
                        spec_generation: 1,
                    },
                    kiln_fleet_core::reconciler::DriftReconcileAction::PauseHost {
                        machine: super::HOST_A.to_owned(),
                        reason: "replicated drain before deploy".to_owned(),
                    },
                    kiln_fleet_core::reconciler::DriftReconcileAction::RunDeploy {
                        machine: super::HOST_A.to_owned(),
                        target_rev: "rev-2".to_owned(),
                        target_flake_ref: "github:onix/onix-core/rev-2".to_owned(),
                        spec_generation: 1,
                    },
                ],
                ..super::empty_drift_plan()
            };
            let report = executor.execute_plans_with_service(
                Some(&leader.service),
                &mut leader.store,
                super::super::ReconcilePlanBatch {
                    expected_rv: rv,
                    drift_plan: &plan,
                    finalizer_plan: &empty_fin,
                    foreign_claims: &[],
                    now_ms: super::NOW_MS + 100,
                },
            );
            assert_eq!(
                report.drift_results.len(),
                3,
                "unexpected report: {report:?}"
            );
            for res in &report.drift_results {
                assert!(
                    matches!(
                        res.outcome,
                        super::super::ActionExecutionOutcome::Executed { .. }
                    ),
                    "expected replicated leader action to succeed, got: {res:?}"
                );
            }
            assert!(
                matches!(
                    leader
                        .store
                        .fleet_scheduling_state()?
                        .pauses
                        .get(super::HOST_A),
                    Some(kiln_fleet_core::scheduling::PauseState::Paused { .. })
                ),
                "replicated PauseHost must pause machine in committed fleet state"
            );
            assert_eq!(
                leader
                    .store
                    .fleet_state()?
                    .claims
                    .live(super::NOW_MS + 110)
                    .count(),
                0,
                "replicated RunDeploy must release `<machine> system` claim through Raft"
            );

            let rv_after_pause = leader.store.fleet_head_rv()?;
            let resume_plan = kiln_fleet_core::reconciler::DriftReconcilePlan {
                actions: vec![
                    kiln_fleet_core::reconciler::DriftReconcileAction::ResumeHost {
                        machine: super::HOST_A.to_owned(),
                        reason: "replicated post-deploy resume".to_owned(),
                    },
                ],
                ..super::empty_drift_plan()
            };
            let resume_report = executor.execute_plans_with_service(
                Some(&leader.service),
                &mut leader.store,
                super::super::ReconcilePlanBatch {
                    expected_rv: rv_after_pause,
                    drift_plan: &resume_plan,
                    finalizer_plan: &empty_fin,
                    foreign_claims: &[],
                    now_ms: super::NOW_MS + 200,
                },
            );
            assert!(
                matches!(
                    resume_report.drift_results.first().map(|r| &r.outcome),
                    Some(super::super::ActionExecutionOutcome::Executed { .. })
                ),
                "replicated ResumeHost must succeed via ResumeBody deserialization: {resume_report:?}"
            );
            assert_eq!(
                leader
                    .store
                    .fleet_scheduling_state()?
                    .pauses
                    .get(super::HOST_A),
                Some(&kiln_fleet_core::scheduling::PauseState::Active),
                "replicated ResumeHost must unpause machine in committed fleet state"
            );
        }

        // 2. Non-leader Raft follower refuses reconciler mutations fail-closed without touching local state.
        {
            let follower = &mut nodes[follower_idx];
            assert!(!follower.service.is_commit_authority());
            let driver = std::sync::Arc::new(ClaimInspectDriver::new(false));
            let mut executor = super::super::ReconcileExecutor::new(
                super::COORDINATOR,
                std::sync::Arc::clone(&driver) as std::sync::Arc<_>,
            );
            let rv = follower.store.fleet_head_rv()?;
            let plan = kiln_fleet_core::reconciler::DriftReconcilePlan {
                actions: vec![
                    kiln_fleet_core::reconciler::DriftReconcileAction::PauseHost {
                        machine: super::HOST_B.to_owned(),
                        reason: "follower must refuse".to_owned(),
                    },
                ],
                ..super::empty_drift_plan()
            };
            let report = executor.execute_plans_with_service(
                Some(&follower.service),
                &mut follower.store,
                super::super::ReconcilePlanBatch {
                    expected_rv: rv,
                    drift_plan: &plan,
                    finalizer_plan: &empty_fin,
                    foreign_claims: &[],
                    now_ms: super::NOW_MS + 300,
                },
            );
            assert!(
                report.drift_results.is_empty()
                    && report.finalizer_results.is_empty()
                    && report.final_rv == rv,
                "follower must skip/refuse all reconciler actions fail-closed: {report:?}"
            );
            assert!(
                !matches!(
                    follower
                        .store
                        .fleet_scheduling_state()?
                        .pauses
                        .get(super::HOST_B),
                    Some(kiln_fleet_core::scheduling::PauseState::Paused { .. })
                ),
                "follower must never locally pause a machine"
            );
        }
        Ok(())
    })();

    for node in &nodes {
        let _ = node.cluster.shutdown();
    }
    result
}
