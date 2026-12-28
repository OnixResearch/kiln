//! I/O reconciliation shell driving live speculative planning, watchdog evaluation, and canary gating.

use super::tickets::SpeculativeWorkAdmissionBridge;
use super::watchdog::execute_watchdog_rollout_actions;
use super::{
    ActiveCanaryRollout, AutonomousRolloutState, RolloutTickInput, RolloutTickReport,
    SpeculativeAdmissionMode,
};

/// Default repository identifier when none is explicitly provided in a tick input.
const DEFAULT_AUTONOMOUS_ROLLOUT_REPO: &str = "onixcomputer/onix-core";

impl super::super::Dispatcher {
    /// Enable or disable the bounded autonomous rollout reconciliation step
    /// during [`Self::tick`]. Disabled by default for backwards compatibility.
    pub fn set_autonomous_rollout_enabled(&mut self, is_enabled: bool) {
        self.rollout_state.enabled = is_enabled;
    }

    /// Configure [`SpeculativeWorkAdmissionBridge`]'s admission mode
    /// (`DryRunPlanOnly` default vs explicit opt-in `AdmitToFleetWork`).
    pub fn set_speculative_admission_mode(&mut self, mode: SpeculativeAdmissionMode) {
        self.rollout_state.admission_mode = mode;
    }

    /// Currently configured [`SpeculativeAdmissionMode`].
    #[must_use]
    pub const fn speculative_admission_mode(&self) -> SpeculativeAdmissionMode {
        self.rollout_state.admission_mode
    }

    /// Configure an optional local VCS checkout directory watched read-only on
    /// each enabled [`Self::tick`] for new commit revisions.
    pub fn set_watched_checkout(&mut self, checkout: Option<std::path::PathBuf>) {
        self.rollout_state.watched_checkout = checkout;
    }

    /// Currently configured read-only watched VCS checkout path, if any.
    #[must_use]
    pub fn watched_checkout(&self) -> Option<&std::path::Path> {
        self.rollout_state.watched_checkout.as_deref()
    }

    /// Queue one [`RolloutTickInput`] to be consumed on the next enabled
    /// [`Self::tick`].
    pub fn queue_rollout_tick_input(&mut self, input: RolloutTickInput) {
        self.rollout_state.pending_input = Some(input);
    }

    /// Attach an active canary [`kiln_fleet_core::canary_rollout::RolloutPlan`]
    /// so drained watchdog probes drive real `AutoRollback` and
    /// `AdvanceNextWave` state-machine transitions during [`Self::tick`].
    ///
    /// # Errors
    /// Returns a diagnostic if the rollout plan is invalid or cannot enter its
    /// initial wave.
    pub fn attach_active_canary_rollout(
        &mut self,
        plan: kiln_fleet_core::canary_rollout::RolloutPlan,
        fence_epoch: u64,
    ) -> Result<(), String> {
        let mut machine = kiln_fleet_core::canary_rollout::CanaryRolloutMachine::new(plan)
            .map_err(|err| err.to_string())?;
        let mut emitted = machine
            .handle_event(kiln_fleet_core::canary_rollout::RolloutEvent::Start {
                event_fence: fence_epoch,
            })
            .map_err(|err| err.to_string())?;
        let fence_cmds = machine
            .handle_event(
                kiln_fleet_core::canary_rollout::RolloutEvent::FenceAcquired {
                    event_fence: fence_epoch,
                },
            )
            .map_err(|err| err.to_string())?;
        emitted.extend(fence_cmds);
        // Mark wave 0 hosts deployed so incoming watchdog probes immediately gate wave 0.
        if let Some(wave0) = machine.plan.waves.first().cloned() {
            for target in &wave0.hosts {
                let cmds = machine
                    .handle_event(
                        kiln_fleet_core::canary_rollout::RolloutEvent::HostDeploySucceeded {
                            event_fence: fence_epoch,
                            wave_idx: 0,
                            host: target.host.clone(),
                        },
                    )
                    .map_err(|err| err.to_string())?;
                emitted.extend(cmds);
            }
        }
        self.rollout_state.active_canary_rollout = Some(ActiveCanaryRollout {
            machine,
            fence_epoch,
            emitted_commands: emitted,
        });
        Ok(())
    }

