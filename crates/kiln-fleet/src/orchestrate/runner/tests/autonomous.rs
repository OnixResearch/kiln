//! Unit tests for autonomous control loops:
//! 1. Foreign-swarm mirror outage decoupling (`r[verify kiln.fleet.dispatch.foreign_decouple]`)
//! 2. DRF fair-share ranking in dispatch (`r[verify kiln.fleet.cycle.autonomous_control]`)
//! 3. Automatic swarm watchdog & failover in `tick()` (`r[verify kiln.fleet.cycle.autonomous_control]`)
//! 4. Config-gated `SubprocessDeployDriver` vs `DryRunDeployDriver` (`r[verify kiln.fleet.cycle.autonomous_control]`)

fn content_id(hex_char: char) -> Result<kiln_types::ContentId, String> {
    kiln_types::ContentId::from_blake3_hex(hex_char.to_string().repeat(64))
        .map_err(|error| error.message)
}

fn build_test_service(
    root: &std::path::Path,
    autonomous_reconcile: bool,
) -> Result<std::sync::Arc<crate::api::Service>, String> {
    let db_path = root.join("implementer.sqlite");
    let enrollment_path = root.join("enrollment.json");
    let inventory_path = root.join("inventory.json");
    let export_root = root.join("exports");
    let profiles_root = root.join("profiles");
    std::fs::create_dir_all(&export_root).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&profiles_root).map_err(|error| error.to_string())?;

    let enrollment = serde_json::json!({
        "repositories": ["onixresearch/alpha", "onixresearch/beta"],
        "actors": ["operator"]
    });
    std::fs::write(
        &enrollment_path,
        serde_json::to_vec(&enrollment).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;

    let inventory = serde_json::json!({
        "schema": kiln_adapter_herdr::INVENTORY_SCHEMA,
        "executable": "/run/current-system/sw/bin/herdr",
        "session": "kiln",
        "environment": {
            "home": "/home/kiln",
            "path": "/bin"
        },
        "timeout_ms": 1_000,
        "start_timeout_ms": 1_000,
        "max_output_bytes": 4_096,
        "machines": [{
            "label": "britton-desktop",
            "ssh_target": null,
            "worktree_root": root.join("worktrees"),
            "repositories": {
                "onixresearch/alpha": root.join("checkout-alpha"),
                "onixresearch/beta": root.join("checkout-beta")
            },
            "agents": [{ "kind": "omp", "slots": 4, "args": [] }]
        }]
    });
    std::fs::write(
        &inventory_path,
        serde_json::to_vec(&inventory).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;

    let config_doc = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "britton-desktop",
        "listen": ["127.0.0.1:8095"],
        "peers": {},
        "operators": ["britton-desktop"],
        "tailscale": "/run/current-system/sw/bin/tailscale",
        "implementer": {
            "database": db_path,
            "enrollment": enrollment_path
        },
        "inventory": inventory_path,
        "decision_group": "bots.general",
        "policy": { "tick_ms": 15_000 },
        "dispatch": {
            "enabled": false,
            "kinds": ["omp"],
            "cairn_auto_import": false
        },
        "authority_operator": "britton-desktop",
        "autonomous_reconcile": autonomous_reconcile
    });
    let config = crate::config::FleetConfig::from_json(
        &serde_json::to_vec(&config_doc).map_err(|error| error.to_string())?,
    )?;
    Ok(std::sync::Arc::new(crate::api::Service::new(config)?))
}

fn build_herdr_client(
    root: &std::path::Path,
) -> Result<kiln_adapter_herdr::HerdrClient, String> {
    let mut inv = super::inventory();
    inv.machines = vec![kiln_adapter_herdr::HerdrMachine {
        label: "britton-desktop".to_owned(),
        herdr_machine: None,
        ssh_target: None,
        worktree_root: root.join("worktrees").to_string_lossy().into_owned(),
        repositories: std::collections::BTreeMap::from([
            (
                "onixresearch/alpha".to_owned(),
                root.join("checkout-alpha").to_string_lossy().into_owned(),
            ),
            (
                "onixresearch/beta".to_owned(),
                root.join("checkout-beta").to_string_lossy().into_owned(),
            ),
        ]),
        agents: vec![kiln_adapter_herdr::AgentSlots {
            kind: kiln_adapter_herdr::AgentKind::Omp,
            slots: 4,
            args: Vec::new(),
        }],
    }];
    kiln_adapter_herdr::HerdrClient::new(inv)
}

