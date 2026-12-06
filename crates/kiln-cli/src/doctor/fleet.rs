const HTTP_TIMEOUT_SECS: u64 = 3;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MachineSnapshot {
    pub(crate) name: String,
    pub(crate) drift_state: Option<String>,
    pub(crate) pause_reason: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FinalizerSnapshot {
    pub(crate) phase: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FleetSnapshot {
    pub(crate) head_rv: u64,
    pub(crate) machines: Vec<MachineSnapshot>,
    pub(crate) claim_count: usize,
    pub(crate) work_count: usize,
    pub(crate) finalizers: Vec<FinalizerSnapshot>,
}

fn parse_unified_snapshot_json(raw: &str) -> Option<FleetSnapshot> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let machines_val = value.get("machines")?;
    let mut machines = machines_val
        .get("machines")
        .and_then(serde_json::Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter(|m| m.is_object())
                .map(|m| MachineSnapshot {
                    name: m
                        .get("machine")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("unknown")
                        .to_owned(),
                    drift_state: m
                        .get("drift")
                        .and_then(|d| d.get("state"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    pause_reason: m
                        .get("pause")
                        .and_then(|p| p.get("Paused"))
                        .and_then(|p| p.get("reason"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if let Some(drift_map) = value.get("drift").and_then(serde_json::Value::as_object) {
        for machine in &mut machines {
            if machine.drift_state.is_none()
                && let Some(state) = drift_map
                    .get(&machine.name)
                    .and_then(|entry| entry.get("drift"))
                    .and_then(|d| d.get("state"))
                    .and_then(serde_json::Value::as_str)
            {
                machine.drift_state = Some(state.to_owned());
            }
        }
    }
    let claim_count = value
        .get("claims")
        .and_then(|c| c.get("claims"))
        .and_then(serde_json::Value::as_array)
        .map_or(0, |arr| arr.iter().filter(|c| c.is_object()).count());
    let work_count = value.get("work").map_or(0, |work| {
        let ranked = work
            .get("ranked")
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len);
        let blocked = work
            .get("blocked")
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len);
        ranked.saturating_add(blocked)
    });
    let finalizers = value
        .get("finalizers")
        .and_then(serde_json::Value::as_object)
        .map(|map| {
            map.values()
                .filter_map(|state| {
                    let phase_obj = state.get("phase")?;
                    let phase = phase_obj
                        .get("phase")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("unknown")
                        .to_owned();
                    Some(FinalizerSnapshot { phase })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let head_rv = value
        .get("head_rv")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    Some(FleetSnapshot {
        head_rv,
        machines,
        claim_count,
        work_count,
        finalizers,
    })
}

/// Purely evaluate a live [`FleetSnapshot`] into structured Fleet health,
/// drift, pause, and finalizer diagnostic checks.
#[must_use]
pub(crate) fn evaluate_snapshot_checks(snap: &FleetSnapshot) -> Vec<super::Check> {
    let mut checks = Vec::with_capacity(2 + snap.machines.len().saturating_mul(2));
    checks.push(super::Check {
        name: "fleet.snapshot".to_owned(),
        severity: super::CheckSeverity::Ok,
        detail: format!(
            "rv={} machines={} claims={} work={}",
            snap.head_rv,
            snap.machines.len(),
            snap.claim_count,
            snap.work_count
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

fn machine_drift_check(machine: &MachineSnapshot) -> Option<super::Check> {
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

fn finalizers_check(finalizers: &[FinalizerSnapshot]) -> Option<super::Check> {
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
    let Some(snap) = parse_unified_snapshot_json(&raw) else {
        return vec![super::Check {
            name: "fleet.snapshot".to_owned(),
            severity: super::CheckSeverity::Error,
            detail: format!("malformed snapshot payload from {url}"),
        }];
    };
    evaluate_snapshot_checks(&snap)
}
