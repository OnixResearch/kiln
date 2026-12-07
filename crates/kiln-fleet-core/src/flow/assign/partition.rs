/// Conservative claim coverage: stop at the first glob segment; an unknown
/// scope must never be taken as evidence of independence.
#[must_use]
pub fn work_scopes(
    work: &crate::implementation::ImplementationWork,
) -> alloc::vec::Vec<crate::FleetScope> {
    let whole = || crate::parse_scope(&work.repository, crate::WHOLE_REPOSITORY_PATH).ok();
    if work.permitted_paths.is_empty() {
        return whole().into_iter().collect();
    }
    let scopes: alloc::collections::BTreeSet<_> = work
        .permitted_paths
        .iter()
        .filter_map(|path| {
            let prefix = path
                .split('/')
                .take_while(|segment| !segment.contains(['*', '?', '[', '{', '\\']));
            let end = prefix
                .map(|segment| segment.len().saturating_add(1))
                .sum::<usize>()
                .saturating_sub(1);
            path.get(..end)
                .and_then(|prefix| crate::parse_scope(&work.repository, prefix).ok())
                .or_else(whole)
        })
        .collect();
    scopes.into_iter().collect()
}

/// Resolve exact current, undispatched attempt and work facts from the existing owner ledgers.
pub fn split_work<'work, 'attempt>(
    work: &'work crate::implementation::WorkLedger,
    attempts: &'attempt crate::implementation::AttemptLedger,
    unit: &super::SplitUnit,
    now_ms: u64,
) -> crate::types::CoreResult<(
    &'work crate::implementation::ImplementationWork,
    &'attempt crate::implementation::ImplementationAttempt,
)> {
    let stale = || {
        crate::support::refusal(
            "fleet_placement_stale",
            "units",
            "split requires an exact current claimed attempt and work revision",
        )
    };
    let attempt = attempts
        .get(&unit.attempt)
        .filter(|a| attempts.is_current(&a.identity, unit.fence, now_ms))
        .ok_or_else(stale)?;
    if attempt.phase != crate::implementation::AttemptPhase::Claimed
        || attempt.dispatch.is_some()
        || attempt.workflow.is_some()
        || attempts.dispatch_plan(&attempt.identity).is_some()
        || attempts
            .unresolved()
            .any(|prior| prior.canonical_key == attempt.canonical_key)
    {
        return Err(crate::support::refusal(
            "fleet_placement_source",
            "units",
            "reserved, executing or unresolved attempts cannot be split",
        ));
    }
    let work_record = work.get(&attempt.canonical_key).ok_or_else(stale)?;
    if work_record.revision != attempt.work_revision
        || work_record.identity()? != attempt.work_identity
    {
        return Err(stale());
    }
    if !work_record
        .permitted_effects
        .contains(crate::implementation::INTERACTIVE_AGENT_EFFECT)
    {
        return Err(crate::support::refusal(
            "fleet_placement_source",
            "units",
            "work does not admit interactive dispatch",
        ));
    }
    check_split_dependencies(work, attempts, work_record, attempt)?;
    Ok((work_record, attempt))
}

/// Check that the exact work still has independent admission at launch time.
pub fn check_split_dependencies(
    work: &crate::implementation::WorkLedger,
    attempts: &crate::implementation::AttemptLedger,
    work_record: &crate::implementation::ImplementationWork,
    attempt: &crate::implementation::ImplementationAttempt,
) -> crate::types::CoreResult<()> {
    if work.get(&attempt.canonical_key).is_none_or(|current| {
        current.revision != attempt.work_revision
            || current.identity().ok().as_ref() != Some(&attempt.work_identity)
    }) {
        return Err(crate::support::refusal(
            "fleet_placement_stale",
            "units",
            "work revision changed after placement admission",
        ));
    }
    if !matches!(
        work.eligibility_of(&attempt.canonical_key),
        Some(crate::implementation::Eligibility::Ready)
    ) || work_record.dependencies.iter().any(|dependency| {
        !attempts.attempts().any(|done| {
            &done.work_identity == dependency
                && done.phase == crate::implementation::AttemptPhase::Verified
                && done.verification.is_some()
                && work
                    .get(&done.canonical_key)
                    .is_some_and(|current| current.revision == done.work_revision)
                && attempts
                    .authorize_publication(&done.identity, done.fence)
                    .is_ok()
        })
    }) {
        return Err(crate::support::refusal(
            "fleet_placement_dependencies",
            "units",
            "split units must be independently eligible with all exact prerequisites already verified",
        ));
    }
    Ok(())
}

