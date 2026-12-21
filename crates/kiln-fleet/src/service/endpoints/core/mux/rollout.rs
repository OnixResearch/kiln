//! Fleet rollout planning and live `onix-watchdog` probe ingestion endpoints:
//! `POST /v1/fleet/speculative-plan`, `POST /v1/fleet/canary-plan`,
//! `POST /v1/fleet/watchdog-probe`, and `GET /v1/fleet/watchdog-probes`.
//!
//! All routes pass through standard `/v1/*` peer/token authentication and RBAC
//! preflight (`ReadFleet` for planners and `GET /v1/fleet/watchdog-probes`;
//! peer-write / `AdminControl` token tier for `POST /v1/fleet/watchdog-probe`).

const DEFAULT_LIVE_BUILDER_MAX_SLOTS: u32 = 4;

#[derive(Clone, Debug)]
struct LiveClaimFence {
    claim_id: String,
    scope: String,
    fence: u64,
    holder_machine: String,
    holder_tool: String,
    expires_ms: u64,
}

#[derive(Clone, Debug)]
struct LiveMachineHealth {
    known_in_fleet: bool,
    online: bool,
    paused: bool,
    draining: bool,
    tainted: bool,
    fenced: bool,
    active_claims: Vec<LiveClaimFence>,
    blocking_reasons: Vec<String>,
}

impl crate::gateway::core::Service {
    /// Immediately evaluate and store an `onix-watchdog` health probe in the
    /// bounded per-host inbox and pending dispatcher drain queue.
    #[must_use]
    pub fn record_watchdog_probe(
        &self,
        probe: kiln_fleet_core::canary_rollout::WatchdogHealthProbe,
        policy: Option<kiln_fleet_core::canary_rollout::WatchdogGatePolicy>,
        now_ms: u64,
    ) -> kiln_fleet_core::canary_rollout::WatchdogGateEvaluation {
        match self.watchdog_probes.lock() {
            Ok(mut inbox) => inbox.record(probe, policy, now_ms),
            Err(poisoned) => poisoned.into_inner().record(probe, policy, now_ms),
        }
    }

    /// Drain all newly ingested `onix-watchdog` health probes queued since the
    /// last drain, leaving the latest per-host snapshot intact for inspection.
    #[must_use]
    pub fn drain_watchdog_probes(
        &self,
    ) -> Vec<kiln_fleet_core::canary_rollout::WatchdogHealthProbe> {
        self.drain_ingested_watchdog_probes()
            .into_iter()
            .map(|entry| entry.probe)
            .collect()
    }

    fn with_watchdog_inbox<R>(
        &self,
        f: impl FnOnce(&mut crate::gateway::core::WatchdogProbeInbox) -> R,
    ) -> R {
        match self.watchdog_probes.lock() {
            Ok(mut inbox) => f(&mut inbox),
            Err(poisoned) => f(&mut poisoned.into_inner()),
        }
    }

    /// Drain newly ingested `onix-watchdog` probe entries (preserving any
    /// per-probe policy envelope) for `Dispatcher::autonomous_rollout_step`.
    #[must_use]
    pub(crate) fn drain_ingested_watchdog_probes(
        &self,
    ) -> Vec<crate::gateway::core::IngestedWatchdogProbe> {
        self.with_watchdog_inbox(crate::gateway::core::WatchdogProbeInbox::drain_entries)
    }

    /// Snapshot the latest stored `(probe, ingested_at_ms, evaluation)` per
    /// host, bounded at [`crate::gateway::core::MAX_INGESTED_WATCHDOG_PROBES`].
    #[must_use]
    pub fn latest_watchdog_probes(
        &self,
    ) -> Vec<(
        kiln_fleet_core::canary_rollout::WatchdogHealthProbe,
        u64,
        kiln_fleet_core::canary_rollout::WatchdogGateEvaluation,
    )> {
        self.latest_watchdog_probe_entries()
            .into_iter()
            .map(|entry| (entry.probe, entry.ingested_at_ms, entry.evaluation))
            .collect()
    }

    #[must_use]
    pub(crate) fn latest_watchdog_probe_entries(
        &self,
    ) -> Vec<crate::gateway::core::IngestedWatchdogProbe> {
        self.with_watchdog_inbox(|inbox| inbox.latest_entries())
    }

