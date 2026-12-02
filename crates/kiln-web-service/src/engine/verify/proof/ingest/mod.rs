//! Execution context loading, check admission, and bounded material reading.

pub(super) mod wire;

use std::io::Read;

pub(super) struct ExecutionContext {
    pub(super) project: crate::profile::ProjectProfile,
    pub(super) work: kiln_core::implementation::ImplementationWork,
    pub(super) attempt: kiln_core::implementation::ImplementationAttempt,
    pub(super) handoff: kiln_core::implementation::CandidateHandoff,
    pub(super) run_identity: kiln_core::types::ContentId,
    pub(super) run_id: String,
}

pub(super) fn load_context(
    service: &crate::engine::Engine,
    ledger: &mut kiln_implementer::Implementer,
    executed: &kiln_implementer::verification::VerificationRun,
    attempt_id: &kiln_core::types::ContentId,
    fence: u64,
) -> Result<ExecutionContext, String> {
    let attempt = ledger
        .attempt(attempt_id)?
        .ok_or("implementation attempt missing")?;
    let work = if attempt.verification.is_some() {
        super::replay::current_work(ledger, &attempt)?
    } else {
        ledger.active_work(attempt_id, fence, crate::engine::host_time_ms()?)?
    };
    let handoff = ledger
        .candidate_handoff(attempt_id)?
        .ok_or("candidate handoff missing")?;
    executed.assert_binding(&work, &attempt, &handoff)?;
    if fence != attempt.fence || executed.authority().repository != work.repository {
        return Err("verification source enrollment or fence differs".into());
    }
    let project = service
        .profile
        .projects
        .iter()
        .find(|project| project.id == work.project)
        .cloned()
        .ok_or("implementation project not configured")?;
    if !service.state.enrolled.contains(&project.id)
        || std::fs::canonicalize(&project.repository_path).map_err(super::debug_text)?
            != executed.authority().repository_root
    {
        return Err("verifier source is not the enrolled canonical project acquisition".into());
    }
    let run_identity = crate::engine::identity(&(
        "kiln.implementation.canonical-verification.v1",
        &service.profile.service_id,
        &project.id,
        &handoff,
        executed.profile().identity()?,
    ))?;
    let run_id = format!("web-verification-{}", run_identity.as_str());
    Ok(ExecutionContext {
        project,
        work,
        attempt,
        handoff,
        run_identity,
        run_id,
    })
}

pub(super) type ResolvedChecks = (
    Result<kiln_core::implementation::CandidateVerification, String>,
    Vec<kiln_core::change_review::CiCheck>,
    Option<Vec<u8>>,
);

pub(super) fn resolve_checks(
    executed: &kiln_implementer::verification::VerificationRun,
    ctx: &ExecutionContext,
    max_artifact_bytes: usize,
) -> Result<ResolvedChecks, String> {
    let is_cairn = ctx
        .work
        .aliases
        .iter()
        .any(|alias| alias.kind == kiln_core::implementation::WorkSourceKind::CairnTask);
    let admission = if is_cairn {
        kiln_adapter_cairn::acceptance::verify_cairn_completion(
            executed,
            &ctx.work,
            &ctx.attempt,
            &ctx.handoff,
        )
    } else {
        executed.candidate_verification(&ctx.work, &ctx.attempt, &ctx.handoff)
    };
    let mut checks = admission
        .as_ref()
        .map(|receipt| receipt.run.checks.clone())
        .unwrap_or_else(|_| executed.run().checks.clone());
    let mut native_unmet = None;
    if is_cairn && !checks.iter().any(|check| check.name == super::NATIVE_CHECK) {
        // A native evaluator refusal remains unmet. If it emitted no native
        // report, retain the actual adapter refusal, never a passing receipt.
        let path = executed
            .evidence_directory()
            .join("cairn-completion-material.json");
        let bytes = match read_material(&path, max_artifact_bytes) {
            Ok(bytes) => bytes,
            Err(_) => serde_json::to_vec(&serde_json::json!({
                "completion_unmet": admission.as_ref().err(),
                "checks_executed": executed.checks_executed(),
                "subject": executed.subject_hash(),
            }))
            .map_err(super::debug_text)?,
        };
        let hash = blake3::hash(&bytes).to_hex().to_string();
        native_unmet = Some(bytes);
        checks.push(kiln_core::change_review::CiCheck {
            name: super::NATIVE_CHECK.into(),
            kind: "cairn-agent-completion-v2".into(),
            outcome: "fail".into(),
            artifact_digest: Some(hash),
        });
    }
    Ok((admission, checks, native_unmet))
}

pub(super) fn read_material(path: &std::path::Path, bound: usize) -> Result<Vec<u8>, String> {
    if std::fs::symlink_metadata(path)
        .map_err(super::debug_text)?
        .file_type()
        .is_symlink()
    {
        return Err("symlink verification material refused".into());
    }
    let file = std::fs::File::open(path).map_err(super::debug_text)?;
    if !file.metadata().map_err(super::debug_text)?.is_file() {
        return Err("verification material not regular".into());
    }
    let limit = u64::try_from(bound)
        .map_err(super::debug_text)?
        .checked_add(1)
        .ok_or("verification material bound overflow")?;
    let mut bytes = Vec::with_capacity(bound.min(4096));
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(super::debug_text)?;
    if bytes.len() > bound {
        return Err("verification material exceeds canonical bound".into());
    }
    Ok(bytes)
}