    /// Inspect bounded autonomous rollout state and telemetry.
    #[must_use]
    pub const fn rollout_state(&self) -> &AutonomousRolloutState {
        &self.rollout_state
    }

    /// Most recently planned speculative commit revision, if any.
    #[must_use]
    pub fn last_speculative_rev(&self) -> Option<&str> {
        self.rollout_state.last_speculative_rev.as_deref()
    }

    /// Observe `checkout`'s current VCS head revision read-only (Git symbolic
    /// ref, Git worktree `gitdir:` pointer, detached `HEAD`, colocated `jj`/Git,
    /// or pure `jj` op head) and feed the validated revision into one bounded
    /// autonomous speculative-build reconciliation pass.
    ///
    /// # Errors
    /// Fails closed without advancing [`AutonomousRolloutState::last_speculative_rev`]
    /// if VCS observation fails (traversal ref, oversized file, symlink, invalid
    /// revision) or live speculative planning rejects the request.
    pub fn observe_and_tick_checkout(
        &mut self,
        checkout: &std::path::Path,
        now_ms: u64,
    ) -> Result<RolloutTickReport, String> {
        let rev = match super::super::vcs_watch::observe_checkout_head_rev(checkout) {
            Ok(rev) => rev,
            Err(error) => {
                self.rollout_state.ticks_total = self.rollout_state.ticks_total.saturating_add(1);
                self.rollout_state.last_tick_ms = Some(now_ms);
                self.rollout_state.vcs_watch_errors_total =
                    self.rollout_state.vcs_watch_errors_total.saturating_add(1);
                self.service
                    .update_rollout_loop_snapshot(self.rollout_state.snapshot());
                return Err(error.to_string());
            }
        };
        self.rollout_state.record_observed_head(&rev, now_ms);
        let input = RolloutTickInput {
            target_rev: Some(rev),
            ..RolloutTickInput::default()
        };
        run_autonomous_rollout_reconcile(&self.service, &mut self.rollout_state, &input, now_ms)
    }

    /// Execute one bounded autonomous speculative-build & watchdog-probe
    /// reconciliation step against the live [`crate::api::Service`] fleet
    /// snapshot.
    ///
    /// # Errors
    /// Returns a diagnostic if live speculative or canary planning fails closed
    /// (without advancing `last_speculative_rev`).
    pub fn autonomous_rollout_reconcile(
        &mut self,
        input: &RolloutTickInput,
        now_ms: u64,
    ) -> Result<RolloutTickReport, String> {
        run_autonomous_rollout_reconcile(&self.service, &mut self.rollout_state, input, now_ms)
    }

    /// Config-gated autonomous rollout step invoked inside [`Self::tick`].
    ///
    /// No-op unless [`AutonomousRolloutState::enabled`] is `true`.
    pub(in super::super) fn autonomous_rollout_step(
        &mut self,
        now_ms: u64,
        is_autonomous_reconcile: bool,
    ) {
        run_autonomous_rollout_step(
            &self.service,
            &mut self.rollout_state,
            &mut self.store,
            now_ms,
            is_autonomous_reconcile,
        );
    }
}