    /// Publish a fresh bounded autonomous rollout telemetry snapshot from
    /// `Dispatcher` into `Service` without holding locks across I/O.
    pub fn update_rollout_loop_snapshot(
        &self,
        snapshot: crate::gateway::core::RolloutLoopSnapshot,
    ) {
        match self.rollout_loop_snapshot.write() {
            Ok(mut guard) => *guard = snapshot,
            Err(poisoned) => *poisoned.into_inner() = snapshot,
        }
    }

    /// Snapshot the latest autonomous rollout loop telemetry published by
    /// `Dispatcher`.
    #[must_use]
    pub fn rollout_loop_snapshot(&self) -> crate::gateway::core::RolloutLoopSnapshot {
        match self.rollout_loop_snapshot.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Unified autonomous rollout and canary observability endpoint
    /// (`GET /v1/fleet/rollout/status[?since_seq=N]`).
    pub(super) fn rollout_status(
        &self,
        query: Option<&str>,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let since_seq = parse_rollout_status_since_seq(query)?;
        let policy = self.live_policy_snapshot();
        let loop_state = self.rollout_loop_snapshot().with_since_seq(since_seq);
        let probes = self.latest_watchdog_probe_entries();
        let (active_work_count, host_count) = {
            let mut pool = self.open("GET /v1/fleet/rollout/status")?;
            let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
            let ledger = implementer
                .work()
                .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
            let fleet_state = implementer
                .fleet_state()
                .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
            let mut roster: std::collections::BTreeSet<String> = self
                .config
                .machines()
                .iter()
                .map(|machine| (*machine).to_owned())
                .collect();
            roster.extend(fleet_state.machine_statuses.keys().cloned());
            roster.extend(fleet_state.machine_specs.keys().cloned());
            (ledger.current().count(), roster.len())
        };
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "schema": crate::service::cmd::decode::rollout_plan::HTTP_ROLLOUT_STATUS_SCHEMA,
                "observed_ms": now_ms,
                "policy": {
                    "generation": policy.generation,
                    "autonomous_rollout_enabled": policy.autonomous_rollout_enabled,
                    "autonomous_rollout_checkout": policy.autonomous_rollout_checkout,
                    "speculative_admission_mode": policy.speculative_admission_mode,
                },
                "loop_state": loop_state,
                "watchdog_inbox": {
                    "count": probes.len(),
                    "max_hosts": crate::gateway::core::MAX_INGESTED_WATCHDOG_PROBES,
                    "probes": probes,
                },
                "fleet_summary": {
                    "active_work_count": active_work_count,
                    "host_count": host_count,
                },
            }),
        ))
    }

    /// Dispatch `POST /v1/fleet/{speculative-plan,canary-plan}` and
    /// `GET /v1/fleet/watchdog-probes` ahead of `dispatch_v1` (whose match
    /// arms map 1:1 to `FLEET_RPC_REGISTRY`).
    ///
    /// `POST /v1/fleet/watchdog-probe` is dispatched inside `dispatch_v1`
    /// through `d_watchdog_probe` so it is statically enforced as
    /// leader-fenced by `authority_coverage`.
    ///
    /// Returns `None` for any path that is not a fleet rollout planner or
    /// watchdog-probes read route.
    pub(super) fn dispatch_rollout_plan(
        &self,
        method: &str,
        rest: &str,
        c: &super::DispatchCtx<'_>,
    ) -> Option<crate::http::Response> {
        let segments: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
        match segments.as_slice() {
            ["fleet", route @ ("speculative-plan" | "canary-plan")] => {
                if method != "POST" {
                    return Some(crate::http::Response::error(
                        405,
                        "fleet_method",
                        "method not allowed on this route",
                    ));
                }
                if c.request.query.is_some() {
                    return Some(crate::http::Response::error(
                        400,
                        "fleet_query",
                        format!("POST /v1/fleet/{route} does not accept query parameters"),
                    ));
                }
                let body = &c.request.body;
                let now_ms = c.now_ms;
                let response = match *route {
                    "speculative-plan" => Self::handle_rollout_plan_http(
                        || {
                            crate::service::cmd::decode::rollout_plan::parse_speculative_plan_body(
                                body,
                            )
                        },
                        |input| input.use_live_fleet,
                        |input| self.hydrate_live_speculative_fleet(input, now_ms),
                        |input, live_fleet| {
                            crate::service::cmd::decode::rollout_plan::evaluate_speculative_plan_parsed(
                                &input,
                                crate::service::cmd::decode::rollout_plan::HTTP_SPECULATIVE_SCHEMA,
                                live_fleet,
                            )
                        },
                    ),
                    _ => Self::handle_rollout_plan_http(
                        || crate::service::cmd::decode::rollout_plan::parse_canary_plan_body(body),
                        |input| input.use_live_fleet,
                        |input| self.hydrate_live_canary_fleet(&input.plan, now_ms),
                        |input, live_fleet| {
                            crate::service::cmd::decode::rollout_plan::evaluate_canary_plan_parsed(
                                input,
                                crate::service::cmd::decode::rollout_plan::HTTP_CANARY_SCHEMA,
                                live_fleet,
                            )
                        },
                    ),
                };
                Some(response)
            }
            ["fleet", "watchdog-probes"] => {
                if method != "GET" {
                    return Some(crate::http::Response::error(
                        405,
                        "fleet_method",
                        "method not allowed on this route",
                    ));
                }
                if c.request.query.is_some() {
                    return Some(crate::http::Response::error(
                        400,
                        "fleet_query",
                        "GET /v1/fleet/watchdog-probes does not accept query parameters",
                    ));
                }
                Some(self.handle_watchdog_probes_http(c.now_ms))
            }
            _ => None,
        }
    }

    pub(super) fn handle_watchdog_probe_http(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let input = match crate::service::cmd::decode::rollout_plan::parse_watchdog_probe_body(body)
        {
            Ok(parsed) => parsed,
            Err(error) => return Ok(crate::http::Response::new(error.status, error.body)),
        };
        let is_operator = principal.is_admin()
            || (principal.token_id.is_none()
                && self.config.is_operator(principal.machine.as_str()));
        if !is_operator && input.probe.host != principal.machine {
            crate::log::warn(
                "api.watchdog_probe_host_spoof_denied",
                serde_json::json!({
                    "principal_machine": principal.machine,
                    "probe_host": input.probe.host,
                }),
            );
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_watchdog_probe_forbidden",
                format!(
                    "peer `{}` may only report watchdog probes for its own host (got `{}`)",
                    principal.machine, input.probe.host
                ),
            ));
        }
        if !is_operator && input.policy.is_some() {
            crate::log::warn(
                "api.watchdog_probe_policy_override_denied",
                serde_json::json!({
                    "principal_machine": principal.machine,
                    "probe_host": input.probe.host,
                }),
            );
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_watchdog_probe_policy_forbidden",
                "non-operator peers may not override watchdog gate policy thresholds",
            ));
        }
        let host = input.probe.host.clone();
        let evaluation = self.record_watchdog_probe(input.probe, input.policy, now_ms);
        crate::log::info(
            "api.watchdog_probe_ingested",
            serde_json::json!({
                "host": host,
                "ingested_at_ms": now_ms,
                "outcome": evaluation.outcome,
                "action": evaluation.action,
            }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "schema": crate::service::cmd::decode::rollout_plan::HTTP_WATCHDOG_PROBE_SCHEMA,
                "stored": true,
                "host": evaluation.host,
                "ingested_at_ms": now_ms,
                "evaluation": evaluation,
            }),
        ))
    }

    fn handle_watchdog_probes_http(&self, now_ms: u64) -> crate::http::Response {
        let entries = self.latest_watchdog_probe_entries();
        crate::http::Response::new(
            200,
            serde_json::json!({
                "schema": crate::service::cmd::decode::rollout_plan::HTTP_WATCHDOG_PROBES_SCHEMA,
                "observed_ms": now_ms,
                "max_hosts": crate::gateway::core::MAX_INGESTED_WATCHDOG_PROBES,
                "count": entries.len(),
                "probes": entries,
            }),
        )
    }

    fn handle_rollout_plan_http<Input, Ctx>(
        parse: impl FnOnce() -> Result<
            Input,
            crate::service::cmd::decode::rollout_plan::RolloutPlanEvalError,
        >,
        use_live: impl FnOnce(&Input) -> bool,
        hydrate: impl FnOnce(&Input) -> Result<Ctx, crate::gateway::core::ReplyErr>,
        evaluate: impl FnOnce(
            Input,
            Option<Ctx>,
        ) -> Result<
            serde_json::Value,
            crate::service::cmd::decode::rollout_plan::RolloutPlanEvalError,
        >,
    ) -> crate::http::Response {
        let input = match parse() {
            Ok(parsed) => parsed,
            Err(error) => return crate::http::Response::new(error.status, error.body),
        };
        let live_fleet = if use_live(&input) {
            match hydrate(&input) {
                Ok(ctx) => Some(ctx),
                Err(reply) => return reply.into_response(),
            }
        } else {
            None
        };
        match evaluate(input, live_fleet) {
            Ok(payload) => crate::http::Response::new(200, payload),
            Err(error) => crate::http::Response::new(error.status, error.body),
        }
    }

    fn hydrate_live_speculative_fleet(
        &self,
        input: &crate::service::cmd::decode::rollout_plan::SpeculativePlanInput,
        now_ms: u64,
    ) -> Result<
        crate::service::cmd::decode::rollout_plan::LiveSpeculativeFleetContext,
        crate::gateway::core::ReplyErr,
    > {
        let mut pool = self.open("POST /v1/fleet/speculative-plan")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let fleet_state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let views = implementer
            .fleet_attempt_views(now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let head_rv = implementer
            .fleet_head_rv()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;

        let herdr = self.herdr_client();
        let controls = self.controls.snapshot();
        let observations = self.machine_observations.lock().ok();
        let core = self.core_observations.lock().ok();
        let max_obs_age_ms = self
            .config
            .policy
            .tick_ms
            .saturating_mul(crate::gateway::core::MACHINE_STALE_TICKS);

        let claims_by_machine = collect_machine_claims(&fleet_state, now_ms);
        let active_sessions_by_machine = collect_active_session_counts(&views, &fleet_state);
        let iroh_by_machine = reverse_iroh_peer_map(&self.config.iroh_peers);
        let configured_machines = self.config.machines();

        let mut roster: std::collections::BTreeSet<String> = configured_machines
            .iter()
            .map(|m| (*m).to_owned())
            .collect();
        roster.extend(fleet_state.machine_statuses.keys().cloned());
        roster.extend(fleet_state.machine_specs.keys().cloned());
        if let Some(overrides) = input.builders.as_deref() {
            for node in overrides {
                roster.insert(node.machine.clone());
            }
        }

        let mut builders = Vec::with_capacity(roster.len());
        let mut summary_rows = Vec::with_capacity(roster.len());

        for machine in roster {
            let override_node = input
                .builders
                .as_deref()
                .and_then(|list| list.iter().find(|node| node.machine == machine));
            let health = assess_live_machine_health(
                &machine,
                &configured_machines,
                &fleet_state,
                &controls,
                observations.as_deref(),
                core.as_deref(),
                &claims_by_machine,
                max_obs_age_ms,
                now_ms,
            );
            let arch = infer_machine_arch(
                &machine,
                &self.config.machine,
                override_node,
                &fleet_state,
                &input.commit,
            );
            let inventory_machine = herdr
                .as_ref()
                .and_then(|client| client.inventory().machine(&machine));
            let herdr_max_slots = inventory_machine.map_or(0u32, |entry| {
                entry
                    .agents
                    .iter()
                    .map(|agent| agent.slots)
                    .fold(0u32, u32::saturating_add)
            });
            let max_slots = override_node.map_or_else(
                || {
                    if herdr_max_slots > 0 {
                        herdr_max_slots
                    } else {
                        DEFAULT_LIVE_BUILDER_MAX_SLOTS
                    }
                },
                |node| node.max_slots,
            );
            let obs_active_slots = observations
                .as_deref()
                .and_then(|rows| rows.get(&machine))
                .and_then(|row| match row.load.as_ref() {
                    Some(kiln_adapter_herdr::MachineLoad::Available(counts)) => {
                        Some(counts.values().copied().fold(0u32, u32::saturating_add))
                    }
                    Some(kiln_adapter_herdr::MachineLoad::Unavailable(_)) | None => None,
                });
            let live_active_slots = obs_active_slots.unwrap_or_else(|| {
                active_sessions_by_machine
                    .get(&machine)
                    .copied()
                    .unwrap_or(0)
            });
            let active_slots = override_node.map_or(live_active_slots, |node| {
                node.active_slots.max(live_active_slots)
            });
            let iroh_endpoint_id = if let Some(ep) = iroh_by_machine.get(&machine) {
                ep.clone()
            } else if let Some(node) = override_node
                && !node.iroh_endpoint_id.is_empty()
            {
                node.iroh_endpoint_id.clone()
            } else if self.config.transport_policy.allows_tailscale()
                && configured_machines.contains(machine.as_str())
            {
                format!("tailscale-peer://{machine}")
            } else {
                String::new()
            };

            let effective_healthy = health.online && override_node.is_none_or(|node| node.healthy);
            let effective_paused = health.paused
                || health.draining
                || health.tainted
                || health.fenced
                || override_node.is_some_and(|node| node.paused);

            let claim_summaries: Vec<serde_json::Value> = health
                .active_claims
                .iter()
                .map(project_claim_fence)
                .collect();
            summary_rows.push(serde_json::json!({
                "machine": machine,
                "arch": arch,
                "healthy": effective_healthy,
                "paused": health.paused,
                "draining": health.draining,
                "tainted": health.tainted,
                "fenced": health.fenced,
                "schedulable": effective_healthy && !effective_paused && !iroh_endpoint_id.is_empty(),
                "active_slots": active_slots,
                "max_slots": max_slots,
                "iroh_endpoint_id": iroh_endpoint_id,
                "active_claims": claim_summaries,
                "blocking_reasons": health.blocking_reasons,
            }));

            builders.push(kiln_fleet_core::speculative_build::BuilderNode {
                machine,
                arch,
                healthy: effective_healthy,
                paused: effective_paused,
                active_slots,
                max_slots,
                iroh_endpoint_id,
            });
        }

        let summary = serde_json::json!({
            "observed_ms": now_ms,
            "head_rv": head_rv,
            "hydrated_builder_count": builders.len(),
            "builders": summary_rows,
        });

        Ok(
            crate::service::cmd::decode::rollout_plan::LiveSpeculativeFleetContext {
                builders,
                summary,
            },
        )
    }

    fn hydrate_live_canary_fleet(
        &self,
        plan: &kiln_fleet_core::canary_rollout::RolloutPlan,
        now_ms: u64,
    ) -> Result<
        crate::service::cmd::decode::rollout_plan::LiveCanaryFleetContext,
        crate::gateway::core::ReplyErr,
    > {
        let mut pool = self.open("POST /v1/fleet/canary-plan")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let fleet_state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let head_rv = implementer
            .fleet_head_rv()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;

        let controls = self.controls.snapshot();
        let observations = self.machine_observations.lock().ok();
        let core = self.core_observations.lock().ok();
        let max_obs_age_ms = self
            .config
            .policy
            .tick_ms
            .saturating_mul(crate::gateway::core::MACHINE_STALE_TICKS);

        let claims_by_machine = collect_machine_claims(&fleet_state, now_ms);
        let configured_machines = self.config.machines();

        let all_hosts = plan.all_hosts();
        let mut hosts = Vec::with_capacity(all_hosts.len());
        let mut host_rows = Vec::with_capacity(all_hosts.len());
        let mut blocked_hosts = Vec::new();

        for host in all_hosts {
            let health = assess_live_machine_health(
                &host,
                &configured_machines,
                &fleet_state,
                &controls,
                observations.as_deref(),
                core.as_deref(),
                &claims_by_machine,
                max_obs_age_ms,
                now_ms,
            );
            let gate_status = kiln_fleet_core::canary_rollout::LiveHostGateStatus {
                host: host.clone(),
                known_in_fleet: health.known_in_fleet,
                online: health.online,
                paused: health.paused,
                draining: health.draining,
                tainted: health.tainted,
                fenced: health.fenced,
                blocking_reasons: health.blocking_reasons.clone(),
            };
            let promotable = gate_status.is_promotable();
            if !promotable {
                blocked_hosts.push(host.clone());
            }
            let claim_summaries: Vec<serde_json::Value> = health
                .active_claims
                .iter()
                .map(project_claim_fence)
                .collect();
            host_rows.push(serde_json::json!({
                "host": host,
                "known_in_fleet": gate_status.known_in_fleet,
                "online": gate_status.online,
                "paused": gate_status.paused,
                "draining": gate_status.draining,
                "tainted": gate_status.tainted,
                "fenced": gate_status.fenced,
                "promotable": promotable,
                "blocking_reasons": gate_status.blocking_reasons,
                "active_claims": claim_summaries,
            }));
            hosts.push(gate_status);
        }

        let summary = serde_json::json!({
            "observed_ms": now_ms,
            "head_rv": head_rv,
            "all_hosts_promotable": blocked_hosts.is_empty(),
            "blocked_hosts": blocked_hosts,
            "hosts": host_rows,
        });

        Ok(crate::service::cmd::decode::rollout_plan::LiveCanaryFleetContext { hosts, summary })
    }
}

