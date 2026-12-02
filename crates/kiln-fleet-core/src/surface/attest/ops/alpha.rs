#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OperatorCapabilityPayload {
    pub is_operator: bool,
    pub fleet_available: bool,
}
pub type VerifiedOperatorCapability =
    crate::surface::attest::VerifiedAction<OperatorCapabilityPayload>;

/// Prove that the web session holds `Role::Operator` and a reachable fleet backend.
pub fn prove_operator_capability(
    is_operator: bool,
    fleet_available: bool,
) -> Result<VerifiedOperatorCapability, crate::surface::attest::ActionBlock> {
    if !is_operator {
        return Err(crate::surface::attest::ActionBlock::OperatorRoleRequired);
    }
    if !fleet_available {
        return Err(crate::surface::attest::ActionBlock::NotConnected);
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        OperatorCapabilityPayload {
            is_operator,
            fleet_available,
        },
    ))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DispatchTogglePayload {
    pub pause: bool,
}
pub type VerifiedDispatchToggle = crate::surface::attest::VerifiedAction<DispatchTogglePayload>;

/// Prove that the caller may toggle global fleet dispatch pause/resume.
pub fn prove_dispatch_toggle(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    dispatch_state: &str,
    pause: bool,
) -> Result<VerifiedDispatchToggle, crate::surface::attest::ActionBlock> {
    auth.require_peer_operator()?;
    match dispatch_state.trim().to_ascii_lowercase().as_str() {
        "running" | "paused" => Ok(crate::surface::attest::VerifiedAction::new(
            DispatchTogglePayload { pause },
        )),
        _ => Err(crate::surface::attest::ActionBlock::DispatchStateUnknown),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachinePausePayload {
    pub machine: crate::wire_types::MachineLabel,
}
pub type VerifiedMachinePause = crate::surface::attest::VerifiedAction<MachinePausePayload>;

/// Prove that pausing `machine` is authorized, valid, and satisfies disruption budgets.
pub fn prove_machine_pause(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    machine: &str,
    budgets: &[crate::scheduling::FleetDisruptionBudget],
    unavailable_hosts: &alloc::collections::BTreeSet<alloc::string::String>,
) -> Result<VerifiedMachinePause, crate::surface::attest::ActionBlock> {
    auth.require_peer_operator()?;
    let label = crate::surface::attest::primer::epsilon::validate_machine_label(machine)?;
    crate::scheduling::admit_disruption(budgets, unavailable_hosts, label.as_str()).map_err(
        |violation| crate::surface::attest::ActionBlock::DisruptionBudgetExceeded {
            budget: violation.budget,
            max_unavailable: violation.max_unavailable,
        },
    )?;
    Ok(crate::surface::attest::VerifiedAction::new(
        MachinePausePayload { machine: label },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachineResumePayload {
    pub machine: crate::wire_types::MachineLabel,
}
pub type VerifiedMachineResume = crate::surface::attest::VerifiedAction<MachineResumePayload>;

/// Prove that resuming `machine` is authorized, valid, and not blocked by degraded drift.
pub fn prove_machine_resume(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    machine: &str,
    is_degraded: bool,
) -> Result<VerifiedMachineResume, crate::surface::attest::ActionBlock> {
    auth.require_peer_operator()?;
    let label = crate::surface::attest::primer::epsilon::validate_machine_label(machine)?;
    crate::scheduling::can_resume(is_degraded)
        .map_err(|_| crate::surface::attest::ActionBlock::MachineDegradedCannotResume)?;
    Ok(crate::surface::attest::VerifiedAction::new(
        MachineResumePayload { machine: label },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachineDrainPayload {
    pub machine: crate::wire_types::MachineLabel,
    pub draining: bool,
}
pub type VerifiedMachineDrain = crate::surface::attest::VerifiedAction<MachineDrainPayload>;

/// Prove that draining or undraining `machine` is authorized with a valid machine label.
pub fn prove_machine_drain(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    machine: &str,
    draining: bool,
) -> Result<VerifiedMachineDrain, crate::surface::attest::ActionBlock> {
    auth.require_peer_operator()?;
    let label = crate::surface::attest::primer::epsilon::validate_machine_label(machine)?;
    Ok(crate::surface::attest::VerifiedAction::new(
        MachineDrainPayload {
            machine: label,
            draining,
        },
    ))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LivePolicyReloadMode {
    Reconcile,
    Remediate,
    ReloadDisk,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LivePolicyReloadPayload {
    pub mode: LivePolicyReloadMode,
}
pub type VerifiedLivePolicyReload = crate::surface::attest::VerifiedAction<LivePolicyReloadPayload>;

/// Prove that reloading/reconciling live policy is authorized (`AdminControl`).
pub fn prove_live_policy_reload(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    mode: LivePolicyReloadMode,
) -> Result<VerifiedLivePolicyReload, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::AdminControl, None)?;
    Ok(crate::surface::attest::VerifiedAction::new(
        LivePolicyReloadPayload { mode },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComputeScaleApplyPayload {
    pub pool_id: alloc::string::String,
    pub provider: crate::autoscaler::ComputeProviderKind,
}
pub type VerifiedComputeScaleApply =
    crate::surface::attest::VerifiedAction<ComputeScaleApplyPayload>;

/// Prove that applying compute autoscaling is authorized and backed by a live provisioner.
pub fn prove_compute_scale_apply(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    pool_id: &str,
    provider: crate::autoscaler::ComputeProviderKind,
    slurm_enabled: bool,
) -> Result<VerifiedComputeScaleApply, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::AdminControl, None)?;
    let pool_id = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        pool_id, "pool_id", 128,
    )?;
    let is_provisionable = match provider {
        crate::autoscaler::ComputeProviderKind::MicroVmPool => true,
        crate::autoscaler::ComputeProviderKind::Slurm => slurm_enabled,
        crate::autoscaler::ComputeProviderKind::CloudApi
        | crate::autoscaler::ComputeProviderKind::BareMetalWake
        | crate::autoscaler::ComputeProviderKind::DryRun => false,
    };
    if !is_provisionable {
        return Err(crate::surface::attest::ActionBlock::ComputeProviderFailClosed { provider });
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        ComputeScaleApplyPayload { pool_id, provider },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemediationApplyPayload {
    pub target: alloc::string::String,
}
pub type VerifiedRemediationApply = crate::surface::attest::VerifiedAction<RemediationApplyPayload>;

/// Prove that applying a remediation plan is authorized (`ManageEffects`).
pub fn prove_remediation_apply(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    target: &str,
) -> Result<VerifiedRemediationApply, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::ManageEffects, None)?;
    let target = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        target, "target", 256,
    )?;
    Ok(crate::surface::attest::VerifiedAction::new(
        RemediationApplyPayload { target },
    ))
}
