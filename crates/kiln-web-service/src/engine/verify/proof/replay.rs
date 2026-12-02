//! Retained independent-verification lookup and current work resolution.

pub(super) struct RetainedLookup<'a> {
    pub(super) attempt_id: &'a kiln_core::types::ContentId,
    pub(super) fence: u64,
    pub(super) profile: &'a kiln_core::types::ContentId,
    pub(super) authority: &'a kiln_implementer::verification::VerifierAuthority,
}

impl crate::engine::Engine {
    pub(super) fn retained_implementation(
        &self,
        ledger: &mut kiln_implementer::Implementer,
        lookup: &RetainedLookup<'_>,
    ) -> Result<Option<kiln_core::implementation::CandidateVerification>, String> {
        if self.storage_failed {
            return Err("durable canonical CI state unavailable".into());
        }
        let Some(retained) = ledger.verification_receipt(lookup.attempt_id)? else {
            return Ok(None);
        };
        let attempt = ledger
            .attempt(lookup.attempt_id)?
            .ok_or("retained implementation attempt missing")?;
        let work = current_work(ledger, &attempt)?;
        let handoff = ledger
            .candidate_handoff(lookup.attempt_id)?
            .ok_or("retained handoff missing")?;
        kiln_core::implementation::admit_candidate_verification(
            &work, &attempt, &handoff, &retained,
        )
        .map_err(super::debug_text)?;
        if lookup.fence != attempt.fence
            || lookup.profile != &work.verification_profile
            || lookup.authority.repository != work.repository
        {
            return Err("canonical replay work/profile/fence differs".into());
        }
        check_retained_run(self, &work, &handoff, &retained, lookup.authority)?;
        Ok(Some(retained))
    }
}

fn check_retained_run(
    service: &crate::engine::Engine,
    work: &kiln_core::implementation::ImplementationWork,
    handoff: &kiln_core::implementation::CandidateHandoff,
    retained: &kiln_core::implementation::CandidateVerification,
    authority: &kiln_implementer::verification::VerifierAuthority,
) -> Result<(), String> {
    let record = service
        .state
        .runs
        .get(&retained.run.run_id)
        .ok_or("retained verification lost canonical run")?;
    super::validate_record_provenance(record)?;
    let provenance = record
        .implementation_verification
        .as_ref()
        .ok_or("retained verification provenance missing")?;
    let project = service
        .profile
        .projects
        .iter()
        .find(|project| project.id == work.project)
        .ok_or("replay project missing")?;
    if !service.state.enrolled.contains(&work.project)
        || provenance.acquisition_root != authority.repository_root
        || std::fs::canonicalize(&project.repository_path).map_err(super::debug_text)?
            != authority.repository_root
        || provenance.handoff != *handoff
    {
        return Err("canonical replay enrolled source differs".into());
    }
    let canonical = service
        .code_review_ci()
        .into_iter()
        .find(|fact| fact.run_id == retained.run.run_id)
        .ok_or("retained canonical projection missing")?;
    if canonical != retained.run {
        return Err("retained canonical verification facts differ".into());
    }
    for artifact in &record.artifacts {
        crate::engine::model::store::read_retained(
            &service.profile.state_directory.join("artifacts"),
            &artifact.id,
            artifact.bytes,
            &artifact.blake3,
        )?;
    }
    Ok(())
}

// Terminal retained replay deliberately remains exact-current-only. Historical
// FinishActive authority is available only through active_work while fenced.
pub(super) fn current_work(
    ledger: &mut kiln_implementer::Implementer,
    attempt: &kiln_core::implementation::ImplementationAttempt,
) -> Result<kiln_core::implementation::ImplementationWork, String> {
    let work = ledger
        .work()?
        .get(&attempt.canonical_key)
        .cloned()
        .ok_or("current implementation work missing")?;
    if work.identity().map_err(super::debug_text)? != attempt.work_identity
        || work.revision != attempt.work_revision
    {
        return Err("implementation work version superseded".into());
    }
    Ok(work)
}