#[allow(clippy::too_many_arguments)]
fn assess_live_machine_health(
    machine: &str,
    configured_machines: &std::collections::BTreeSet<&str>,
    fleet_state: &kiln_implementer::FleetState,
    controls: &crate::controls::FleetControls,
    observations: Option<
        &std::collections::BTreeMap<String, crate::gateway::core::MachineObservation>,
    >,
    core: Option<&crate::gateway::core::HostObservations>,
    claims_by_machine: &std::collections::BTreeMap<String, Vec<LiveClaimFence>>,
    max_obs_age_ms: u64,
    now_ms: u64,
) -> LiveMachineHealth {
    let status = fleet_state.machine_statuses.get(machine);
    let spec = fleet_state.machine_specs.get(machine);
    let known_in_fleet =
        configured_machines.contains(machine) || status.is_some() || spec.is_some();

    let mut blocking_reasons = Vec::new();
    if !known_in_fleet {
        blocking_reasons.push("machine not enrolled in live fleet".to_owned());
    }

    let mut has_fresh_healthy_signal = false;
    let mut has_unhealthy_signal = false;

    if let Some(reported) = status {
        let age_ms = now_ms.saturating_sub(reported.reported_ms);
        if age_ms > kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS {
            has_unhealthy_signal = true;
            blocking_reasons.push(format!(
                "machine status heartbeat stale ({age_ms}ms > {}ms)",
                kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS
            ));
        } else {
            let mut cond_failed = false;
            for cond in &reported.conditions {
                match (cond.kind, cond.status) {
                    (
                        kiln_fleet_core::drift::MachineConditionKind::Degraded,
                        kiln_fleet_core::drift::ConditionStatus::True,
                    ) => {
                        cond_failed = true;
                        let detail = if cond.reason.is_empty() {
                            "machine marked degraded".to_owned()
                        } else {
                            format!("machine degraded: {}", cond.reason)
                        };
                        blocking_reasons.push(detail);
                    }
                    (
                        kiln_fleet_core::drift::MachineConditionKind::Ready,
                        kiln_fleet_core::drift::ConditionStatus::False,
                    ) => {
                        cond_failed = true;
                        let detail = if cond.reason.is_empty() {
                            "machine Ready condition is false".to_owned()
                        } else {
                            format!("machine not ready: {}", cond.reason)
                        };
                        blocking_reasons.push(detail);
                    }
                    (
                        kiln_fleet_core::drift::MachineConditionKind::SmokePassed,
                        kiln_fleet_core::drift::ConditionStatus::False,
                    ) => {
                        cond_failed = true;
                        let detail = if cond.reason.is_empty() {
                            "machine smoke check failed".to_owned()
                        } else {
                            format!("machine smoke check failed: {}", cond.reason)
                        };
                        blocking_reasons.push(detail);
                    }
                    (
                        kiln_fleet_core::drift::MachineConditionKind::Synced
                        | kiln_fleet_core::drift::MachineConditionKind::Ready
                        | kiln_fleet_core::drift::MachineConditionKind::SmokePassed
                        | kiln_fleet_core::drift::MachineConditionKind::Degraded,
                        kiln_fleet_core::drift::ConditionStatus::True
                        | kiln_fleet_core::drift::ConditionStatus::False
                        | kiln_fleet_core::drift::ConditionStatus::Unknown,
                    ) => {}
                }
            }
            if cond_failed {
                has_unhealthy_signal = true;
            } else {
                has_fresh_healthy_signal = true;
            }
        }
    }

    if let Some(obs) = observations.and_then(|rows| rows.get(machine)) {
        let obs_fresh = obs
            .observed_at_ms
            .and_then(|at| now_ms.checked_sub(at))
            .is_some_and(|age| age < max_obs_age_ms);
        if obs_fresh
            && obs.sessions.is_some()
            && !matches!(
                obs.load.as_ref(),
                Some(kiln_adapter_herdr::MachineLoad::Unavailable(_))
            )
        {
            has_fresh_healthy_signal = true;
        } else if obs.observed_at_ms.is_some() {
            has_unhealthy_signal = true;
            blocking_reasons.push("herdr machine observation stale or unreachable".to_owned());
        }
    }

    if let Some(core_view) = core
        && !core_view.is_invalidated
        && let Some(row) = core_view.latest.get(machine)
        && !row.connected
    {
        has_unhealthy_signal = true;
        blocking_reasons.push("herdr-core host disconnected".to_owned());
    }

    let online = known_in_fleet && has_fresh_healthy_signal && !has_unhealthy_signal;
    if known_in_fleet && !has_fresh_healthy_signal && !has_unhealthy_signal {
        blocking_reasons.push("machine has no fresh live status heartbeat".to_owned());
    }

    let paused = match fleet_state.machine_pauses.get(machine) {
        Some(kiln_fleet_core::scheduling::PauseState::Paused { reason, .. }) => {
            blocking_reasons.push(format!("machine paused: {reason}"));
            true
        }
        Some(kiln_fleet_core::scheduling::PauseState::Active) | None => false,
    };

    let draining = if let Some(record) = controls.drain_record(machine) {
        let detail = record.reason.as_deref().map_or_else(
            || "machine draining".to_owned(),
            |r| format!("machine draining: {r}"),
        );
        blocking_reasons.push(detail);
        true
    } else {
        false
    };

    let tainted = fleet_state
        .machine_taints
        .get(machine)
        .is_some_and(|taints| {
            let mut blocked = false;
            for taint in taints {
                if matches!(
                    taint.effect,
                    kiln_fleet_core::scheduling::TaintEffect::NoSchedule
                        | kiln_fleet_core::scheduling::TaintEffect::NoExecute
                ) {
                    blocked = true;
                    blocking_reasons.push(format!(
                        "machine taint {}={} ({:?})",
                        taint.key, taint.value, taint.effect
                    ));
                }
            }
            blocked
        });

    let active_claims = claims_by_machine.get(machine).cloned().unwrap_or_default();
    let fenced = !active_claims.is_empty();
    for claim in &active_claims {
        blocking_reasons.push(format!(
            "active Kiln claim fence `{}` on `{}` (fence {}, holder {} on {})",
            claim.claim_id, claim.scope, claim.fence, claim.holder_tool, claim.holder_machine
        ));
    }

    LiveMachineHealth {
        known_in_fleet,
        online,
        paused,
        draining,
        tainted,
        fenced,
        active_claims,
        blocking_reasons,
    }
}

