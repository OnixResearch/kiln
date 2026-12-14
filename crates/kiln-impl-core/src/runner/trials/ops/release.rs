use alloc::string::ToString;

impl super::super::AttemptLedger {
    /// Prepare one publication plan for a verified attempt.
    ///
    /// The plan binds the exact handoff, verification receipt, candidate and
    /// deterministic branch. Preparing does not perform a remote effect.
    // r[impl kiln.implementation.publication]
    pub fn prepare_publication(
        &mut self,
        input: super::super::PreparePublicationInput<'_>,
    ) -> crate::types::CoreResult<crate::types::ContentId> {
        let attempt = self.authorized_fence(input.identity, input.fence)?;
        if let Some(existing) = &attempt.publication {
            if &existing.plan == input.plan {
                return crate::admit_publication_plan(
                    input.work,
                    attempt,
                    input.handoff,
                    input.verification,
                    input.plan,
                );
            }
            return Err(super::refusal(
                "implementation_publication_conflict",
                "attempt.publication",
                "attempt already retains a different publication plan",
            ));
        }
        let digest = crate::admit_publication_plan(
            input.work,
            attempt,
            input.handoff,
            input.verification,
            input.plan,
        )?;
        let attempt = self.attempt_mut(input.identity)?;
        attempt.publication = Some(crate::PublicationRecord {
            schema: crate::PUBLICATION_SCHEMA.to_string(),
            plan: input.plan.clone(),
            phase: crate::PublicationPhase::Prepared,
            remote_head: None,
            pull_request: None,
            integration: None,
            source_status: None,
        });
        Ok(digest)
    }

    fn transition_publication(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        missing_message: &str,
        apply: impl FnOnce(&mut crate::PublicationRecord) -> crate::types::CoreResult<()>,
    ) -> crate::types::CoreResult<()> {
        let attempt = self.authorized_fence(identity, fence)?;
        if attempt.publication.is_none() {
            return Err(super::refusal(
                "implementation_publication_missing",
                "attempt.publication",
                missing_message,
            ));
        }
        let attempt = self.attempt_mut(identity)?;
        let publication = attempt.publication.as_mut().ok_or_else(|| {
            super::refusal(
                "implementation_publication_missing",
                "attempt.publication",
                missing_message,
            )
        })?;
        apply(publication)
    }

    /// Record the observed candidate branch head.
    // r[impl kiln.implementation.publication]
    pub fn record_branch_published(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        remote_head: &crate::types::ExternalRef,
    ) -> crate::types::CoreResult<()> {
        self.transition_publication(
            identity,
            fence,
            "branch publication requires a prepared publication plan",
            |publication| {
                if publication.phase != crate::PublicationPhase::Prepared {
                    if publication.remote_head.as_ref() == Some(remote_head)
                        && publication.phase == crate::PublicationPhase::BranchPublished
                    {
                        return Ok(());
                    }
                    return Err(super::refusal(
                        "implementation_publication_phase",
                        "attempt.publication",
                        "publication phase does not admit branch publication",
                    ));
                }
                if remote_head != &publication.plan.candidate {
                    return Err(super::refusal(
                        "implementation_publication_head",
                        "attempt.publication.remote_head",
                        "remote branch head differs from the verified candidate",
                    ));
                }
                publication.remote_head = Some(remote_head.clone());
                publication.phase = crate::PublicationPhase::BranchPublished;
                Ok(())
            },
        )
    }

    /// Record the observed pull request for the published branch.
    // r[impl kiln.implementation.publication]
    pub fn record_pull_request_published(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        pull_request: &crate::types::ExternalRef,
        head: &crate::types::ExternalRef,
    ) -> crate::types::CoreResult<()> {
        self.transition_publication(
            identity,
            fence,
            "pull request publication requires a prepared publication plan",
            |publication| {
                if publication.phase == crate::PublicationPhase::PullRequestPublished
                    && publication.pull_request.as_ref() == Some(pull_request)
                    && publication.remote_head.as_ref() == Some(head)
                {
                    return Ok(());
                }
                if publication.phase != crate::PublicationPhase::BranchPublished
                    || publication.remote_head.as_ref() != Some(head)
                    || head != &publication.plan.candidate
                {
                    return Err(super::refusal(
                        "implementation_publication_pr",
                        "attempt.publication.pull_request",
                        "pull request head or phase differs from the verified candidate branch",
                    ));
                }
                pull_request.validate()?;
                publication.pull_request = Some(pull_request.clone());
                publication.phase = crate::PublicationPhase::PullRequestPublished;
                Ok(())
            },
        )
    }

