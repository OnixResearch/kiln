const HTTP_TIMEOUT_SECS: u64 = 3;

/// Purely evaluate a live [`kiln_ui_core::fleet_snapshot::CockpitSnapshot`]
/// into structured Fleet health, drift, pause, and finalizer diagnostic checks.
#[must_use]
pub(crate) fn evaluate_snapshot_checks(
    snap: &kiln_ui_core::fleet_snapshot::CockpitSnapshot,
) -> Vec<super::Check> {
    let mut checks = Vec::with_capacity(2 + snap.machines.len().saturating_mul(2));
    checks.push(super::Check {
        name: "fleet.snapshot".to_owned(),
        severity: super::CheckSeverity::Ok,
        detail: format!(
            "rv={} machines={} claims={} work={}",
            snap.head_rv,
            snap.machines.len(),
            snap.claims.len(),
            snap.work.len()
        ),
    });
    for machine in &snap.machines {
        if let Some(drift_check) = machine_drift_check(machine) {
            checks.push(drift_check);
        }
        if let Some(reason) = &machine.pause_reason {
            checks.push(super::Check {
                name: format!("fleet.pause.{}", machine.name),
                severity: super::CheckSeverity::Warning,
                detail: format!("paused ({reason})"),
            });
        }
    }
    if let Some(finalizer_check) = finalizers_check(&snap.finalizers) {
        checks.push(finalizer_check);
    }
    checks
}

fn machine_drift_check(
    machine: &kiln_ui_core::fleet_snapshot::MachineSnapshot,
) -> Option<super::Check> {
    match machine.drift_state.as_deref() {
        Some("degraded") => Some(super::Check {
            name: format!("fleet.drift.{}", machine.name),
            severity: super::CheckSeverity::Error,
            detail: "machine is classified DEGRADED".to_owned(),
        }),
        Some("drifted") => Some(super::Check {
            name: format!("fleet.drift.{}", machine.name),
            severity: super::CheckSeverity::Warning,
            detail: "machine revision/generation is DRIFTED from desired spec".to_owned(),
        }),
        Some("in_sync") => Some(super::Check {
            name: format!("fleet.drift.{}", machine.name),
            severity: super::CheckSeverity::Ok,
            detail: "in_sync".to_owned(),
        }),
        Some(_) | None => None,
    }
}

fn finalizers_check(
    finalizers: &[kiln_ui_core::fleet_snapshot::FinalizerSnapshot],
) -> Option<super::Check> {
    let stuck_count = finalizers
        .iter()
        .filter(|entry| entry.phase == "finalizer_stuck")
        .count();
    if stuck_count > 0 {
        return Some(super::Check {
            name: "fleet.finalizers".to_owned(),
            severity: super::CheckSeverity::Error,
            detail: format!("{stuck_count} stuck finalizer(s) require operator attention"),
        });
    }
    let terminating_count = finalizers
        .iter()
        .filter(|entry| entry.phase == "terminating")
        .count();
    if terminating_count > 0 {
        return Some(super::Check {
            name: "fleet.finalizers".to_owned(),
            severity: super::CheckSeverity::Warning,
            detail: format!("{terminating_count} attempt(s) still terminating"),
        });
    }
    None
}

pub(crate) fn check_live(base_url: &str) -> Vec<super::Check> {
    let client = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(HTTP_TIMEOUT_SECS))
        .timeout_read(std::time::Duration::from_secs(HTTP_TIMEOUT_SECS))
        .build();
    let url = format!("{base_url}/v1/snapshot");
    let raw = match client.get(&url).call().map(ureq::Response::into_string) {
        Ok(Ok(text)) => text,
        Ok(Err(err)) => {
            return vec![super::Check {
                name: "fleet.snapshot".to_owned(),
                severity: super::CheckSeverity::Error,
                detail: format!("failed to read {url}: {err}"),
            }];
        }
        Err(err) => {
            return vec![super::Check {
                name: "fleet.snapshot".to_owned(),
                severity: super::CheckSeverity::Error,
                detail: format!("cannot reach {url}: {err}"),
            }];
        }
    };
    let Some(snap) = kiln_ui_core::fleet_snapshot::parse_unified_snapshot_json(&raw, 0) else {
        return vec![super::Check {
            name: "fleet.snapshot".to_owned(),
            severity: super::CheckSeverity::Error,
            detail: format!("malformed snapshot payload from {url}"),
        }];
    };
    evaluate_snapshot_checks(&snap)
}