fn collect_machine_claims(
    fleet_state: &kiln_implementer::FleetState,
    now_ms: u64,
) -> std::collections::BTreeMap<String, Vec<LiveClaimFence>> {
    let mut map: std::collections::BTreeMap<String, Vec<LiveClaimFence>> =
        std::collections::BTreeMap::new();
    for claim in fleet_state.claims.live(now_ms) {
        for scope in std::iter::once(&claim.scope).chain(claim.extra_scopes.iter()) {
            if let kiln_fleet_core::FleetTarget::Machine(target_machine) = &scope.target {
                map.entry(target_machine.clone())
                    .or_default()
                    .push(LiveClaimFence {
                        claim_id: claim.identity.as_str().to_owned(),
                        scope: scope.text(),
                        fence: claim.fence,
                        holder_machine: claim.holder.host.clone(),
                        holder_tool: claim.holder.tool.clone(),
                        expires_ms: claim.expires_ms,
                    });
            }
        }
    }
    for entries in map.values_mut() {
        entries.sort_by(|a, b| {
            a.fence
                .cmp(&b.fence)
                .then_with(|| a.claim_id.cmp(&b.claim_id))
        });
    }
    map
}

fn collect_active_session_counts(
    views: &[kiln_fleet_core::AttemptView],
    fleet_state: &kiln_implementer::FleetState,
) -> std::collections::BTreeMap<String, u32> {
    let mut counts: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
    for view in views {
        let session = fleet_state
            .sessions
            .sessions
            .values()
            .filter(|session| {
                session.attempt == view.attempt
                    && session.fence == view.fence
                    && !session.state.is_ended()
            })
            .max_by_key(|session| session.created_ms);
        if let Some(session) = session {
            let entry = counts.entry(session.machine.clone()).or_insert(0);
            *entry = entry.saturating_add(1);
        }
    }
    counts
}

