//! Live policy reload and compute pool autoscaling endpoints.

fn deserialize_optional_checkout<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    serde::Deserialize::deserialize(deserializer).map(Some)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LivePolicyPatchBody {
    #[serde(default = "crate::runtime::default_empty_vec")]
    machine_slots: Vec<kiln_fleet_core::live_policy::LiveMachineSlotOverride>,
    #[serde(
        default = "crate::runtime::default_none",
        rename = "autonomous_reconcile"
    )]
    is_autonomous_reconcile: Option<bool>,
    #[serde(default = "crate::runtime::default_none", rename = "auto_remediate")]
    is_auto_remediate: Option<bool>,
    #[serde(
        default = "crate::runtime::default_none",
        rename = "autonomous_rollout_enabled"
    )]
    is_autonomous_rollout_enabled: Option<bool>,
    #[serde(
        default = "crate::runtime::default_none",
        deserialize_with = "deserialize_optional_checkout"
    )]
    autonomous_rollout_checkout: Option<Option<String>>,
    #[serde(default = "crate::runtime::default_none")]
    speculative_admission_mode: Option<kiln_fleet_core::live_policy::SpeculativeAdmissionMode>,
    #[serde(default = "crate::runtime::default_none")]
    tick_ms: Option<u64>,
    #[serde(default = "crate::runtime::default_none")]
    workload_identity_audiences: Option<Vec<String>>,
    #[serde(default = "crate::runtime::default_false", rename = "reload_from_disk")]
    should_reload_from_disk: bool,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AutoscaleObservationBody {
    queue_depth: u32,
    active_workers: u32,
    idle_workers: u32,
    #[serde(default = "crate::runtime::default_zero_u32")]
    draining_workers: u32,
    pressure_permille: u16,
    #[serde(default = "crate::runtime::default_none")]
    now_ms: Option<u64>,
    #[serde(default = "crate::runtime::default_none")]
    last_scale_ms: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ComputeScaleBody {
    spec: kiln_fleet_core::autoscaler::AutoscalePoolSpec,
    observation: AutoscaleObservationBody,
}

const fn empty_live_policy_patch(
    should_reload_from_disk: bool,
) -> kiln_fleet_core::live_policy::LivePolicyPatch {
    kiln_fleet_core::live_policy::LivePolicyPatch {
        machine_slots: Vec::new(),
        autonomous_reconcile: None,
        auto_remediate: None,
        autonomous_rollout_enabled: None,
        autonomous_rollout_checkout: None,
        speculative_admission_mode: None,
        tick_ms: None,
        workload_identity_audiences: None,
        reload_from_disk: should_reload_from_disk,
    }
}

fn validate_checkout_path_for_http(
    checkout: &Option<Option<String>>,
) -> Result<(), crate::gateway::core::ReplyErr> {
    if let Some(Some(raw)) = checkout {
        let path = std::path::Path::new(raw);
        let has_parent = path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir));
        if !path.is_absolute()
            || has_parent
            || !kiln_fleet_core::live_policy::is_valid_rollout_checkout_path(raw)
        {
            return Err(crate::gateway::core::err_reply(
                400,
                "live_policy_invalid_patch",
                "autonomous_rollout_checkout must be a bounded absolute path without `..` or NUL/control chars",
            ));
        }
    }
    Ok(())
}

fn parse_live_policy_patch(
    body: &[u8],
    has_source_path: bool,
) -> Result<kiln_fleet_core::live_policy::LivePolicyPatch, crate::gateway::core::ReplyErr> {
    let trimmed = body.trim_ascii();
    if trimmed.is_empty() {
        return Ok(empty_live_policy_patch(has_source_path));
    }
    let raw: serde_json::Value = crate::gateway::core::diag::parse_body(trimmed)?;
    if matches!(&raw, serde_json::Value::Object(map) if map.is_empty()) {
        return Ok(empty_live_policy_patch(has_source_path));
    }
    let parsed: LivePolicyPatchBody = serde_json::from_value(raw).map_err(|error| {
        crate::gateway::core::err_reply(
            400,
            "fleet_body",
            format!("request body is invalid: {error}"),
        )
    })?;
    validate_checkout_path_for_http(&parsed.autonomous_rollout_checkout)?;
    Ok(kiln_fleet_core::live_policy::LivePolicyPatch {
        machine_slots: parsed.machine_slots,
        autonomous_reconcile: parsed.is_autonomous_reconcile,
        auto_remediate: parsed.is_auto_remediate,
        autonomous_rollout_enabled: parsed.is_autonomous_rollout_enabled,
        autonomous_rollout_checkout: parsed.autonomous_rollout_checkout,
        speculative_admission_mode: parsed.speculative_admission_mode,
        tick_ms: parsed.tick_ms,
        workload_identity_audiences: parsed.workload_identity_audiences,
        reload_from_disk: parsed.should_reload_from_disk,
    })
}

