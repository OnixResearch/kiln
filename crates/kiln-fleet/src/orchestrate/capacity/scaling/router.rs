//! Exhaustive provider selection and pure-to-shell compute scaling coordinator.

/// Exhaustively select the compute provisioner for `provider` without wildcard panics.
///
/// # Errors
/// Returns a diagnostic if a configured provisioner cannot be initialized.
pub fn provisioner_for_provider(
    provider: kiln_fleet_core::autoscaler::ComputeProviderKind,
    autoscale_state_dir: Option<&std::path::Path>,
    slurm_provisioner: Option<std::sync::Arc<super::batch::SlurmComputeProvisioner>>,
) -> Result<std::sync::Arc<dyn super::types::ComputeProvisioner>, String> {
    match provider {
        kiln_fleet_core::autoscaler::ComputeProviderKind::MicroVmPool => {
            match autoscale_state_dir {
                Some(dir) => Ok(std::sync::Arc::new(
                    super::sandbox::LocalMicroVmProvisioner::new(dir.to_path_buf())?,
                )),
                None => Ok(std::sync::Arc::new(
                    super::types::FailClosedProvisioner::new(
                        kiln_fleet_core::autoscaler::ComputeProviderKind::MicroVmPool,
                        "autoscale_state_dir is not configured",
                    ),
                )),
            }
        }
        kiln_fleet_core::autoscaler::ComputeProviderKind::Slurm => match slurm_provisioner {
            Some(prov) if prov.is_enabled() => Ok(prov),
            _ => Ok(std::sync::Arc::new(
                super::types::FailClosedProvisioner::new(
                    kiln_fleet_core::autoscaler::ComputeProviderKind::Slurm,
                    "slurm cluster integration is not configured or disabled",
                ),
            )),
        },
        kiln_fleet_core::autoscaler::ComputeProviderKind::CloudApi => Ok(std::sync::Arc::new(
            super::types::FailClosedProvisioner::new(
                kiln_fleet_core::autoscaler::ComputeProviderKind::CloudApi,
                "cloud_api compute provisioner is not configured",
            ),
        )),
        kiln_fleet_core::autoscaler::ComputeProviderKind::BareMetalWake => Ok(std::sync::Arc::new(
            super::types::FailClosedProvisioner::new(
                kiln_fleet_core::autoscaler::ComputeProviderKind::BareMetalWake,
                "bare_metal_wake compute provisioner is not configured",
            ),
        )),
        kiln_fleet_core::autoscaler::ComputeProviderKind::DryRun => Ok(std::sync::Arc::new(
            super::types::FailClosedProvisioner::default(),
        )),
    }
}

fn ensure_provider_matches(
    spec: &kiln_fleet_core::autoscaler::AutoscalePoolSpec,
    provisioner: &dyn super::types::ComputeProvisioner,
) -> Result<(), String> {
    if provisioner.kind() != spec.provider
        && provisioner.kind() != kiln_fleet_core::autoscaler::ComputeProviderKind::DryRun
    {
        return Err(format!(
            "compute_provisioner_mismatch: pool '{}' expects {:?}, but configured provisioner is {:?}",
            spec.pool_id,
            spec.provider,
            provisioner.kind()
        ));
    }
    Ok(())
}

/// Pure-to-shell compute autoscaling coordinator.
///
/// Calls pure `kiln_fleet_core::autoscaler::plan_compute_scale` first and ONLY
/// invokes `provisioner.scale_up` or `provisioner.scale_down` when the pure
/// planner emits `AutoscaleDecision::ScaleUp` or `AutoscaleDecision::ScaleDown`.
pub fn apply_compute_scale(
    spec: &kiln_fleet_core::autoscaler::AutoscalePoolSpec,
    obs: &kiln_fleet_core::autoscaler::AutoscaleObservation,
    provisioner: &dyn super::types::ComputeProvisioner,
) -> Result<super::types::AutoscaleApplyReport, String> {
    let decision = kiln_fleet_core::autoscaler::plan_compute_scale(spec, obs)
        .map_err(|diag| format!("{}: {}", diag.code, diag.message))?;

    match &decision {
        kiln_fleet_core::autoscaler::AutoscaleDecision::ScaleUp { pool_id, delta, .. } => {
            ensure_provider_matches(spec, provisioner)?;
            let provisioned = provisioner.scale_up(pool_id, *delta, obs.now_ms)?;
            Ok(super::types::AutoscaleApplyReport {
                pool_id: pool_id.clone(),
                provider: provisioner.kind(),
                decision,
                applied: true,
                provisioned: provisioned.worker_ids,
                retired: Vec::new(),
                applied_ms: obs.now_ms,
            })
        }
        kiln_fleet_core::autoscaler::AutoscaleDecision::ScaleDown { pool_id, delta, .. } => {
            ensure_provider_matches(spec, provisioner)?;
            let retired = provisioner.scale_down(pool_id, *delta, obs.now_ms)?;
            Ok(super::types::AutoscaleApplyReport {
                pool_id: pool_id.clone(),
                provider: provisioner.kind(),
                decision,
                applied: true,
                provisioned: Vec::new(),
                retired,
                applied_ms: obs.now_ms,
            })
        }
        kiln_fleet_core::autoscaler::AutoscaleDecision::Hold { pool_id, .. }
        | kiln_fleet_core::autoscaler::AutoscaleDecision::CooldownActive { pool_id, .. }
        | kiln_fleet_core::autoscaler::AutoscaleDecision::BudgetCapped { pool_id, .. } => {
            Ok(super::types::AutoscaleApplyReport {
                pool_id: pool_id.clone(),
                provider: provisioner.kind(),
                decision,
                applied: false,
                provisioned: Vec::new(),
                retired: Vec::new(),
                applied_ms: obs.now_ms,
            })
        }
    }
}