fn reverse_iroh_peer_map(
    iroh_peers: &std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    let mut by_machine: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    for (endpoint_id, machine) in iroh_peers {
        by_machine
            .entry(machine.clone())
            .or_insert_with(|| endpoint_id.clone());
    }
    by_machine
}

fn infer_machine_arch(
    machine: &str,
    local_machine: &str,
    override_node: Option<&kiln_fleet_core::speculative_build::BuilderNode>,
    fleet_state: &kiln_implementer::FleetState,
    commit: &kiln_fleet_core::speculative_build::CommitEvent,
) -> kiln_fleet_core::speculative_build::TargetArch {
    if let Some(node) = override_node {
        return node.arch;
    }
    if let Some(taints) = fleet_state.machine_taints.get(machine) {
        for taint in taints {
            if (taint.key.eq_ignore_ascii_case("arch") || taint.key.eq_ignore_ascii_case("system"))
                && let Some(arch) = parse_arch_hint(&taint.value)
            {
                return arch;
            }
        }
    }
    if let Some(spec) = fleet_state.machine_specs.get(machine)
        && let Some(arch) = parse_arch_hint(&spec.target_flake_ref)
    {
        return arch;
    }
    if let Some(target) = commit
        .affected_hosts
        .iter()
        .find(|target| target.host == machine)
    {
        return target.target_arch;
    }
    let lower = machine.to_ascii_lowercase();
    if lower.contains("aarch64") || lower.contains("arm64") || lower.contains("mac") {
        return kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux;
    }
    if machine == local_machine && cfg!(target_arch = "aarch64") {
        return kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux;
    }
    kiln_fleet_core::speculative_build::TargetArch::X86_64Linux
}

