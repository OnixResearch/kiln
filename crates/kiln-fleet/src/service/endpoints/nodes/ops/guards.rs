//! Disruption budgets, finalizer lifecycle, and dry-run reconcile plan endpoints.

use std::borrow::ToOwned;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DisruptionBudgetsBody {
    disruption_budgets: Vec<kiln_fleet_core::scheduling::FleetDisruptionBudget>,
    #[serde(default = "crate::runtime::default_none")]
    expected_resource_version: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmFinalizerBody {
    key: kiln_fleet_core::finalizers::FinalizerKey,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ForceClearFinalizerBody {
    key: kiln_fleet_core::finalizers::FinalizerKey,
    reason: String,
}

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn get_disruption_budgets(&self) -> crate::gateway::core::Handled {
        let mut pool = self.open("GET /v1/disruption-budgets")?;
        let scheduling = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_scheduling_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "disruption_budgets": scheduling.disruption_budgets }),
        ))
    }

    pub(in crate::gateway) fn set_disruption_budgets(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator(machine)?;
        let body: DisruptionBudgetsBody = crate::gateway::core::diag::parse_body(body)?;
        let mut pool = self.open("POST /v1/disruption-budgets")?;
        let (budgets, rv) = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_set_disruption_budgets(
                body.disruption_budgets,
                body.expected_resource_version,
                machine,
                true,
                now_ms,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "disruption_budgets": budgets, "rv": rv }),
        ))
    }

    pub(in crate::gateway) fn list_finalizers(&self) -> crate::gateway::core::Handled {
        let mut pool = self.open("GET /v1/finalizers")?;
        let finalizers = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_finalizers()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "finalizers": finalizers }),
        ))
    }

    pub(in crate::gateway) fn confirm_finalizer(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator(machine)?;
        let body: ConfirmFinalizerBody = crate::gateway::core::diag::parse_body(body)?;
        let mut pool = self.open("POST /v1/finalizers/{id}/confirm")?;
        let (state, effects, rv) = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_step_finalizer(
                id,
                kiln_fleet_core::finalizers::FinalizerCommand::Complete {
                    key: body.key,
                    now_ms,
                },
                now_ms,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "attempt": id, "finalizer": state, "effects": effects, "rv": rv }),
        ))
    }

    pub(in crate::gateway) fn force_clear_finalizer(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator(machine)?;
        let body: ForceClearFinalizerBody = crate::gateway::core::diag::parse_body(body)?;
        let mut pool = self.open("POST /v1/finalizers/{id}/force-clear")?;
        let (state, effects, rv) = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_step_finalizer(
                id,
                kiln_fleet_core::finalizers::FinalizerCommand::OperatorForceClear {
                    key: body.key,
                    operator: machine.to_owned(),
                    reason: body.reason,
                    now_ms,
                },
                now_ms,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "attempt": id, "finalizer": state, "effects": effects, "rv": rv }),
        ))
    }

    // r[impl kiln.fleet.reconcile.dry_run_plan]
    pub(in crate::gateway) fn reconcile_plan(&self, now_ms: u64) -> crate::gateway::core::Handled {
        let mut pool = self.open("GET /v1/reconcile/plan")?;
        let state = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let inputs = self.build_reconcile_inputs(&state, now_ms);
        let rollout_policy = explicit_rollout_policy();
        let drift_plan = kiln_fleet_core::reconciler::plan_drift_reconcile(
            &inputs,
            &state.disruption_budgets,
            &rollout_policy,
            now_ms,
        );
        let backoff_policy = explicit_finalizer_backoff_policy();
        let empty_retry_counts = std::collections::BTreeMap::new();
        let finalizer_plan = kiln_fleet_core::reconciler::plan_finalizer_reconcile(
            &state.finalizers,
            &empty_retry_counts,
            &backoff_policy,
            now_ms,
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "observed_ms": now_ms,
                "dry_run": true,
                "drift_plan": drift_plan,
                "finalizer_plan": finalizer_plan,
            }),
        ))
    }

    fn build_reconcile_inputs(
        &self,
        state: &kiln_implementer::FleetState,
        now_ms: u64,
    ) -> Vec<kiln_fleet_core::reconciler::HostReconcileInput> {
        let live_claims: Vec<_> = state.claims.live(now_ms).collect();
        self.config
            .machines()
            .into_iter()
            .map(|host| {
                let active_attempts = state
                    .sessions
                    .sessions
                    .values()
                    .filter(|session| session.machine == host && !session.state.is_ended())
                    .count();
                let is_system_claim_held = has_system_claim(&live_claims, host);
                kiln_fleet_core::reconciler::HostReconcileInput {
                    machine: host.to_owned(),
                    spec: state.machine_specs.get(host).cloned(),
                    status: state.machine_statuses.get(host).cloned(),
                    pause: state.machine_pauses.get(host).cloned(),
                    active_attempts,
                    system_claim_held: is_system_claim_held,
                }
            })
            .collect()
    }
}

fn has_system_claim(live_claims: &[&kiln_fleet_core::FleetClaim], host: &str) -> bool {
    live_claims.iter().any(|claim| {
        matches!(
            (&claim.scope.target, &claim.scope.path),
            (
                kiln_fleet_core::FleetTarget::Machine(claimed_host),
                kiln_fleet_core::ScopePath::Whole
            ) if claimed_host == host
        ) || matches!(
            (&claim.scope.target, &claim.scope.path),
            (
                kiln_fleet_core::FleetTarget::Machine(claimed_host),
                kiln_fleet_core::ScopePath::Path(path)
            ) if claimed_host == host && path == "system"
        )
    })
}

const fn explicit_rollout_policy() -> kiln_fleet_core::reconciler::RolloutPolicy {
    kiln_fleet_core::reconciler::RolloutPolicy {
        max_concurrent_rollouts: kiln_fleet_core::reconciler::DEFAULT_MAX_CONCURRENT_ROLLOUTS,
        stale_status_after_ms: kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS,
        halt_on_any_degraded: true,
    }
}

const fn explicit_finalizer_backoff_policy() -> kiln_fleet_core::reconciler::FinalizerBackoffPolicy
{
    kiln_fleet_core::reconciler::FinalizerBackoffPolicy {
        base_backoff_ms: kiln_fleet_core::reconciler::DEFAULT_CLEANUP_BASE_BACKOFF_MS,
        max_backoff_ms: kiln_fleet_core::reconciler::DEFAULT_CLEANUP_MAX_BACKOFF_MS,
        max_attempts: kiln_fleet_core::reconciler::DEFAULT_MAX_CLEANUP_ATTEMPTS,
    }
}