fn build_autoscale_observation(
    body: AutoscaleObservationBody,
    now_ms: u64,
) -> kiln_fleet_core::autoscaler::AutoscaleObservation {
    kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: body.queue_depth,
        active_workers: body.active_workers,
        idle_workers: body.idle_workers,
        draining_workers: body.draining_workers,
        pressure_permille: body.pressure_permille,
        now_ms: body.now_ms.unwrap_or(now_ms),
        last_scale_ms: body.last_scale_ms,
    }
}

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn prepare_reload_config(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> Result<Vec<u8>, crate::gateway::core::ReplyErr> {
        self.operator_or_token(machine)?;
        let patch = parse_live_policy_patch(body, self.config.source_path.is_some())?;
        let resolved = self
            .resolve_live_policy_patch(&patch)
            .map_err(|error| crate::gateway::core::diag::mappers::live_policy_error(&error))?;
        let current = self.live_policy_snapshot();
        let next =
            kiln_fleet_core::live_policy::apply_live_policy_patch(&current, &resolved, now_ms)
                .map_err(|diagnostic| {
                    crate::gateway::core::diag::mappers::live_policy_error(&format!(
                        "{}: {}",
                        diagnostic.code, diagnostic.message
                    ))
                })?;
        serde_json::to_vec(&next).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_internal",
                format!("cannot encode resolved live policy state: {error}"),
            )
        })
    }

    pub(in crate::gateway) fn apply_reload_config_authorized(
        &self,
        machine: &str,
        body: &[u8],
    ) -> crate::gateway::core::Handled {
        let next: kiln_fleet_core::live_policy::LivePolicyState =
            crate::gateway::core::diag::parse_body(body)?;
        let updated = self
            .install_replicated_live_policy(next)
            .map_err(|error| crate::gateway::core::diag::mappers::live_policy_error(&error))?;
        crate::log::info(
            "api.config_reloaded",
            serde_json::json!({
                "actor": machine,
                "generation": updated.generation,
                "reload_from_disk": false,
                "autonomous_reconcile": updated.autonomous_reconcile,
                "auto_remediate": updated.auto_remediate,
                "autonomous_rollout_enabled": updated.autonomous_rollout_enabled,
                "autonomous_rollout_checkout": updated.autonomous_rollout_checkout,
                "speculative_admission_mode": updated.speculative_admission_mode,
                "slot_override_count": updated.machine_slot_overrides.len(),
            }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "policy": updated }),
        ))
    }

    pub(in crate::gateway) fn reload_config(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator_or_token(machine)?;
        let patch = parse_live_policy_patch(body, self.config.source_path.is_some())?;
        let updated = self
            .apply_live_policy_with_optional_disk(&patch, now_ms)
            .map_err(|error| crate::gateway::core::diag::mappers::live_policy_error(&error))?;
        crate::log::info(
            "api.config_reloaded",
            serde_json::json!({
                "actor": machine,
                "generation": updated.generation,
                "reload_from_disk": patch.reload_from_disk,
                "autonomous_reconcile": updated.autonomous_reconcile,
                "auto_remediate": updated.auto_remediate,
                "autonomous_rollout_enabled": updated.autonomous_rollout_enabled,
                "autonomous_rollout_checkout": updated.autonomous_rollout_checkout,
                "speculative_admission_mode": updated.speculative_admission_mode,
                "slot_override_count": updated.machine_slot_overrides.len(),
            }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "policy": updated }),
        ))
    }

    pub(in crate::gateway) fn compute_scale_plan(
        &self,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: ComputeScaleBody = crate::gateway::core::diag::parse_body(body)?;
        let observation = build_autoscale_observation(parsed.observation, now_ms);
        let decision = kiln_fleet_core::autoscaler::plan_compute_scale(&parsed.spec, &observation)
            .map_err(|diagnostic| {
                crate::gateway::core::err_reply(400, &diagnostic.code, diagnostic.message)
            })?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "decision": decision }),
        ))
    }

    pub(in crate::gateway) fn compute_scale_apply(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator_or_token(machine)?;
        let parsed: ComputeScaleBody = crate::gateway::core::diag::parse_body(body)?;
        let observation = build_autoscale_observation(parsed.observation, now_ms);
        let provisioner = crate::autoscaler::provisioner_for_provider(
            parsed.spec.provider,
            self.config.autoscale_state_dir.as_deref(),
            Some(std::sync::Arc::clone(&self.slurm_provisioner)),
        )
        .map_err(|error| crate::gateway::core::diag::mappers::autoscale_error(&error))?;
        let report = crate::autoscaler::apply_compute_scale(
            &parsed.spec,
            &observation,
            provisioner.as_ref(),
        )
        .map_err(|error| crate::gateway::core::diag::mappers::autoscale_error(&error))?;
        crate::log::info(
            "api.compute_scale_applied",
            serde_json::json!({
                "actor": machine,
                "pool_id": report.pool_id,
                "provider": report.provider,
                "applied": report.applied,
                "provisioned": report.provisioned.len(),
                "retired": report.retired.len(),
            }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "report": report }),
        ))
    }
}