fn empty_occupancy() -> kiln_adapter_herdr::Occupancy {
    kiln_adapter_herdr::Occupancy {
        machines: std::collections::BTreeMap::from([(
            "britton-desktop".to_owned(),
            kiln_adapter_herdr::MachineLoad::Available(kiln_adapter_herdr::KindCounts::new()),
        )]),
        pressure: std::collections::BTreeMap::new(),
    }
}

fn make_work(
    repository: &str,
    title: &str,
    permitted_path: &str,
    priority: u8,
    revision: u64,
    profile_char: char,
) -> Result<kiln_impl_core::ImplementationWork, String> {
    Ok(kiln_impl_core::ImplementationWork {
        schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision,
        actor: "operator".to_owned(),
        repository: repository.to_owned(),
        project: repository.to_owned(),
        base: Some(
            kiln_types::ExternalRef::new(
                "git",
                "commit",
                "0123456789abcdef0123456789abcdef01234567",
            )
            .map_err(|error| error.message)?,
        ),
        title: title.to_owned(),
        requested_outcome: format!("implement {title}"),
        acceptance: vec![kiln_impl_core::AcceptanceObligation {
            id: "cargo-test".to_owned(),
            statement: "all pass".to_owned(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec![permitted_path.to_owned()],
        permitted_effects: std::collections::BTreeSet::from([
            kiln_impl_core::INTERACTIVE_AGENT_EFFECT.to_owned(),
        ]),
        verification_profile: content_id(profile_char)?,
        budget: kiln_impl_core::WorkBudget {
            attempts: 3,
            minutes_per_attempt: 60,
        },
        terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
        priority,
        aliases: vec![kiln_impl_core::SourceRef {
            kind: kiln_impl_core::WorkSourceKind::LinearIssue,
            source: kiln_types::ExternalRef::new("linear", "issue", &format!("LIN-{revision}"))
                .map_err(|error| error.message)?,
            native_id: format!("LIN-{revision}"),
            version: content_id(profile_char)?,
        }],
    })
}

#[test]
// r[verify kiln.fleet.dispatch.foreign_decouple]
fn foreign_mirror_outage_uses_stale_cache_for_non_overlapping_local_dispatch_and_enforces_ttl()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let service = build_test_service(dir.path(), false)?;
    let mut dispatcher = super::super::Dispatcher::new(std::sync::Arc::clone(&service))?;
    dispatcher.set_pressure_sampling_enabled(false);
    let herdr = build_herdr_client(dir.path())?;
    let occupancy = empty_occupancy();

    // Admit two ready items: one in alpha (overlaps cached foreign claim) and one in beta (disjoint).
    let work_alpha = make_work("onixresearch/alpha", "alpha-task", "crates/a", 200, 1, 'a')?;
    let work_beta = make_work("onixresearch/beta", "beta-task", "crates/b", 100, 2, 'b')?;
    {
        let mut store = service.store.open_coordinator()?;
        store.admit(&work_alpha, None)?;
        store.admit(&work_beta, None)?;
    }

    // Seed a last-known-good foreign claim snapshot overlapping `onixresearch/alpha crates/a`.
    let cached_scope = kiln_fleet_core::parse_scope("onixresearch/alpha", "crates/a")
        .map_err(|error| error.message)?;
    dispatcher.seed_foreign_cache(
        vec![kiln_fleet_core::ForeignClaim {
            scope: cached_scope,
            message_id: "<foreign-1@swarm.local>".to_owned(),
            author: "omp@aspen1".to_owned(),
            date_unix_ms: 10_000,
        }],
        10_000,
    );
    dispatcher.set_foreign_stale_ttl_ms(60_000);

    // At 20_000 (10s old <= 60s TTL) with `context.foreign = None`:
    // alpha must be refused due to cached foreign overlap, while beta dispatches!
    let mut deferred = super::super::cycle::DeferredQueue::new();
    let ctx_within_ttl = super::super::effects::EffectContext {
        now_ms: 20_000,
        occupancy: &occupancy,
        foreign: None,
    };
    let claimed = dispatcher.claim_next(&herdr, &ctx_within_ttl, &mut deferred)?;
    assert!(
        claimed,
        "local non-overlapping work in beta must dispatch during transient foreign mirror outage"
    );
    assert_eq!(dispatcher.foreign_degraded_count(), 1);
    let deferred_items = deferred.into_vec();
    assert!(
        deferred_items
            .iter()
            .any(|item| item.reason.contains("overlaps the live claim on")),
        "overlapping cached foreign claim must still refuse alpha: {deferred_items:?}"
    );
    let views = service
        .store
        .open_coordinator()?
        .fleet_attempt_views(20_000)?;
    assert_eq!(views.len(), 1);
    let beta_id = work_beta.identity().map_err(|error| error.message)?;
    let claimed_attempt = service
        .store
        .open_coordinator()?
        .attempt(&views.first().ok_or("missing attempt view")?.attempt)?
        .ok_or("missing attempt")?;
    assert_eq!(claimed_attempt.work_identity, beta_id);

    // When staleness exceeds TTL (80_000 - 10_000 = 70_000 > 60_000), stale-bound refuses dispatch.
    let work_beta_2 = make_work("onixresearch/beta", "beta-task-2", "crates/c", 50, 3, 'c')?;
    service.store.open_coordinator()?.admit(&work_beta_2, None)?;
    let mut expired_deferred = super::super::cycle::DeferredQueue::new();
    let ctx_expired_ttl = super::super::effects::EffectContext {
        now_ms: 80_000,
        occupancy: &occupancy,
        foreign: None,
    };
    let claimed_expired = dispatcher.claim_next(&herdr, &ctx_expired_ttl, &mut expired_deferred)?;
    assert!(!claimed_expired);
    assert!(
        expired_deferred
            .into_vec()
            .iter()
            .any(|item| item.reason.contains("stale beyond grace TTL")),
        "exceeded staleness bound must refuse dispatch"
    );

    // Cold outage (no cached snapshot at all) allows local-fence-only dispatch with degraded count.
    let dir_cold = tempfile::tempdir().map_err(|error| error.to_string())?;
    let cold_service = build_test_service(dir_cold.path(), false)?;
    let mut cold_dispatcher =
        super::super::Dispatcher::new(std::sync::Arc::clone(&cold_service))?;
    cold_dispatcher.set_pressure_sampling_enabled(false);
    cold_service.store.open_coordinator()?.admit(&work_beta, None)?;
    let mut cold_deferred = super::super::cycle::DeferredQueue::new();
    let cold_claimed = cold_dispatcher.claim_next(&herdr, &ctx_within_ttl, &mut cold_deferred)?;
    assert!(cold_claimed);
    assert_eq!(cold_dispatcher.foreign_degraded_count(), 1);
    Ok(())
}

#[test]
// r[verify kiln.fleet.cycle.autonomous_control]
fn drf_fairness_defers_quota_saturated_tenant_and_dispatches_fair_tenant() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let service = build_test_service(dir.path(), false)?;
    let mut dispatcher = super::super::Dispatcher::new(std::sync::Arc::clone(&service))?;
    dispatcher.set_pressure_sampling_enabled(false);
    let herdr = build_herdr_client(dir.path())?;
    let occupancy = empty_occupancy();

    dispatcher.set_tenant_quotas(vec![
        kiln_fleet_core::fairness::TenantQuota {
            tenant: "onixresearch/alpha".to_owned(),
            weight: 1,
            max_active_attempts: 1,
            max_gpu_slots: 1,
            borrow_idle: false,
        },
        kiln_fleet_core::fairness::TenantQuota {
            tenant: "onixresearch/beta".to_owned(),
            weight: 1,
            max_active_attempts: 2,
            max_gpu_slots: 1,
            borrow_idle: false,
        },
    ]);

    // Alpha already holds 1 active fleet attempt (at max_active_attempts = 1 ceiling).
    let alpha_active = make_work("onixresearch/alpha", "alpha-active", "crates/a1", 250, 1, '1')?;
    {
        let mut store = service.store.open_coordinator()?;
        store.admit(&alpha_active, None)?;
    }
    let mut init_deferred = super::super::cycle::DeferredQueue::new();
    let init_ctx = super::super::effects::EffectContext {
        now_ms: 10_000,
        occupancy: &occupancy,
        foreign: Some(&[]),
    };
    assert!(dispatcher.claim_next(&herdr, &init_ctx, &mut init_deferred)?);

    let alpha_high_prio =
        make_work("onixresearch/alpha", "alpha-urgent", "crates/a2", 200, 2, '2')?;
    let beta_low_prio = make_work("onixresearch/beta", "beta-normal", "crates/b1", 10, 3, '3')?;
    {
        let mut store = service.store.open_coordinator()?;
        store.admit(&alpha_high_prio, None)?;
        store.admit(&beta_low_prio, None)?;
    }

    let mut deferred = super::super::cycle::DeferredQueue::new();
    let ctx = super::super::effects::EffectContext {
        now_ms: 15_000,
        occupancy: &occupancy,
        foreign: Some(&[]),
    };
    let claimed_next = dispatcher.claim_next(&herdr, &ctx, &mut deferred)?;
    assert!(claimed_next);
    let deferred_items = deferred.into_vec();
    assert!(
        deferred_items
            .iter()
            .any(|item| item.reason.contains("max_active_attempts")),
        "alpha urgent item must be deferred due to TenantQuota ceiling: {deferred_items:?}"
    );

    let beta_id = beta_low_prio.identity().map_err(|error| error.message)?;
    let attempts = service
        .store
        .open_coordinator()?
        .fleet_attempt_views(15_000)?;
    assert!(
        attempts
            .iter()
            .any(|view| {
                service
                    .store
                    .open_coordinator()
                    .ok()
                    .and_then(|mut s| s.attempt(&view.attempt).ok().flatten())
                    .is_some_and(|att| att.work_identity == beta_id)
            }),
        "DRF scheduler must admit beta despite lower raw priority"
    );
    Ok(())
}

#[test]
// r[verify kiln.fleet.cycle.autonomous_control]
fn tick_invokes_swarm_watchdog_and_failover_automatically() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let service = build_test_service(dir.path(), false)?;
    let mut dispatcher = super::super::Dispatcher::new(std::sync::Arc::clone(&service))?;
    dispatcher.set_pressure_sampling_enabled(false);
    dispatcher.set_swarm_watchdog_interval_ms(0);
    dispatcher.set_failover_models(vec![
        "claude-opus-4-6".to_owned(),
        "claude-sonnet-4-6".to_owned(),
    ]);

    let scope = kiln_fleet_core::parse_scope("onixresearch/alpha", "crates/a")
        .map_err(|error| error.message)?;
    let attempt_id = content_id('7')?;
    let checkpoint = "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_owned();
    let swarm_id = {
        let mut store = service.store.open_coordinator()?;
        let run = store.fleet_swarm_create(
            kiln_fleet_core::SwarmRunConfig {
                title: "autonomous-watchdog-test".to_owned(),
                envelope: kiln_fleet_core::SwarmEnvelope {
                    allowed_scopes: vec![scope.clone()],
                },
                max_concurrency: 4,
                max_repair_rounds: 3,
                budget_ceiling_units: 100,
                stale_after_ms: 60_000,
            },
            10_000,
        )?;
        store.fleet_swarm_spawn(
            &run.identity,
            None,
            kiln_fleet_core::SpawnMemberRequest {
                name: "author-1".to_owned(),
                role: kiln_fleet_core::SwarmRole::Author,
                host: "britton-desktop".to_owned(),
                harness: "omp".to_owned(),
                model: "claude-opus-4-6".to_owned(),
                scope: Some(scope),
                brief: "author implementation".to_owned(),
                attempt: Some(attempt_id.clone()),
                claim_identity: None,
                claim_fence: None,
            },
            10_100,
        )?;
        store.fleet_swarm_spawn(
            &run.identity,
            None,
            kiln_fleet_core::SpawnMemberRequest {
                name: "verifier-1".to_owned(),
                role: kiln_fleet_core::SwarmRole::Verifier,
                host: "britton-desktop".to_owned(),
                harness: "omp".to_owned(),
                model: "claude-opus-4-6".to_owned(),
                scope: None,
                brief: "verify author commits".to_owned(),
                attempt: None,
                claim_identity: None,
                claim_fence: None,
            },
            10_200,
        )?;
        // Post a mention for verifier-1 from active member author-1, then put verifier-1 into Waiting before that seq.
        let post = store.fleet_swarm_post(
            &run.identity,
            "author-1",
            kiln_fleet_core::BoardPostKind::Status,
            vec![kiln_fleet_core::MentionTarget::Member(
                "verifier-1".to_owned(),
            )],
            "@verifier-1 please verify".to_owned(),
            None,
            None,
            10_300,
        )?;
        store.fleet_swarm_update_member(
            &run.identity,
            "verifier-1",
            kiln_fleet_core::SwarmMemberState::Waiting {
                since_seq: post.seq.saturating_sub(1),
            },
            0,
            10_400,
        )?;
        // Pause author-1 on quota exhaustion with checkpoint + board cursor.
        store.fleet_swarm_update_member(
            &run.identity,
            "author-1",
            kiln_fleet_core::SwarmMemberState::PausedQuota {
                checkpoint_commit: Some(checkpoint),
                board_cursor: post.seq,
                reason: "429 quota exhausted".to_owned(),
                paused_ms: 10_500,
            },
            0,
            10_500,
        )?;
        run.identity
    };

    dispatcher.tick(12_000)?;

    let updated = service
        .store
        .open_coordinator()?
        .fleet_swarm(&swarm_id)?
        .ok_or("missing swarm run")?;
    let verifier = updated
        .members
        .get("verifier-1")
        .ok_or("missing verifier-1")?;
    assert_eq!(
        verifier.state,
        kiln_fleet_core::SwarmMemberState::Working,
        "watchdog must wake waiting member with unread @mentions"
    );

    let author = updated
        .members
        .get("author-1")
        .ok_or("missing author-1")?;
    assert_eq!(author.model, "claude-sonnet-4-6");
    assert_eq!(author.failover_count, 1);
    assert_eq!(author.state, kiln_fleet_core::SwarmMemberState::Working);
    assert_eq!(author.attempt_lineage, vec![attempt_id]);
    assert_eq!(dispatcher.swarm_failover_count(), 1);
    assert!(
        updated
            .board
            .posts
            .iter()
            .any(|post| post.kind == kiln_fleet_core::BoardPostKind::Failover),
        "failover must append an auditable Failover board post"
    );
    Ok(())
}

