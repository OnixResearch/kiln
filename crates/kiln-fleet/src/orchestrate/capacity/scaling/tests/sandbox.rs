//! Tests for fail-closed and local microVM compute provisioners.

use super::super::ComputeProvisioner;

#[test]
fn fail_closed_provisioner_refuses_mutations_and_permits_hold() -> Result<(), String> {
    let spec = super::sample_spec();
    let provisioner = super::super::FailClosedProvisioner::default();

    let scale_up_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 6,
        active_workers: 1,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: 500,
        now_ms: 100_000,
        last_scale_ms: None,
    };
    let err = super::super::apply_compute_scale(&spec, &scale_up_obs, &provisioner)
        .err()
        .ok_or_else(|| "expected fail-closed refusal on scale-up".to_owned())?;
    assert!(err.contains("compute_provisioner_unavailable"), "{err}");

    let scale_down_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 0,
        active_workers: 0,
        idle_workers: 3,
        draining_workers: 0,
        pressure_permille: 50,
        now_ms: 200_000,
        last_scale_ms: None,
    };
    let down_err = super::super::apply_compute_scale(&spec, &scale_down_obs, &provisioner)
        .err()
        .ok_or_else(|| "expected fail-closed refusal on scale-down".to_owned())?;
    assert!(
        down_err.contains("compute_provisioner_unavailable"),
        "{down_err}"
    );

    let hold_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 2,
        active_workers: 1,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: 200,
        now_ms: 300_000,
        last_scale_ms: None,
    };
    let report = super::super::apply_compute_scale(&spec, &hold_obs, &provisioner)?;
    assert!(!report.applied);
    assert!(matches!(
        report.decision,
        kiln_fleet_core::autoscaler::AutoscaleDecision::Hold { .. }
    ));
    assert!(report.provisioned.is_empty());
    assert!(report.retired.is_empty());
    Ok(())
}

#[test]
fn local_microvm_provisioner_persists_scale_up_and_scale_down_atomically() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let provisioner = super::super::LocalMicroVmProvisioner::new(dir.path().to_path_buf())?;
    let spec = super::sample_spec();

    let up_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 6,
        active_workers: 0,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: 400,
        now_ms: 50_000,
        last_scale_ms: None,
    };
    let up_report = super::super::apply_compute_scale(&spec, &up_obs, &provisioner)?;
    assert!(up_report.applied);
    assert_eq!(up_report.provisioned.len(), 3);
    assert!(up_report.retired.is_empty());
    assert!(matches!(
        up_report.decision,
        kiln_fleet_core::autoscaler::AutoscaleDecision::ScaleUp {
            delta: 3,
            target_workers: 3,
            ..
        }
    ));

    let active = provisioner.active_workers(&spec.pool_id)?;
    assert_eq!(active.len(), 3);
    for lease in &active {
        assert_eq!(lease.schema, super::super::WORKER_LEASE_SCHEMA);
        assert_eq!(lease.pool_id, spec.pool_id);
        assert_eq!(
            lease.provider,
            kiln_fleet_core::autoscaler::ComputeProviderKind::MicroVmPool
        );
        assert_eq!(lease.created_ms, 50_000);
        let expected_file = dir
            .path()
            .join(&spec.pool_id)
            .join(format!("worker-{}.json", lease.worker_id));
        assert!(expected_file.is_file());
    }

    let down_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 0,
        active_workers: 1,
        idle_workers: 2,
        draining_workers: 0,
        pressure_permille: 100,
        now_ms: 150_000,
        last_scale_ms: Some(50_000),
    };
    let down_report = super::super::apply_compute_scale(&spec, &down_obs, &provisioner)?;
    assert!(down_report.applied);
    assert!(down_report.provisioned.is_empty());
    assert_eq!(down_report.retired.len(), 2);
    assert!(matches!(
        down_report.decision,
        kiln_fleet_core::autoscaler::AutoscaleDecision::ScaleDown {
            delta: 2,
            target_workers: 1,
            ..
        }
    ));

    let remaining = provisioner.active_workers(&spec.pool_id)?;
    assert_eq!(remaining.len(), 1);
    Ok(())
}

