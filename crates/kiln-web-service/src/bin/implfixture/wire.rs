// r[impl kiln.source.projection.route.scenario.dispatch]
pub(super) fn bind_execution(
    flags: &std::collections::BTreeMap<String, String>,
) -> Result<serde_json::Value, String> {
    const ROUTE: &str = kiln_adapter_lattice::projected_workspace::ROUTE_FLAG;
    let mut expected = vec![
        "--database",
        "--enrollment",
        "--attempt",
        "--fence",
        "--worker-request",
        "--dispatch-plan-template",
    ];
    if flags.contains_key(ROUTE) {
        expected.push(ROUTE);
    }
    super::exact_flags(flags, &expected)?;
    let projected = load_projected_route(flags, ROUTE)?;
    let enrollment: kiln_core::implementation::Enrollment =
        super::read_json(&super::required(flags, "--enrollment")?)?;
    let attempt_raw = flags.get("--attempt").ok_or("--attempt required")?;
    let attempt = kiln_core::types::ContentId::from_blake3_hex(attempt_raw.clone())
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    let fence = flags
        .get("--fence")
        .ok_or("--fence required")?
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or("fence must be positive")?;
    let mut owner = kiln_implementer::Implementer::open(
        &super::required(flags, "--database")?,
        enrollment.clone(),
    )?;
    owner.select_local_operator("operator")?;
    let now = kiln_web_service::host::wall_ms();
    let actual = owner.authorize_current(&attempt, fence, now)?;
    let work = owner
        .work()?
        .current()
        .find(|w| w.identity().is_ok_and(|id| id == actual.work_identity))
        .cloned()
        .ok_or("attempt work is not current")?;
    super::fixture_scope(&work, &enrollment)?;
    let mut request: serde_json::Value =
        super::read_json(&super::required(flags, "--worker-request")?)?;
    let route_identity =
        validate_worker_request(&request, &work, &actual, projected.as_ref(), now)?;
    let policy = bind_policy_digest(&mut owner, &work, &mut request)?;
    super::bindplan::attach_plan_and_reserve(
        &mut owner,
        flags,
        (&work, &actual, &policy, &route_identity),
        &mut request,
        projected,
    )
}

fn load_projected_route(
    flags: &std::collections::BTreeMap<String, String>,
    route_flag: &str,
) -> Result<Option<kiln_core::projection::materialization::ProjectedWorkspaceRoute>, String> {
    match flags.get(route_flag) {
        Some(path) => {
            let route: kiln_core::projection::materialization::ProjectedWorkspaceRoute =
                super::read_json(std::path::Path::new(path))?;
            route.verify().map_err(|diagnostics| {
                format!("projected workspace route is invalid: {diagnostics:?}")
            })?;
            Ok(Some(route))
        }
        None => Ok(None),
    }
}

fn validate_worker_request(
    request: &serde_json::Value,
    work: &kiln_core::implementation::ImplementationWork,
    actual: &kiln_core::implementation::ImplementationAttempt,
    projected: Option<&kiln_core::projection::materialization::ProjectedWorkspaceRoute>,
    now: u64,
) -> Result<String, String> {
    if request.get("schema").and_then(serde_json::Value::as_str)
        != Some("lattice.implementation-attempt-run.v3")
    {
        return Err(
            "worker request must be a native prepared lattice.implementation-attempt-run.v3 request"
                .into(),
        );
    }
    if request.get("dispatch_plan").is_some() {
        return Err("prepared fixture request already names a dispatch plan; bind it once".into());
    }
    let envelope = request
        .get("envelope")
        .and_then(serde_json::Value::as_object)
        .ok_or("request envelope missing")?;
    validate_request_envelope(envelope, work, actual)?;
    let expires = request
        .get("expires_at_ms")
        .and_then(serde_json::Value::as_u64)
        .ok_or("prepared request expiry missing")?;
    let expected_expiry = actual
        .lease_until_ms
        .min(actual.claimed_at_ms.saturating_add(180_000));
    if expires != expected_expiry || expires <= now {
        return Err(
            "prepared request expiry differs from current claim lease and fixture window".into(),
        );
    }
    super::rules::validate_request_grants(request, envelope, projected)
}

fn validate_request_envelope(
    envelope: &serde_json::Map<String, serde_json::Value>,
    work: &kiln_core::implementation::ImplementationWork,
    actual: &kiln_core::implementation::ImplementationAttempt,
) -> Result<(), String> {
    let acceptance = kiln_core::implementation::acceptance_digest(work)
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    for (key, expected) in [
        ("work_id", actual.work_identity.as_str().to_owned()),
        ("work_version", actual.work_revision.to_string()),
        ("attempt_id", actual.identity.as_str().to_owned()),
        ("fence", actual.fence.to_string()),
        ("repository", work.repository.clone()),
        ("task_spec_digest", acceptance.as_str().to_owned()),
        (
            "verification_profile",
            work.verification_profile.as_str().to_owned(),
        ),
    ] {
        let got = envelope
            .get(key)
            .ok_or_else(|| format!("request envelope lacks {key}"))?;
        let is_match = if key == "work_version" || key == "fence" {
            got.as_u64().is_some_and(|n| n.to_string() == expected)
        } else {
            got.as_str() == Some(expected.as_str())
        };
        if !is_match {
            return Err(format!(
                "prepared request {key} differs from actual admitted work/attempt"
            ));
        }
    }
    let source = work
        .aliases
        .iter()
        .find(|s| matches!(s.kind, kiln_core::implementation::WorkSourceKind::CairnTask))
        .ok_or("scripted fixture requires canonical Cairn source")?;
    for (key, val) in [
        ("source_kind", "cairn_task".to_owned()),
        ("source_id", source.native_id.clone()),
        ("readiness_snapshot", source.version.as_str().to_owned()),
    ] {
        if envelope.get(key).and_then(serde_json::Value::as_str) != Some(val.as_str()) {
            return Err(format!("request {key} differs from admitted source"));
        }
    }
    let base = work
        .base
        .as_ref()
        .ok_or("fixture work lacks its exact source base")?;
    if envelope.get("base").and_then(serde_json::Value::as_str) != Some(base.native_id.as_str()) {
        return Err("prepared request base differs from actual canonical work".into());
    }
    Ok(())
}

fn bind_policy_digest(
    owner: &mut kiln_implementer::Implementer,
    work: &kiln_core::implementation::ImplementationWork,
    request: &mut serde_json::Value,
) -> Result<kiln_core::types::ContentId, String> {
    let admission = owner.admission_snapshot()?;
    if admission.policy.as_ref() != Some(&super::admit::local_policy(work)?) {
        return Err("current admission policy is not the synthetic fixture policy".into());
    }
    let policy = admission.policy_ref().map_err(|e| format!("{e:?}"))?;
    let envelope = request
        .get_mut("envelope")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or("request envelope missing")?;
    if envelope
        .get("policy_digest")
        .and_then(serde_json::Value::as_str)
        == Some(policy.as_str())
    {
        return Err(
            "prepared policy_digest is already bound; refusing non-corrective fixture binding"
                .into(),
        );
    }
    envelope.insert(
        "policy_digest".into(),
        serde_json::Value::String(policy.as_str().to_owned()),
    );
    Ok(policy)
}
