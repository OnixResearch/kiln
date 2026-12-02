//! Pure machine census projection, occupancy filtering, expired-claim selection,
//! and bounded dispatch-tick summarization.

fn unavailable_slot_error(code: &str, detail: &str) -> serde_json::Value {
    serde_json::json!({
        "class": "unavailable",
        "code": code,
        "detail": detail,
    })
}

fn herdr_failure_error(failure: &kiln_adapter_herdr::HerdrFailure) -> serde_json::Value {
    serde_json::json!({
        "class": failure.class.as_str(),
        "code": failure.code,
        "detail": failure.detail,
    })
}

fn build_available_slots(
    machine: &kiln_adapter_herdr::HerdrMachine,
    counts: &kiln_adapter_herdr::KindCounts,
) -> serde_json::Value {
    let mut slots = serde_json::Map::new();
    for agent in &machine.agents {
        let used = counts.get(&agent.kind).copied().unwrap_or(0);
        let capacity = agent.slots;
        slots.insert(
            agent.kind.as_str().to_owned(),
            serde_json::json!({
                "used": used,
                "capacity": capacity,
                "free": capacity.saturating_sub(used),
            }),
        );
    }
    for (kind, used) in counts {
        if !slots.contains_key(kind.as_str()) {
            let capacity = machine.slots(*kind);
            slots.insert(
                kind.as_str().to_owned(),
                serde_json::json!({
                    "used": used,
                    "capacity": capacity,
                    "free": capacity.saturating_sub(*used),
                }),
            );
        }
    }
    serde_json::Value::Object(slots)
}

fn project_reporting_slots(
    machine: &kiln_adapter_herdr::HerdrMachine,
    load: Option<&kiln_adapter_herdr::MachineLoad>,
) -> (bool, Option<serde_json::Value>, Option<serde_json::Value>) {
    match load {
        Some(kiln_adapter_herdr::MachineLoad::Available(counts)) => {
            (true, Some(build_available_slots(machine, counts)), None)
        }
        Some(kiln_adapter_herdr::MachineLoad::Unavailable(failure)) => {
            (false, None, Some(herdr_failure_error(failure)))
        }
        None => (
            false,
            None,
            Some(unavailable_slot_error(
                "occupancy_not_observed",
                "per-kind occupancy has not been observed yet",
            )),
        ),
    }
}

/// Project one machine's health, per-kind slot occupancy, and explicit error.
///
/// Unreachable or unconfigured machines NEVER project `0/0` idle slots:
/// `slots` is `None` (`null`) whenever health is `"unavailable"`.
#[must_use]
pub fn project_machine_slots(
    state: &str,
    inventory_machine: Option<&kiln_adapter_herdr::HerdrMachine>,
    load: Option<&kiln_adapter_herdr::MachineLoad>,
    herdr_configured: bool,
) -> (bool, Option<serde_json::Value>, Option<serde_json::Value>) {
    let Some(machine) = inventory_machine else {
        return (
            false,
            None,
            Some(unavailable_slot_error(
                "placement_not_configured",
                "machine is not configured in herdr inventory",
            )),
        );
    };
    if !herdr_configured && load.is_none() {
        return (
            false,
            None,
            Some(unavailable_slot_error(
                "herdr_unconfigured",
                "herdr inventory is not attached or dispatch is disabled",
            )),
        );
    }
    match state {
        "reporting" => project_reporting_slots(machine, load),
        "unreachable" => match load {
            Some(kiln_adapter_herdr::MachineLoad::Unavailable(failure)) => {
                (false, None, Some(herdr_failure_error(failure)))
            }
            _ => (
                false,
                None,
                Some(unavailable_slot_error(
                    "herdr_unreachable",
                    "herdr did not answer on this machine",
                )),
            ),
        },
        "stale" => (
            false,
            None,
            Some(unavailable_slot_error(
                "observation_stale",
                "machine occupancy observation exceeded its stale window",
            )),
        ),
        _ => (
            false,
            None,
            Some(unavailable_slot_error(
                "not_reporting",
                "machine has not reported occupancy yet",
            )),
        ),
    }
}

/// Project static inventory metadata for one configured machine.
#[must_use]
pub fn project_inventory_machine(machine: &kiln_adapter_herdr::HerdrMachine) -> serde_json::Value {
    let repositories: Vec<&str> = machine.repositories.keys().map(String::as_str).collect();
    let agents: Vec<serde_json::Value> = machine
        .agents
        .iter()
        .map(|entry| {
            serde_json::json!({
                "kind": entry.kind.as_str(),
                "slots": entry.slots,
            })
        })
        .collect();
    serde_json::json!({
        "herdr_machine": machine.herdr_machine,
        "ssh_target": machine.ssh_target,
        "worktree_root": machine.worktree_root,
        "repositories": repositories,
        "agents": agents,
    })
}