#[test]
// r[verify kiln.fleet.cycle.autonomous_control]
fn reconcile_driver_is_config_gated_between_subprocess_and_dry_run() -> Result<(), String> {
    let dir_off = tempfile::tempdir().map_err(|error| error.to_string())?;
    let service_off = build_test_service(dir_off.path(), false)?;
    let dispatcher_off = super::super::Dispatcher::new(std::sync::Arc::clone(&service_off))?;
    assert_eq!(
        dispatcher_off.reconcile_driver_mode(),
        super::super::ReconcileDriverMode::DryRun
    );

    let dir_on = tempfile::tempdir().map_err(|error| error.to_string())?;
    let service_on = build_test_service(dir_on.path(), true)?;
    let mut dispatcher_on = super::super::Dispatcher::new(std::sync::Arc::clone(&service_on))?;
    assert_eq!(
        dispatcher_on.reconcile_driver_mode(),
        super::super::ReconcileDriverMode::Subprocess,
        "autonomous_reconcile=true with reconcile_dry_run=false must wire real SubprocessDeployDriver"
    );

    dispatcher_on.set_reconcile_dry_run(true);
    assert_eq!(
        dispatcher_on.reconcile_driver_mode(),
        super::super::ReconcileDriverMode::DryRun,
        "explicit reconcile_dry_run=true must gate back to DryRunDeployDriver"
    );

    dispatcher_on.set_reconcile_dry_run(false);
    assert_eq!(
        dispatcher_on.reconcile_driver_mode(),
        super::super::ReconcileDriverMode::Subprocess
    );
    Ok(())
}