pub(in super::super) fn run_autonomous_rollout_step(
    service: &crate::api::Service,
    state: &mut AutonomousRolloutState,
    store: &mut kiln_implementer::Implementer,
    now_ms: u64,
    is_autonomous_reconcile: bool,
) {
    if !state.enabled {
        return;
    }
    let drained_probes = service.drain_ingested_watchdog_probes();
    let base_input = if let Some(queued) = state.pending_input.take() {
        Some(queued)
    } else if let Some(checkout) = state.watched_checkout.clone() {
        match super::super::vcs_watch::observe_checkout_head_rev(&checkout) {
            Ok(rev) => {
                state.record_observed_head(&rev, now_ms);
                Some(RolloutTickInput {
                    target_rev: Some(rev),
                    ..RolloutTickInput::default()
                })
            }
            Err(error) => {
                state.vcs_watch_errors_total = state.vcs_watch_errors_total.saturating_add(1);
                crate::log::warn(
                    "dispatch.autonomous_rollout_vcs_watch_failed",
                    serde_json::json!({
                        "observed_ms": now_ms,
                        "checkout": checkout.display().to_string(),
                        "error": error.to_string(),
                    }),
                );
                None
            }
        }
    } else if is_autonomous_reconcile {
        detect_latest_target_rev(store).map(|detected_rev| RolloutTickInput {
            target_rev: Some(detected_rev),
            ..RolloutTickInput::default()
        })
    } else {
        None
    };
    if base_input.is_none() && drained_probes.is_empty() {
        state.ticks_total = state.ticks_total.saturating_add(1);
        state.last_tick_ms = Some(now_ms);
        service.update_rollout_loop_snapshot(state.snapshot());
        return;
    }
    let input = base_input.unwrap_or_default();
    match run_autonomous_rollout_reconcile_with_drained(
        service,
        state,
        &input,
        &drained_probes,
        now_ms,
    ) {
        Ok(report) => {
            if !report.watchdog_actions.is_empty() {
                execute_watchdog_rollout_actions(
                    service,
                    state,
                    &report,
                    &drained_probes,
                    &input,
                    now_ms,
                    is_autonomous_reconcile,
                );
                service.update_rollout_loop_snapshot(state.snapshot());
            }
        }
        Err(error) => {
            crate::log::warn(
                "dispatch.autonomous_rollout_failed",
                serde_json::json!({ "observed_ms": now_ms, "error": error }),
            );
        }
    }
}

fn detect_latest_target_rev(store: &mut kiln_implementer::Implementer) -> Option<String> {
    let state = store.fleet_state().ok()?;
    state
        .machine_specs
        .values()
        .filter(|spec| !spec.target_rev.trim().is_empty())
        .max_by(|a, b| {
            a.updated_ms
                .cmp(&b.updated_ms)
                .then_with(|| a.machine.cmp(&b.machine))
        })
        .map(|spec| spec.target_rev.clone())
}

pub(super) fn coordinator_principal(
    machine: &str,
) -> kiln_fleet_core::multi_user::PrincipalIdentity {
    kiln_fleet_core::multi_user::PrincipalIdentity {
        machine: machine.to_owned(),
        user_login: None,
        token_id: None,
        role: kiln_fleet_core::tokens::TokenRole::Admin,
        allowed_repos: vec!["*".to_owned()],
    }
}

pub(super) fn route_live_json_post(
    service: &crate::api::Service,
    principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    path: &str,
    payload: &serde_json::Value,
    now_ms: u64,
) -> Result<serde_json::Value, String> {
    let body = serde_json::to_vec(payload)
        .map_err(|error| format!("failed to serialize {path} payload: {error}"))?;
    let request = crate::http::Request::new("POST".to_owned(), path.to_owned(), None, body);
    let response = service.route_with_principal(principal, &request, now_ms);
    if response.status != 200 {
        return Err(format!(
            "{path} rejected with HTTP {}: {}",
            response.status, response.body
        ));
    }
    Ok(response.body)
}

fn build_live_speculative_payload(rev: &str, input: &RolloutTickInput) -> serde_json::Value {
    let repo = input
        .repo
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_AUTONOMOUS_ROLLOUT_REPO);
    let change_id = input
        .change_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(rev);
    let mut payload = if input.affected_hosts.is_empty() {
        let mut obj = serde_json::json!({
            "commit_rev": rev,
            "repo": repo,
            "change_id": change_id,
            "use_live_fleet": true,
            "cached_closures": input.cached_closures,
        });
        if !input.target_arches.is_empty()
            && let Some(map) = obj.as_object_mut()
        {
            map.insert("arches".to_owned(), serde_json::json!(input.target_arches));
        }
        obj
    } else {
        let mut obj = serde_json::json!({
            "commit": {
                "repo": repo,
                "change_id": change_id,
                "commit_sha": rev,
                "affected_hosts": input.affected_hosts,
            },
            "use_live_fleet": true,
            "cached_closures": input.cached_closures,
        });
        if !input.target_arches.is_empty()
            && let Some(map) = obj.as_object_mut()
        {
            map.insert("arches".to_owned(), serde_json::json!(input.target_arches));
        }
        obj
    };
    if let Some(cas_target) = &input.default_cas_publish_target
        && let Some(map) = payload.as_object_mut()
    {
        map.insert(
            "default_cas_publish_target".to_owned(),
            serde_json::json!(cas_target),
        );
    }
    payload
}

