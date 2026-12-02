pub(super) fn exact_instance(
    instance: &kiln_adapter_lattice::worker::inspect::NativeInstance,
    work: &kiln_core::types::ContentId,
    attempt: &kiln_core::types::ContentId,
    fence: u64,
    request: &kiln_core::types::ContentId,
) -> bool {
    instance.work_id == work.as_str()
        && instance.attempt_id == attempt.as_str()
        && instance.fence == fence
        && instance.incarnation == request.as_str()
}

struct SealedRequest {
    digest: kiln_core::types::ContentId,
    request: serde_json::Value,
    bytes: Vec<u8>,
}

fn load_sealed_request(
    profile: &super::RuntimeEvidenceProfile,
    work_identity: &kiln_core::types::ContentId,
    attempt_identity: &kiln_core::types::ContentId,
    fence: u64,
) -> Result<SealedRequest, String> {
    let (works, attempts) = kiln_implementer::observation::ImplementationObservation::open(
        &profile.implementation_database,
    )
    .and_then(|owner| owner.dispatch_recovery_ledgers())
    .map_err(|_| "canonical attempt read unavailable")?;
    let works = works.ok_or("canonical work ledger unavailable")?;
    let attempts = attempts.ok_or("canonical attempt ledger unavailable")?;
    let attempt = attempts
        .get(attempt_identity)
        .ok_or("canonical attempt absent")?;
    if &attempt.work_identity != work_identity || attempt.fence != fence {
        return Err("canonical work/attempt/fence differ".into());
    }
    let work = works
        .current()
        .chain(works.superseded().iter())
        .find(|candidate| candidate.identity().is_ok_and(|id| &id == work_identity))
        .ok_or("canonical attempt work unavailable")?;
    let plan = attempts
        .dispatch_plan(attempt_identity)
        .ok_or("canonical native dispatch plan unavailable")?;
    if plan.execution.is_none() {
        return Err("attempt is not a native worker dispatch".into());
    }
    let plan_id = kiln_core::implementation::admit_dispatch_plan(work, attempt, plan)
        .map_err(|_| "canonical dispatch plan crossed")?;
    if attempt.dispatch.as_ref().is_none_or(|reservation| {
        reservation.plan != plan_id || reservation.provider_profile != plan.provider_profile
    }) {
        return Err("canonical native dispatch reservation crossed".into());
    }
    let seal = attempt
        .dispatch_request_binding
        .as_ref()
        .ok_or("native request seal unavailable")?;
    let request_path = profile.bound_input_directory.join(format!(
        "campaign-{}.request.json",
        attempt_identity.as_str()
    ));
    let bytes = super::bounded_file(&request_path, super::MAX_REQUEST_BYTES)?;
    let digest =
        kiln_core::types::ContentId::from_blake3_hex(blake3::hash(&bytes).to_hex().to_string())
            .map_err(|_| "native request digest invalid")?;
    seal.validate_for(attempt_identity, fence, &plan_id, &digest)
        .map_err(|_| "native request differs from canonical dispatch seal")?;
    let request: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "native request malformed")?;
    validate_request_envelope(&request, work_identity, attempt_identity, fence, plan)?;
    Ok(SealedRequest {
        digest,
        request,
        bytes,
    })
}

fn validate_request_envelope(
    request: &serde_json::Value,
    work_identity: &kiln_core::types::ContentId,
    attempt_identity: &kiln_core::types::ContentId,
    fence: u64,
    plan: &kiln_core::implementation::ImplementationDispatchPlan,
) -> Result<(), String> {
    if request.get("schema").and_then(serde_json::Value::as_str)
        != Some("lattice.implementation-attempt-run.v3")
        || request
            .pointer("/envelope/work_id")
            .and_then(serde_json::Value::as_str)
            != Some(work_identity.as_str())
        || request
            .pointer("/envelope/attempt_id")
            .and_then(serde_json::Value::as_str)
            != Some(attempt_identity.as_str())
        || request
            .pointer("/envelope/fence")
            .and_then(serde_json::Value::as_u64)
            != Some(fence)
        || request
            .pointer("/envelope/worker_profile")
            .and_then(serde_json::Value::as_str)
            != plan
                .execution
                .as_ref()
                .and_then(|execution| execution.native_request_profile.as_ref())
                .map(kiln_core::types::ContentId::as_str)
    {
        return Err("native request differs from exact owner attempt generation".into());
    }
    Ok(())
}

/// Read one exact canonical owner seal, frozen native request, and native inspect
/// projection. A missing seal or frozen request is an unavailable read, not a
/// substitute receipt. The native producer does not claim live host/replica state.
pub fn read_lattice(
    profile: &super::RuntimeEvidenceProfile,
    work_identity: &kiln_core::types::ContentId,
    attempt_identity: &kiln_core::types::ContentId,
    fence: u64,
) -> Result<super::RuntimeEvidence, String> {
    if fence == 0 || profile.schema != super::PROFILE_SCHEMA {
        return Err("native runtime attempt fence or profile invalid".into());
    }
    let sealed = load_sealed_request(profile, work_identity, attempt_identity, fence)?;
    // The guarded worker created this immutable name before native dispatch.
    // It is not a generic observation directory: both owner seal and bytes agree.
    let transport: kiln_adapter_lattice::worker::WorkerTransportProfile =
        serde_json::from_slice(&super::bounded_file(
            &profile.transport_profile,
            super::MAX_TRANSPORT_PROFILE_BYTES,
        )?)
        .map_err(|_| "native transport profile malformed")?;
    let frozen = transport
        .output_directory
        .join(format!("request-{}.json", sealed.digest.as_str()));
    if super::bounded_file(&frozen, super::MAX_REQUEST_BYTES)? != sealed.bytes {
        return Err("frozen native request differs from canonical sealed bytes".into());
    }
    let mut inventory =
        kiln_adapter_lattice::worker::inspect::inspect(&profile.transport_profile, &frozen)?;
    if inventory.profile.revision
        != sealed
            .request
            .pointer("/envelope/worker_profile")
            .and_then(serde_json::Value::as_str)
            .ok_or("native request profile unavailable")?
    {
        return Err("native profile generation crossed".into());
    }
    if inventory.instance.as_ref().is_some_and(|instance| {
        !exact_instance(
            instance,
            work_identity,
            attempt_identity,
            fence,
            &sealed.digest,
        )
    }) {
        return Err("native instance crossed the exact owner attempt".into());
    }
    let model_requests = inventory.take_model_requests()?;
    let agent_lineage = inventory.take_agent_lineage();
    let is_animus_selected = sealed
        .request
        .get("animus_implementation")
        .is_some_and(serde_json::Value::is_object);
    if is_animus_selected
        == matches!(
            agent_lineage,
            kiln_adapter_lattice::worker::inspect::AgentLineage::Unsupported
        )
    {
        return Err("native harness differs from the sealed request".into());
    }
    Ok(super::RuntimeEvidence {
        schema: super::EVIDENCE_SCHEMA,
        work_identity: work_identity.clone(),
        attempt_identity: attempt_identity.clone(),
        fence,
        request_identity: sealed.digest,
        profile: inventory.profile,
        worker: inventory.instance,
        model_requests,
        agent_lineage,
    })
}
