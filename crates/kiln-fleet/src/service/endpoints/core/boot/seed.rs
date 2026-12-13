//! Startup scheduling seeding, workload identity bootstrap, and Linear claim mirror hooks.

impl crate::gateway::core::Service {
    /// Best-effort post-commit Linear claim mirror hook.
    pub(crate) fn mirror_linear_event(
        &self,
        event: kiln_adapter_linear::mirror::LinearClaimMirrorEvent,
    ) {
        let Some(mirror) = &self.linear_mirror else {
            return;
        };
        // Every cluster replica applies the same claim commands; only the
        // fenced leader publishes their external mirror events.
        if !self.is_commit_authority() {
            return;
        }
        if let Err(error) = mirror.mirror_event(&event) {
            crate::log::warn(
                "linear.mirror_failed",
                serde_json::json!({
                    "issue": event.issue_identifier(),
                    "error": format!("{error:?}"),
                }),
            );
        }
    }

    pub(crate) fn resolve_linear_issue_for_claim(
        &self,
        claim: &kiln_fleet_core::FleetClaim,
        implementer: &mut kiln_implementer::Implementer,
    ) -> Option<String> {
        let mirror = self.linear_mirror.as_ref()?;
        if let Some(attempt_id) = &claim.attempt
            && let Some(issue) = self.resolve_linear_issue_for_attempt(attempt_id, implementer)
        {
            return Some(issue);
        }
        kiln_adapter_linear::mirror::extract_linear_issue_identifier(
            &claim.purpose,
            &mirror.config().team_keys,
        )
    }

    pub(crate) fn resolve_linear_issue_for_attempt(
        &self,
        attempt_id: &kiln_types::ContentId,
        implementer: &mut kiln_implementer::Implementer,
    ) -> Option<String> {
        let attempt = implementer.attempt(attempt_id).ok().flatten()?;
        let ledger = implementer.work().ok()?;
        let work = ledger.get(&attempt.canonical_key)?;
        work.aliases
            .iter()
            .find(|alias| alias.kind == kiln_impl_core::WorkSourceKind::LinearIssue)
            .map(|alias| alias.native_id.clone())
    }
}

pub(super) fn seed_initial_scheduling_state(
    config: &crate::config::FleetConfig,
    store: &crate::store::Store,
) {
    if config.disruption_budgets.is_empty() && config.taints.is_empty() {
        return;
    }
    let Ok(mut pool) = store.open_route("GET /v1/disruption-budgets") else {
        return;
    };
    let Ok(implementer) = pool.implementer_mut() else {
        return;
    };
    let Ok(existing) = implementer.fleet_scheduling_state() else {
        return;
    };
    let now_ms = crate::log::now_ms();
    if existing.disruption_budgets.is_empty()
        && !config.disruption_budgets.is_empty()
        && let Err(error) = implementer.fleet_set_disruption_budgets(
            config.disruption_budgets.clone(),
            None,
            &config.machine,
            true,
            now_ms,
        )
    {
        crate::log::warn(
            "api.seed_disruption_budgets_failed",
            serde_json::json!({ "error": error }),
        );
    }
    for (host, taints) in &config.taints {
        if !existing.taints.contains_key(host)
            && !taints.is_empty()
            && let Err(error) = implementer.fleet_set_machine_taints(
                host,
                taints.clone(),
                None,
                &config.machine,
                true,
                now_ms,
            )
        {
            crate::log::warn(
                "api.seed_taints_failed",
                serde_json::json!({ "machine": host, "error": error }),
            );
        }
    }
}

pub(super) fn build_workload_issuer(
    config: &crate::config::FleetConfig,
) -> Result<
    (
        Option<std::path::PathBuf>,
        crate::workload_identity::WorkloadIdentityIssuer,
    ),
    String,
> {
    let issuer_url = config
        .workload_identity_issuer
        .clone()
        .unwrap_or_else(|| format!("http://{}:8095", config.machine));
    let allowed_audiences = if config.workload_identity_audiences.is_empty() {
        crate::workload_identity::DEFAULT_WORKLOAD_AUDIENCES
            .iter()
            .map(|audience| (*audience).to_owned())
            .collect()
    } else {
        config.workload_identity_audiences.clone()
    };
    let key_path = config.workload_identity_key_path.clone().or_else(|| {
        config
            .implementer
            .database
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(|parent| parent.join("workload-identity-keys.json"))
    });
    let issuer = match &key_path {
        Some(path) => crate::workload_identity::WorkloadIdentityIssuer::load_or_create(
            path,
            issuer_url,
            allowed_audiences,
        )?,
        None => crate::workload_identity::WorkloadIdentityIssuer::new_ephemeral(
            issuer_url,
            allowed_audiences,
        )?,
    };
    Ok((key_path, issuer))
}

pub(super) fn initial_live_policy(
    config: &crate::config::FleetConfig,
) -> kiln_fleet_core::live_policy::LivePolicyState {
    let initial_audiences = if config.workload_identity_audiences.is_empty() {
        None
    } else {
        Some(config.workload_identity_audiences.clone())
    };
    kiln_fleet_core::live_policy::LivePolicyState {
        generation: 0,
        machine_slot_overrides: std::collections::BTreeMap::new(),
        autonomous_reconcile: config.autonomous_reconcile,
        auto_remediate: config.auto_remediate,
        autonomous_rollout_enabled: config.autonomous_rollout_enabled,
        autonomous_rollout_checkout: config
            .autonomous_rollout_checkout
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned()),
        speculative_admission_mode: config.speculative_admission_mode,
        tick_ms: Some(config.policy.tick_ms),
        workload_identity_audiences: initial_audiences,
        updated_ms: 0,
    }
}