fn decode_speculative_plan_response(
    response: &serde_json::Value,
) -> Result<
    (
        kiln_fleet_core::speculative_build::SpeculativeBuildPlan,
        Option<serde_json::Value>,
    ),
    String,
> {
    let repo = response
        .get("repo")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "live speculative-plan response missing `repo`".to_owned())?
        .to_owned();
    let change_id = response
        .get("change_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "live speculative-plan response missing `change_id`".to_owned())?
        .to_owned();
    let commit_sha = response
        .get("commit_sha")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "live speculative-plan response missing `commit_sha`".to_owned())
        .and_then(|raw| {
            kiln_fleet_core::GitRevision::parse(raw)
                .map_err(|err| format!("invalid live speculative-plan `commit_sha`: {err}"))
        })?;
    let jobs: Vec<kiln_fleet_core::speculative_build::SpeculativeBuildJob> =
        serde_json::from_value(
            response
                .get("jobs")
                .cloned()
                .unwrap_or_else(|| serde_json::json!([])),
        )
        .map_err(|error| format!("invalid speculative-plan jobs payload: {error}"))?;
    let skipped: Vec<kiln_fleet_core::speculative_build::SkippedHostBuild> =
        serde_json::from_value(
            response
                .get("skipped")
                .cloned()
                .unwrap_or_else(|| serde_json::json!([])),
        )
        .map_err(|error| format!("invalid speculative-plan skipped payload: {error}"))?;
    let live_fleet = response.get("live_fleet").cloned();
    Ok((
        kiln_fleet_core::speculative_build::SpeculativeBuildPlan {
            repo,
            change_id,
            commit_sha,
            jobs,
            skipped,
        },
        live_fleet,
    ))
}

fn run_autonomous_rollout_reconcile(
    service: &crate::api::Service,
    state: &mut AutonomousRolloutState,
    input: &RolloutTickInput,
    now_ms: u64,
) -> Result<RolloutTickReport, String> {
    run_autonomous_rollout_reconcile_with_drained(service, state, input, &[], now_ms)
}

fn run_autonomous_rollout_reconcile_with_drained(
    service: &crate::api::Service,
    state: &mut AutonomousRolloutState,
    input: &RolloutTickInput,
    drained_probes: &[crate::gateway::core::IngestedWatchdogProbe],
    now_ms: u64,
) -> Result<RolloutTickReport, String> {
    state.ticks_total = state.ticks_total.saturating_add(1);
    state.last_tick_ms = Some(now_ms);
    if !drained_probes.is_empty() {
        state.watchdog_probes_drained_total = state
            .watchdog_probes_drained_total
            .saturating_add(u64::try_from(drained_probes.len()).unwrap_or(u64::MAX));
    }
    let result =
        run_autonomous_rollout_reconcile_inner(service, state, input, drained_probes, now_ms);
    service.update_rollout_loop_snapshot(state.snapshot());
    result
}