    /// Read the retained publication record for one attempt.
    #[must_use]
    pub fn publication_record(
        &self,
        identity: &crate::types::ContentId,
    ) -> Option<&crate::PublicationRecord> {
        self.get(identity)
            .and_then(|attempt| attempt.publication.as_ref())
    }

    /// Record one independently observed integration for the published PR.
    // r[impl kiln.implementation.integration]
    pub fn record_integration(
        &mut self,
        work: &crate::ImplementationWork,
        identity: &crate::types::ContentId,
        fence: u64,
        receipt: &crate::IntegrationReceipt,
    ) -> crate::types::CoreResult<crate::types::ContentId> {
        let attempt = self.authorized_fence(identity, fence)?;
        let record = attempt.publication.as_ref().ok_or_else(|| {
            super::refusal(
                "implementation_integration_missing",
                "attempt.publication",
                "integration requires a prepared publication",
            )
        })?;
        if record.phase == crate::PublicationPhase::Integrated {
            if record.integration.as_ref() == Some(receipt) {
                return crate::admit_integration(work, attempt, record, receipt);
            }
            return Err(super::refusal(
                "implementation_integration_conflict",
                "attempt.publication.integration",
                "attempt already retains different integration evidence",
            ));
        }
        let digest = crate::admit_integration(work, attempt, record, receipt)?;
        let attempt = self.attempt_mut(identity)?;
        if let Some(publication) = &mut attempt.publication {
            publication.integration = Some(receipt.clone());
            publication.phase = crate::PublicationPhase::Integrated;
        }
        Ok(digest)
    }

    /// Read the retained integration receipt.
    #[must_use]
    pub fn integration_receipt(
        &self,
        identity: &crate::types::ContentId,
    ) -> Option<&crate::IntegrationReceipt> {
        self.publication_record(identity)
            .and_then(|record| record.integration.as_ref())
    }

    /// Record the independently observed closed source state.
    // r[impl kiln.implementation.source_status]
    pub fn record_source_status(
        &mut self,
        work: &crate::ImplementationWork,
        identity: &crate::types::ContentId,
        fence: u64,
        plan: &crate::SourceStatusPlan,
        receipt: &crate::SourceStatusReceipt,
    ) -> crate::types::CoreResult<crate::types::ContentId> {
        let attempt = self.authorized_fence(identity, fence)?;
        let record = attempt.publication.as_ref().ok_or_else(|| {
            super::refusal(
                "implementation_source_status_publication",
                "attempt.publication",
                "source status requires a retained publication",
            )
        })?;
        if record.phase == crate::PublicationPhase::SourceReconciled {
            if record.source_status.as_ref() == Some(receipt) {
                return crate::admit_source_status_receipt(work, attempt, plan, receipt);
            }
            return Err(super::refusal(
                "implementation_source_status_conflict",
                "attempt.publication.source_status",
                "attempt already retains different source-status evidence",
            ));
        }
        if record.phase != crate::PublicationPhase::Integrated {
            return Err(super::refusal(
                "implementation_source_status_phase",
                "attempt.publication",
                "source status requires an integrated publication",
            ));
        }
        let digest = crate::admit_source_status_receipt(work, attempt, plan, receipt)?;
        let attempt = self.attempt_mut(identity)?;
        if let Some(publication) = &mut attempt.publication {
            publication.source_status = Some(receipt.clone());
            publication.phase = crate::PublicationPhase::SourceReconciled;
        }
        Ok(digest)
    }

    /// Read the retained source-status receipt.
    #[must_use]
    pub fn source_status_receipt(
        &self,
        identity: &crate::types::ContentId,
    ) -> Option<&crate::SourceStatusReceipt> {
        self.publication_record(identity)
            .and_then(|record| record.source_status.as_ref())
    }
}
