use alloc::string::ToString;

fn invalid_input(field: &str, message: &str) -> super::SpecUpdateError {
    super::SpecUpdateError::InvalidInput {
        field: field.to_string(),
        message: message.to_string(),
    }
}

fn validate_bounded_text(
    field: &str,
    value: &str,
    max_bytes: usize,
    allow_whitespace: bool,
) -> Result<(), super::SpecUpdateError> {
    if value.is_empty() {
        return Err(invalid_input(field, "must not be empty"));
    }
    if value.len() > max_bytes {
        return Err(invalid_input(
            field,
            &alloc::format!("exceeds maximum length of {max_bytes} bytes"),
        ));
    }
    if value.trim() != value {
        return Err(invalid_input(
            field,
            "must not have leading or trailing whitespace",
        ));
    }
    if value.chars().any(char::is_control) {
        return Err(invalid_input(field, "must not contain control characters"));
    }
    if !allow_whitespace && value.chars().any(char::is_whitespace) {
        return Err(invalid_input(field, "must not contain whitespace"));
    }
    Ok(())
}

fn validate_condition_reason(reason: &str) -> Result<(), super::SpecUpdateError> {
    if reason.len() > super::MAX_CONDITION_REASON_BYTES {
        return Err(invalid_input(
            "reason",
            &alloc::format!(
                "exceeds maximum length of {} bytes",
                super::MAX_CONDITION_REASON_BYTES
            ),
        ));
    }
    if reason.chars().any(char::is_control) {
        return Err(invalid_input(
            "reason",
            "must not contain control characters",
        ));
    }
    Ok(())
}

fn find_degraded_reason(conditions: &[super::MachineCondition]) -> Option<alloc::string::String> {
    if let Some(cond) = conditions.iter().find(|c| {
        c.kind == super::MachineConditionKind::Degraded && c.status == super::ConditionStatus::True
    }) {
        return Some(if cond.reason.is_empty() {
            "machine marked degraded".to_string()
        } else {
            cond.reason.clone()
        });
    }
    if let Some(cond) = conditions.iter().find(|c| {
        c.kind == super::MachineConditionKind::SmokePassed
            && c.status == super::ConditionStatus::False
    }) {
        return Some(if cond.reason.is_empty() {
            "smoke check failed".to_string()
        } else {
            cond.reason.clone()
        });
    }
    None
}

// r[impl kiln.fleet.machine_drift.cas] r[impl kiln.fleet.machine_drift.cas.conflict]
/// Validate and apply a desired spec update, enforcing monotonic `spec_generation` CAS.
///
/// # Errors
/// Returns [`super::SpecUpdateError::InvalidInput`] for malformed fields or generation overflow,
/// and [`super::SpecUpdateError::GenerationConflict`] when `expected_generation` does not match
/// `current.map_or(0, |s| s.spec_generation)`.
pub fn apply_spec_update(
    current: Option<&super::MachineSpec>,
    req: &super::SpecUpdateRequest,
    now_ms: u64,
) -> Result<super::MachineSpec, super::SpecUpdateError> {
    validate_bounded_text(
        "machine",
        &req.machine,
        super::MAX_MACHINE_NAME_BYTES,
        false,
    )?;
    validate_bounded_text("target_rev", &req.target_rev, super::MAX_REV_BYTES, false)?;
    validate_bounded_text(
        "target_flake_ref",
        &req.target_flake_ref,
        super::MAX_FLAKE_REF_BYTES,
        true,
    )?;

    if let Some(existing) = current
        && existing.machine != req.machine
    {
        return Err(invalid_input(
            "machine",
            "request machine does not match existing spec machine",
        ));
    }

    let actual = current.map_or(0, |spec| spec.spec_generation);
    if let Some(expected) = req.expected_generation
        && expected != actual
    {
        return Err(super::SpecUpdateError::GenerationConflict { expected, actual });
    }

    let next_generation = actual
        .checked_add(1)
        .ok_or_else(|| invalid_input("spec_generation", "spec_generation overflow"))?;

    Ok(super::MachineSpec {
        machine: req.machine.clone(),
        target_rev: req.target_rev.clone(),
        target_flake_ref: req.target_flake_ref.clone(),
        spec_generation: next_generation,
        updated_ms: now_ms,
    })
}

// r[impl kiln.fleet.machine_drift.classify] r[impl kiln.fleet.machine_drift.drifted] r[impl kiln.fleet.machine_drift.degraded]
/// Purely classify machine drift from desired spec, observed status, staleness bound, and clock.
#[must_use]
pub fn classify_machine_drift(
    spec: Option<&super::MachineSpec>,
    status: Option<&super::MachineObservedStatus>,
    stale_after_ms: u64,
    now_ms: u64,
) -> super::MachineDriftState {
    let Some(spec) = spec else {
        return super::MachineDriftState::Unknown {
            reason: "missing machine spec".to_string(),
        };
    };
    let Some(status) = status else {
        return super::MachineDriftState::Unknown {
            reason: "missing observed status".to_string(),
        };
    };
    if status.machine != spec.machine {
        return super::MachineDriftState::Unknown {
            reason: "observed status machine mismatch".to_string(),
        };
    }

    let age_ms = now_ms.saturating_sub(status.reported_ms);
    if age_ms > stale_after_ms {
        return super::MachineDriftState::Unknown {
            reason: alloc::format!("observed status stale ({age_ms}ms > {stale_after_ms}ms)"),
        };
    }

    if let Some(reason) = find_degraded_reason(&status.conditions) {
        return super::MachineDriftState::Degraded { reason };
    }

    let is_rev_matching = status.observed_rev.as_deref() == Some(spec.target_rev.as_str());
    let is_generation_synced = status.observed_generation >= spec.spec_generation;
    let is_ready = status.conditions.iter().any(|c| {
        c.kind == super::MachineConditionKind::Ready && c.status == super::ConditionStatus::True
    });

    if is_rev_matching && is_generation_synced && is_ready {
        super::MachineDriftState::InSync {
            rev: spec.target_rev.clone(),
            generation: spec.spec_generation,
        }
    } else {
        super::MachineDriftState::Drifted {
            expected_rev: spec.target_rev.clone(),
            observed_rev: status.observed_rev.clone(),
            expected_generation: spec.spec_generation,
            observed_generation: status.observed_generation,
        }
    }
}

/// Insert or replace one machine condition by `kind`, enforcing bounds.
///
/// # Errors
/// Returns [`super::SpecUpdateError::InvalidInput`] if `condition.reason` fails validation or if
/// inserting a new condition would exceed [`super::MAX_CONDITIONS_PER_MACHINE`].
pub fn upsert_condition(
    status: &mut super::MachineObservedStatus,
    condition: super::MachineCondition,
) -> Result<(), super::SpecUpdateError> {
    validate_condition_reason(&condition.reason)?;

    if let Some(existing) = status
        .conditions
        .iter_mut()
        .find(|existing| existing.kind == condition.kind)
    {
        *existing = condition;
        return Ok(());
    }

    if status.conditions.len() >= super::MAX_CONDITIONS_PER_MACHINE {
        return Err(invalid_input(
            "conditions",
            &alloc::format!(
                "exceeds maximum of {} conditions per machine",
                super::MAX_CONDITIONS_PER_MACHINE
            ),
        ));
    }

    status.conditions.push(condition);
    Ok(())
}