// r[impl kiln.sdlc.workload_placement]
/// Bind provider-selected native plans to exact work/attempt lineage. The
/// provider checks the actual destination and available capacity independently.
pub fn plan_split<'a>(
    units: impl IntoIterator<
        Item = (
            &'a super::SplitUnit,
            &'a crate::implementation::ImplementationWork,
            &'a crate::implementation::ImplementationAttempt,
            &'a crate::implementation::ImplementationDispatchPlan,
        ),
    >,
) -> crate::types::CoreResult<super::SplitPlan> {
    let mut planned: alloc::vec::Vec<super::PlannedUnit> =
        alloc::vec::Vec::with_capacity(super::MAX_SPLIT_UNITS);
    let mut bytes = alloc::vec::Vec::new();
    crate::support::push_field(&mut bytes, super::SPLIT_SCHEMA, "plan")?;
    for (unit, work, attempt, plan) in units {
        if planned.len() >= super::MAX_SPLIT_UNITS {
            return Err(crate::support::refusal(
                "fleet_placement_units",
                "units",
                "split requires 2–16 units",
            ));
        }
        let planned_unit = build_planned_unit(
            UnitCandidate {
                unit,
                work,
                attempt,
                plan,
            },
            &planned,
            &mut bytes,
        )?;
        planned.push(planned_unit);
    }
    Ok(super::SplitPlan {
        identity: crate::support::content_identity(&bytes)?,
        units: planned,
    })
}

struct UnitCandidate<'a> {
    unit: &'a super::SplitUnit,
    work: &'a crate::implementation::ImplementationWork,
    attempt: &'a crate::implementation::ImplementationAttempt,
    plan: &'a crate::implementation::ImplementationDispatchPlan,
}

fn build_planned_unit(
    cand: UnitCandidate<'_>,
    prior_units: &[super::PlannedUnit],
    bytes: &mut impl core::iter::Extend<u8>,
) -> crate::types::CoreResult<super::PlannedUnit> {
    let UnitCandidate {
        unit,
        work,
        attempt,
        plan,
    } = cand;
    if unit.attempt != attempt.identity || unit.fence != attempt.fence {
        return Err(crate::support::refusal(
            "fleet_placement_stale",
            "units",
            "split request differs from the exact provider attempt and fence",
        ));
    }
    let scopes = work_scopes(work);
    if scopes.is_empty()
        || scopes.len() > super::MAX_SPLIT_PATHS
        || scopes
            .iter()
            .any(|scope| scope.path_text() == crate::WHOLE_REPOSITORY_PATH)
    {
        return Err(crate::support::refusal(
            "fleet_placement_overlap",
            "units",
            "each split unit needs a bounded, non-whole-repository scope",
        ));
    }
    if prior_units
        .iter()
        .flat_map(|entry| &entry.scopes)
        .any(|prior| scopes.iter().any(|scope| crate::overlaps(prior, scope)))
    {
        return Err(crate::support::refusal(
            "fleet_placement_overlap",
            "units",
            "split unit scopes overlap",
        ));
    }
    if plan.provider_profile.as_str() != crate::implementation::INTERACTIVE_PROVIDER_PROFILE
        || plan.execution.is_some()
    {
        return Err(crate::support::refusal(
            "fleet_placement_source",
            "units",
            "split requires the native interactive provider plan",
        ));
    }
    let dispatch_plan = crate::implementation::admit_dispatch_plan(work, attempt, plan)?;
    crate::support::push_field(bytes, unit.attempt.as_str(), "attempt")?;
    bytes.extend(unit.fence.to_be_bytes());
    crate::support::push_field(bytes, &unit.destination, "destination")?;
    crate::support::push_field(bytes, dispatch_plan.as_str(), "dispatch_plan")?;
    Ok(super::PlannedUnit {
        attempt: unit.attempt.clone(),
        fence: unit.fence,
        destination: unit.destination.clone(),
        work: attempt.work_identity.clone(),
        work_revision: attempt.work_revision,
        scopes,
        dependencies: work.dependencies.clone(),
        dispatch_plan,
    })
}