fn run_autonomous_rollout_reconcile_inner(
    service: &crate::api::Service,
    state: &mut AutonomousRolloutState,
    input: &RolloutTickInput,
    drained_probes: &[crate::gateway::core::IngestedWatchdogProbe],
    now_ms: u64,
) -> Result<RolloutTickReport, String> {
    let principal = coordinator_principal(&service.config.machine);
    let mut report = RolloutTickReport {
        observed_ms: now_ms,
        ..RolloutTickReport::default()
    };

    // 1. Idempotent per-revision speculative build planning over live hydrated builders,
    //    bridged into per-(repo, commit_sha, arch) deduplicated Fleet work tickets.
    if let Some(rev) = input
        .target_rev
        .as_deref()
        .map(str::trim)
        .filter(|rev| !rev.is_empty())
    {
        state.record_observed_head(rev, now_ms);
        let bridge = SpeculativeWorkAdmissionBridge::new(state.admission_mode);
        let effective_repo = input
            .repo
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_AUTONOMOUS_ROLLOUT_REPO);
        report.target_rev = Some(rev.to_owned());
        if state.last_speculative_rev.as_deref() == Some(rev) {
            report.speculative_skipped_duplicate = true;
            state.speculative_dedup_skips_total =
                state.speculative_dedup_skips_total.saturating_add(1);
            report.speculative_work_tickets = bridge.record_duplicate_rev_tickets(
                state,
                effective_repo,
                rev,
                &input.target_arches,
            );
        } else {
            let payload = build_live_speculative_payload(rev, input);
            let body = route_live_json_post(
                service,
                &principal,
                "/v1/fleet/speculative-plan",
                &payload,
                now_ms,
            )?;
            let (plan, live_fleet) = decode_speculative_plan_response(&body)?;
            let work_tickets = bridge.process_plan(service, &principal, state, &plan, now_ms);
            let has_admission_error = work_tickets
                .iter()
                .any(|ticket| ticket.admission_error.is_some());
            // Only advance `last_speculative_rev` after all tickets in `process_plan`
            // succeeded without admission errors so transient failures retry on the next tick.
            if !has_admission_error {
                state.last_speculative_rev = Some(rev.to_owned());
            }
            state.speculative_plans_total = state.speculative_plans_total.saturating_add(1);
            crate::log::info(
                "dispatch.autonomous_speculative_plan",
                serde_json::json!({
                    "observed_ms": now_ms,
                    "commit_sha": plan.commit_sha,
                    "job_count": plan.jobs.len(),
                    "skipped_count": plan.skipped.len(),
                    "work_ticket_count": work_tickets.len(),
                    "admission_mode": bridge.mode(),
                }),
            );
            report.speculative_plan = Some(plan);
            report.speculative_live_fleet = live_fleet;
            report.speculative_work_tickets = work_tickets;
        }
    }

    // 2. Fail-closed `onix-watchdog` health-gate evaluation on live-ingested
    //    probes drained from `Service` plus any explicitly queued probes.
    let fallback_policy = input.watchdog_policy.clone().unwrap_or_default();
    for ingested in drained_probes {
        let effective_policy = ingested.policy.as_ref().unwrap_or(&fallback_policy);
        let evaluation = kiln_fleet_core::canary_rollout::evaluate_watchdog_health_gate(
            &ingested.probe,
            effective_policy,
        );
        crate::log::info(
            "dispatch.autonomous_watchdog_probe_evaluated",
            serde_json::json!({
                "observed_ms": now_ms,
                "ingested_at_ms": ingested.ingested_at_ms,
                "host": evaluation.host,
                "outcome": evaluation.outcome,
                "action": evaluation.action,
            }),
        );
        report
            .watchdog_actions
            .push((evaluation.host.clone(), evaluation.action));
        state.record_watchdog_evaluation(evaluation.clone(), now_ms);
        report.watchdog_evaluations.push(evaluation);
    }
    for probe in &input.watchdog_probes {
        let evaluation =
            kiln_fleet_core::canary_rollout::evaluate_watchdog_health_gate(probe, &fallback_policy);
        report
            .watchdog_actions
            .push((evaluation.host.clone(), evaluation.action));
        state.record_watchdog_evaluation(evaluation.clone(), now_ms);
        report.watchdog_evaluations.push(evaluation);
    }

    // 3. Optional live-gated canary promotion evaluation reusing Wave 30 live host hydration.
    if let Some(canary_plan) = &input.canary_plan {
        let mut combined_probes: Vec<kiln_fleet_core::canary_rollout::WatchdogHealthProbe> =
            Vec::with_capacity(
                drained_probes
                    .len()
                    .saturating_add(input.watchdog_probes.len()),
            );
        combined_probes.extend(drained_probes.iter().map(|entry| entry.probe.clone()));
        combined_probes.extend(input.watchdog_probes.iter().cloned());
        let mut payload = serde_json::json!({
            "use_live_fleet": true,
            "plan": canary_plan,
            "events": input.canary_events,
            "watchdog_probes": combined_probes,
        });
        if let Some(policy_override) = &input.watchdog_policy
            && let Some(map) = payload.as_object_mut()
        {
            map.insert(
                "watchdog_policy".to_owned(),
                serde_json::json!(policy_override),
            );
        }
        let body = route_live_json_post(
            service,
            &principal,
            "/v1/fleet/canary-plan",
            &payload,
            now_ms,
        )?;
        report.canary_evaluation = Some(body);
    }

    Ok(report)
}
