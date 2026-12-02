use alloc::string::ToString;

fn validate_move_inputs(
    source: &super::GuestMoveSource,
    request: &super::GuestMoveRequest,
    destination: &super::DestinationAdmission,
    active_source_moves: &[crate::types::ContentId],
) -> crate::types::CoreResult<()> {
    request.validate()?;
    source.attempt.validate()?;
    source.session.validate()?;
    source.vm.validate()?;
    source.work.validate()?;
    source.profile.validate("guest_move.source.profile")?;
    destination
        .profile
        .validate("guest_move.destination.profile")?;
    if !crate::support::bounded_token(&source.source_host, super::MAX_GUEST_MOVE_HOST_BYTES)
        || !crate::support::bounded_token(&destination.host, super::MAX_GUEST_MOVE_HOST_BYTES)
    {
        return Err(crate::support::refusal(
            "guest_move_host",
            "guest_move.host",
            "source and destination host labels must be bounded tokens",
        ));
    }
    if source.kind != super::GuestSourceKind::Guest {
        return Err(crate::support::refusal(
            "guest_move_non_guest",
            "guest_move.source",
            "only Cloud Hypervisor guest attempts can be moved; host processes are refused",
        ));
    }
    if source.state != super::GuestRunState::Running {
        return Err(crate::support::refusal(
            "guest_move_not_running",
            "guest_move.source",
            "running guest move requires an actively running guest attempt",
        ));
    }
    if source.unresolved_prior_move
        || active_source_moves
            .iter()
            .any(|id| id == &source.attempt || id == &source.session)
    {
        return Err(crate::support::refusal(
            "guest_move_duplicate_source",
            "guest_move.source",
            "source attempt or session already has an active or unresolved guest move",
        ));
    }
    validate_matching_destination(source, request, destination)
}

fn validate_matching_destination(
    source: &super::GuestMoveSource,
    request: &super::GuestMoveRequest,
    destination: &super::DestinationAdmission,
) -> crate::types::CoreResult<()> {
    if source.fence == 0
        || source.placement_version == 0
        || request.attempt != source.attempt
        || request.session != source.session
        || request.fence != source.fence
        || request.placement_version != source.placement_version
    {
        return Err(crate::support::refusal(
            "guest_move_stale",
            "guest_move.fence",
            "attempt, session, fence, or placement version does not match current owned state",
        ));
    }
    if request.destination == source.source_host {
        return Err(crate::support::refusal(
            "guest_move_same_host",
            "guest_move.destination",
            "destination host must differ from the source host",
        ));
    }
    if destination.host != request.destination
        || destination.draining
        || !destination.has_free_capacity
        || !destination.disk_ready
        || destination.profile != source.profile
    {
        return Err(crate::support::refusal(
            "guest_move_incompatible_destination",
            "guest_move.destination",
            "destination host is draining, lacks capacity/disk, or fails guest compatibility profile admission",
        ));
    }
    Ok(())
}

fn derive_plan_identity(
    source: &super::GuestMoveSource,
    request: &super::GuestMoveRequest,
    target_placement_version: u64,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut plan_bytes = alloc::vec::Vec::new();
    for field in [
        super::GUEST_MOVE_PLAN_SCHEMA,
        source.attempt.as_str(),
        source.session.as_str(),
        source.vm.as_str(),
        source.work.as_str(),
        &source.source_host,
        &request.destination,
        &source.profile.vmm_version,
        source.profile.vmm_binary.as_str(),
        source.profile.kernel.as_str(),
        source.profile.initrd.as_str(),
        source.profile.cpu_profile.as_str(),
        source.profile.memory_backing.as_str(),
        source.profile.devices.as_str(),
    ] {
        crate::support::push_field(&mut plan_bytes, field, "guest_move.plan")?;
    }
    plan_bytes.extend_from_slice(&source.work_revision.to_be_bytes());
    plan_bytes.extend_from_slice(&source.fence.to_be_bytes());
    plan_bytes.extend_from_slice(&source.placement_version.to_be_bytes());
    plan_bytes.extend_from_slice(&target_placement_version.to_be_bytes());
    plan_bytes.extend_from_slice(&source.profile.vcpus.to_be_bytes());
    plan_bytes.extend_from_slice(&source.profile.memory_mib.to_be_bytes());
    crate::support::content_identity(&plan_bytes)
}

// r[impl kiln.sdlc.guest_move]
pub fn plan_guest_move(
    source: &super::GuestMoveSource,
    request: &super::GuestMoveRequest,
    destination: &super::DestinationAdmission,
    active_source_moves: &[crate::types::ContentId],
) -> crate::types::CoreResult<super::GuestMovePlan> {
    validate_move_inputs(source, request, destination, active_source_moves)?;
    let target_placement_version = source.placement_version.checked_add(1).ok_or_else(|| {
        crate::support::refusal(
            "guest_move_placement_overflow",
            "guest_move.placement_version",
            "placement version overflow",
        )
    })?;
    let plan_identity = derive_plan_identity(source, request, target_placement_version)?;

    let mut steps = alloc::vec::Vec::with_capacity(super::GuestMoveStepKind::ORDERED.len());
    for kind in super::GuestMoveStepKind::ORDERED {
        let mut step_bytes = alloc::vec::Vec::new();
        crate::support::push_field(
            &mut step_bytes,
            super::GUEST_MOVE_STEP_SCHEMA,
            "guest_move.step",
        )?;
        crate::support::push_field(&mut step_bytes, plan_identity.as_str(), "guest_move.step")?;
        step_bytes.extend_from_slice(&kind.index().to_be_bytes());
        crate::support::push_field(&mut step_bytes, kind.as_str(), "guest_move.step")?;
        steps.push(super::PlannedGuestMoveStep {
            kind,
            identity: crate::support::content_identity(&step_bytes)?,
            status: super::GuestMoveStepStatus::Pending,
            evidence: None,
            diagnostic: None,
        });
    }

    Ok(super::GuestMovePlan {
        schema: super::GUEST_MOVE_PLAN_SCHEMA.to_string(),
        identity: plan_identity,
        request: request.clone(),
        source_host: source.source_host.clone(),
        target_placement_version,
        vm: source.vm.clone(),
        work: source.work.clone(),
        work_revision: source.work_revision,
        profile: source.profile.clone(),
        steps,
    })
}