fn parse_arch_hint(raw: &str) -> Option<kiln_fleet_core::speculative_build::TargetArch> {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("aarch64") || lower.contains("arm64") {
        Some(kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux)
    } else if lower.contains("x86_64") || lower.contains("amd64") {
        Some(kiln_fleet_core::speculative_build::TargetArch::X86_64Linux)
    } else {
        None
    }
}

fn project_claim_fence(claim: &LiveClaimFence) -> serde_json::Value {
    serde_json::json!({
        "claim_id": claim.claim_id,
        "scope": claim.scope,
        "fence": claim.fence,
        "holder_machine": claim.holder_machine,
        "holder_tool": claim.holder_tool,
        "expires_ms": claim.expires_ms,
    })
}

fn parse_rollout_status_since_seq(
    query: Option<&str>,
) -> Result<Option<u64>, crate::gateway::core::ReplyErr> {
    let Some(raw) = query else {
        return Ok(None);
    };
    let (key, value) = raw.split_once('=').ok_or_else(|| {
        crate::gateway::core::err_reply(400, "fleet_query", "malformed query parameter")
    })?;
    if key != "since_seq" || value.contains('&') {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_query",
            "only optional since_seq=<u64> is accepted on rollout status route",
        ));
    }
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_query",
            "since_seq must be a non-negative integer",
        ));
    }
    let parsed = value.parse::<u64>().map_err(|_| {
        crate::gateway::core::err_reply(
            400,
            "fleet_query",
            "since_seq must be a non-negative integer",
        )
    })?;
    Ok(Some(parsed))
}