#[test]
fn apply_compute_scale_honors_budget_cap_and_cooldown_without_mutating_leases() -> Result<(), String>
{
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let provisioner = super::super::LocalMicroVmProvisioner::new(dir.path().to_path_buf())?;

    let mut budget_spec = super::sample_spec();
    budget_spec.max_hourly_budget_cents = 200;

    let budget_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 10,
        active_workers: 2,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: 900,
        now_ms: 100_000,
        last_scale_ms: None,
    };
    let budget_report = super::super::apply_compute_scale(&budget_spec, &budget_obs, &provisioner)?;
    assert!(!budget_report.applied);
    assert!(matches!(
        budget_report.decision,
        kiln_fleet_core::autoscaler::AutoscaleDecision::BudgetCapped {
            max_affordable_workers: 2,
            ..
        }
    ));
    assert!(provisioner.active_workers(&budget_spec.pool_id)?.is_empty());

    let spec = super::sample_spec();
    let cooldown_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 8,
        active_workers: 1,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: 600,
        now_ms: 100_000,
        last_scale_ms: Some(90_000),
    };
    let cooldown_report = super::super::apply_compute_scale(&spec, &cooldown_obs, &provisioner)?;
    assert!(!cooldown_report.applied);
    assert!(matches!(
        cooldown_report.decision,
        kiln_fleet_core::autoscaler::AutoscaleDecision::CooldownActive {
            retry_after_ms: 20_000,
            ..
        }
    ));
    assert!(provisioner.active_workers(&spec.pool_id)?.is_empty());
    Ok(())
}

#[test]
fn local_microvm_provisioner_rejects_overflow_traversal_and_underflow() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let provisioner =
        super::super::LocalMicroVmProvisioner::with_max_workers(dir.path().to_path_buf(), 2)?;

    let cap_err = provisioner
        .scale_up("pool-a", 3, 1_000)
        .err()
        .ok_or_else(|| "expected capacity overflow refusal".to_owned())?;
    assert!(cap_err.contains("autoscaler_capacity"), "{cap_err}");
    assert!(provisioner.active_workers("pool-a")?.is_empty());

    let trav_err = provisioner
        .scale_up("../escape", 1, 1_000)
        .err()
        .ok_or_else(|| "expected path traversal refusal".to_owned())?;
    assert!(trav_err.contains("autoscaler_pool_id"), "{trav_err}");

    let root_err =
        super::super::LocalMicroVmProvisioner::new(std::path::PathBuf::from("/tmp/pool/../escape"))
            .err()
            .ok_or_else(|| "expected root traversal refusal".to_owned())?;
    assert!(root_err.contains("autoscaler_path"), "{root_err}");

    let down_err = provisioner
        .scale_down("pool-a", 1, 2_000)
        .err()
        .ok_or_else(|| "expected underflow refusal".to_owned())?;
    assert!(down_err.contains("autoscaler_scale_down"), "{down_err}");
    Ok(())
}

#[test]
fn default_fail_closed_provisioner_gates_cloud_api_specs_and_permits_hold() -> Result<(), String> {
    let mut cloud_spec = super::sample_spec();
    cloud_spec.provider = kiln_fleet_core::autoscaler::ComputeProviderKind::CloudApi;
    let provisioner = super::super::FailClosedProvisioner::default();
    assert_eq!(
        provisioner.kind(),
        kiln_fleet_core::autoscaler::ComputeProviderKind::DryRun
    );

    let scale_up_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 8,
        active_workers: 1,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: 600,
        now_ms: 100_000,
        last_scale_ms: None,
    };
    let err = super::super::apply_compute_scale(&cloud_spec, &scale_up_obs, &provisioner)
        .err()
        .ok_or_else(|| "expected fail-closed CloudApi refusal".to_owned())?;
    assert!(err.contains("compute_provisioner_unavailable"), "{err}");

    let hold_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 2,
        active_workers: 1,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: 200,
        now_ms: 200_000,
        last_scale_ms: None,
    };
    let hold_report = super::super::apply_compute_scale(&cloud_spec, &hold_obs, &provisioner)?;
    assert!(!hold_report.applied);
    assert!(matches!(
        hold_report.decision,
        kiln_fleet_core::autoscaler::AutoscaleDecision::Hold { .. }
    ));
    Ok(())
}