#[test]
// r[verify kiln.fleet.cycle.autonomous_control]
fn empty_permitted_paths_is_deferred_without_claiming_or_burning_attempts() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let service = build_test_service(dir.path(), false)?;
    let mut dispatcher = super::super::Dispatcher::new(std::sync::Arc::clone(&service))?;
    dispatcher.set_pressure_sampling_enabled(false);
    let herdr = build_herdr_client(dir.path())?;
    let occupancy = empty_occupancy();

    let mut work = make_work("onixresearch/alpha", "cairn-auto-imported", "crates/a", 200, 1, 'a')?;
    work.permitted_paths.clear();
    let work_id = work.identity().map_err(|error| error.message)?;
    {
        let mut store = service.store.open_coordinator()?;
        store.admit(&work, None)?;
    }

    let mut deferred = super::super::cycle::DeferredQueue::new();
    let ctx = super::super::effects::EffectContext {
        now_ms: 20_000,
        occupancy: &occupancy,
        foreign: Some(&[]),
    };
    let claimed = dispatcher.claim_next(&herdr, &ctx, &mut deferred)?;
    assert!(
        !claimed,
        "work with empty permitted_paths must not be claimed or abandoned"
    );
    let deferred_items = deferred.into_vec();
    assert!(
        deferred_items.iter().any(|item| {
            item.work.as_deref() == Some(work_id.as_str()) && item.reason.contains("permitted_paths")
        }),
        "expected explicit permitted_paths deferral, got {deferred_items:?}"
    );
    let mut store = service.store.open_coordinator()?;
    let attempts = store.attempts()?;
    assert!(
        attempts.attempts().next().is_none(),
        "empty permitted_paths work must burn zero attempts"
    );
    Ok(())
}