/// Return an occupancy snapshot containing only non-draining machines.
#[must_use]
pub fn filter_draining_occupancy(
    occupancy: &kiln_adapter_herdr::Occupancy,
    controls: &super::model::FleetControls,
) -> kiln_adapter_herdr::Occupancy {
    kiln_adapter_herdr::Occupancy {
        machines: occupancy
            .machines
            .iter()
            .filter(|(label, _)| !controls.is_draining(label))
            .map(|(label, load)| (label.clone(), load.clone()))
            .collect(),
        pressure: occupancy
            .pressure
            .iter()
            .filter(|(label, _)| !controls.is_draining(label))
            .map(|(label, reading)| (label.clone(), reading.clone()))
            .collect(),
    }
}

/// Select recently expired (or overdue-open) claims, newest-expired first,
/// bounded by `limit`.
#[must_use]
pub fn select_expired_claims(
    claims: &std::collections::BTreeMap<kiln_types::ContentId, kiln_fleet_core::FleetClaim>,
    now_ms: u64,
    limit: impl TryInto<u64>,
) -> (Vec<kiln_fleet_core::FleetClaim>, bool) {
    let mut expired: Vec<(u64, &kiln_fleet_core::FleetClaim)> = claims
        .values()
        .filter_map(|claim| match claim.state {
            kiln_fleet_core::ClaimState::Expired { at_ms } => Some((at_ms, claim)),
            kiln_fleet_core::ClaimState::Open if claim.expires_ms <= now_ms => {
                Some((claim.expires_ms, claim))
            }
            kiln_fleet_core::ClaimState::Open | kiln_fleet_core::ClaimState::Released { .. } => {
                None
            }
        })
        .collect();
    expired.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.identity.as_str().cmp(right.1.identity.as_str()))
    });
    let bounded_limit = match limit.try_into() {
        Ok(raw) => match usize::try_from(raw) {
            Ok(converted) => converted,
            Err(_) => expired.len(),
        },
        Err(_) => 0,
    };
    let is_truncated = expired.len() > bounded_limit;
    let rows = expired
        .into_iter()
        .take(bounded_limit)
        .map(|(_, claim)| claim.clone())
        .collect();
    (rows, is_truncated)
}

/// Project one [`kiln_fleet_core::ForeignClaim`] for `/v1/claims?include=foreign`.
#[must_use]
pub fn project_foreign_claim(
    claim: &kiln_fleet_core::ForeignClaim,
    now_ms: u64,
) -> serde_json::Value {
    serde_json::json!({
        "scope": claim.scope,
        "scope_text": claim.scope.text(),
        "message_id": claim.message_id,
        "author": claim.author,
        "holder": claim.author,
        "date_unix_ms": claim.date_unix_ms,
        "age_ms": now_ms.saturating_sub(claim.date_unix_ms),
        "stale_after_ms": kiln_fleet_core::FOREIGN_CLAIM_STALE_MS,
        "mirror_status": "foreign",
    })
}

fn non_negative_count_to_usize(value: impl TryInto<u64>) -> usize {
    match value.try_into() {
        Ok(raw) => match usize::try_from(raw) {
            Ok(converted) => converted,
            Err(_) => usize::from(u16::MAX),
        },
        Err(_) => 0,
    }
}

/// Summarize one dispatch tick with bounded deferral rows and reason counts.
#[must_use]
pub fn summarize_tick(
    ticked_at_ms: u64,
    free_slots: u32,
    planned_count: impl TryInto<u64>,
    performed_count: impl TryInto<u64>,
    deferred_items: Vec<super::model::DeferredItem>,
) -> super::model::TickSummary {
    let mut deferral_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    for item in &deferred_items {
        let count = deferral_counts.entry(item.reason.clone()).or_insert(0);
        *count = count.saturating_add(1);
    }
    let deferred_count = deferred_items.len();
    let deferred = deferred_items
        .into_iter()
        .take(super::model::MAX_DEFERRED_ITEMS)
        .collect();
    super::model::TickSummary {
        ticked_at_ms,
        free_slots,
        planned_count: non_negative_count_to_usize(planned_count),
        performed_count: non_negative_count_to_usize(performed_count),
        deferred_count,
        deferred,
        deferral_counts,
    }
}
