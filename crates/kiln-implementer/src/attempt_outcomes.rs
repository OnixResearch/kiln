//! Attempt metrics, handoff, publication, verification, and terminal transitions.

use super::*;

impl Implementer {
    pub fn observe_metrics(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        usage: AttemptUsage,
        traces: Vec<kiln_types::ExternalRef>,
    ) -> Result<AttemptMetrics, String> {
        self.with_attempt_ledger_read(|attempts| {
            attempts.observe_metrics(identity, fence, now_ms, usage, traces)
        })
    }

    pub fn record_metrics(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        usage: AttemptUsage,
        traces: Vec<kiln_types::ExternalRef>,
    ) -> Result<AttemptMetrics, String> {
        self.with_attempt_ledger(|attempts| {
            attempts.record_metrics(identity, fence, now_ms, usage, traces)
        })
    }

    pub fn metrics(&mut self, identity: &ContentId) -> Result<Option<AttemptMetrics>, String> {
        self.with_attempt_ledger_read(|attempts| Ok(attempts.metrics(identity).cloned()))
    }

    /// Observe a claim-time window without rewriting ledgers or row versions.
    pub fn metrics_report(
        &mut self,
        from_ms: u64,
        to_ms: u64,
    ) -> Result<kiln_impl_core::AttemptReport, String> {
        let transaction = self.connection.transaction().map_err(text)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let report = kiln_impl_core::AttemptReport::observe(&attempts, from_ms, to_ms)
            .map_err(diagnostic)?;
        transaction.commit().map_err(text)?;
        Ok(report)
    }

    /// Retain exact-fence worker metadata atomically, without granting authority.
    pub fn record_worker_observation(
        &mut self,
        identity: &ContentId,
        fence: u64,
        observation: &WorkerObservation,
    ) -> Result<(), String> {
        self.with_attempt_ledger(|attempts| {
            attempts.record_worker_observation(identity, fence, observation)
        })
    }

    /// Retain an independent verifier observation, not accepted CI evidence.
    pub fn record_verification_outcome(
        &mut self,
        identity: &ContentId,
        fence: u64,
        outcome: VerificationOutcome,
    ) -> Result<(), String> {
        self.with_attempt_ledger(|attempts| {
            attempts.record_verification_outcome(identity, fence, outcome)
        })
    }

    pub fn admit_candidate_handoff(
        &mut self,
        work: &ImplementationWork,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        handoff: &CandidateHandoff,
    ) -> Result<ContentId, String> {
        let facts = self.authority_facts(identity, fence)?;
        let handoff_identity =
            kiln_impl_core::admit_candidate_handoff(work, &facts.attempt, handoff)
                .map_err(diagnostic)?;
        let request = facts.request(
            ProtectedOperation::CandidateSubmit,
            handoff_identity.as_str(),
            NO_EXPECTED_TARGET,
            &[handoff_identity.as_str()],
            Some(&handoff.candidate),
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        self.with_attempt_ledger(|attempts| {
            attempts.admit_candidate_handoff(work, identity, fence, now_ms, handoff)
        })
    }

    // The preparation boundary intentionally names every exact input; bundling
    // them into a DTO would only move the same fields behind one name.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_publication(
        &mut self,
        work: &ImplementationWork,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        handoff: &CandidateHandoff,
        verification: &CandidateVerification,
        plan: &PublicationPlan,
    ) -> Result<ContentId, String> {
        let facts = self.authority_facts(identity, fence)?;
        let expected = format!("refs/heads/{}@absent", plan.branch);
        let request = facts.request(
            ProtectedOperation::PublicationPublish,
            plan.handoff.as_str(),
            &expected,
            &[
                plan.handoff.as_str(),
                plan.verification.as_str(),
                plan.base_branch.as_str(),
                plan.branch.as_str(),
                plan.title.as_str(),
                plan.body.as_str(),
            ],
            Some(&plan.candidate),
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut attempts, attempt_version) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        if stack_publication::has_retained_stack_plan(&transaction, identity)? {
            return Err("single-PR publication conflicts with retained stack publication".into());
        }
        let result = attempts
            .prepare_publication(kiln_impl_core::PreparePublicationInput {
                work,
                identity,
                fence,
                handoff,
                verification,
                plan,
            })
            .map_err(diagnostic)?;
        save(&transaction, ATTEMPT_KIND, attempt_version, &attempts)?;
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    pub fn publication_record(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<PublicationRecord>, String> {
        self.with_attempt_ledger_read(|attempts| Ok(attempts.publication_record(identity).cloned()))
    }

    pub fn record_integration(
        &mut self,
        work: &ImplementationWork,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        receipt: &IntegrationReceipt,
    ) -> Result<ContentId, String> {
        let facts = self.authority_facts(identity, fence)?;
        let expected = format!(
            "{}@{}",
            receipt.base_ref,
            receipt.merge_commit.native_id.as_str()
        );
        let request = facts.request(
            ProtectedOperation::IntegrationLand,
            receipt.pull_request.native_id.as_str(),
            &expected,
            &[
                receipt.handoff.as_str(),
                receipt.verification.as_str(),
                receipt.pull_request.provider_namespace.as_str(),
                receipt.pull_request.native_id.as_str(),
                receipt.merge_commit.native_id.as_str(),
                receipt.base_ref.as_str(),
            ],
            Some(&receipt.candidate),
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        self.with_attempt_ledger(|attempts| {
            attempts.record_integration(work, identity, fence, receipt)
        })
    }

    pub fn integration_receipt(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<IntegrationReceipt>, String> {
        self.with_attempt_ledger_read(|attempts| {
            Ok(attempts.integration_receipt(identity).cloned())
        })
    }

    pub fn record_source_status(
        &mut self,
        work: &ImplementationWork,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        plan: &SourceStatusPlan,
        receipt: &SourceStatusReceipt,
    ) -> Result<ContentId, String> {
        let facts = self.authority_facts(identity, fence)?;
        let candidate = facts
            .attempt
            .publication
            .as_ref()
            .map(|publication| &publication.plan.candidate)
            .or(facts.attempt.candidate.as_ref());
        let observed = receipt.observed_revision.to_string();
        let request = facts.request(
            ProtectedOperation::PublicationPublish,
            plan.source.native_id.as_str(),
            &observed,
            &[
                plan.source.native_id.as_str(),
                receipt.state.as_str(),
                &observed,
            ],
            candidate,
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        self.with_attempt_ledger(|attempts| {
            attempts.record_source_status(work, identity, fence, plan, receipt)
        })
    }

    pub fn source_status_receipt(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<SourceStatusReceipt>, String> {
        self.with_attempt_ledger_read(|attempts| {
            Ok(attempts.source_status_receipt(identity).cloned())
        })
    }

    pub fn record_branch_published(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        remote_head: &kiln_types::ExternalRef,
    ) -> Result<(), String> {
        let facts = self.authority_facts(identity, fence)?;
        let candidate = facts
            .attempt
            .publication
            .as_ref()
            .map(|publication| &publication.plan.candidate)
            .or(facts.attempt.candidate.as_ref());
        let request = facts.request(
            ProtectedOperation::PublicationPublish,
            identity.as_str(),
            remote_head.native_id.as_str(),
            &[
                remote_head.provider_namespace.as_str(),
                remote_head.native_kind.as_str(),
                remote_head.native_id.as_str(),
            ],
            candidate,
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        self.with_attempt_ledger(|attempts| {
            attempts.record_branch_published(identity, fence, remote_head)
        })
    }

    pub fn record_pull_request_published(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        pull_request: &kiln_types::ExternalRef,
        head: &kiln_types::ExternalRef,
    ) -> Result<(), String> {
        let facts = self.authority_facts(identity, fence)?;
        let candidate = facts
            .attempt
            .publication
            .as_ref()
            .map(|publication| &publication.plan.candidate)
            .or(facts.attempt.candidate.as_ref());
        let request = facts.request(
            ProtectedOperation::PublicationPublish,
            pull_request.native_id.as_str(),
            head.native_id.as_str(),
            &[
                pull_request.provider_namespace.as_str(),
                pull_request.native_id.as_str(),
                head.native_id.as_str(),
            ],
            candidate,
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        self.with_attempt_ledger(|attempts| {
            attempts.record_pull_request_published(identity, fence, pull_request, head)
        })
    }

    pub fn record_verification(
        &mut self,
        work: &ImplementationWork,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        handoff: &CandidateHandoff,
        verification: &CandidateVerification,
    ) -> Result<ContentId, String> {
        let facts = self.authority_facts(identity, fence)?;
        let verification_identity = kiln_impl_core::admit_candidate_verification(
            work,
            &facts.attempt,
            handoff,
            verification,
        )
        .map_err(diagnostic)?;
        let request = facts.request(
            ProtectedOperation::VerificationAdmit,
            verification_identity.as_str(),
            NO_EXPECTED_TARGET,
            &[verification_identity.as_str()],
            Some(&handoff.candidate),
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        let result = self.with_attempt_ledger(|attempts| {
            attempts.record_verification(kiln_impl_core::RecordVerificationInput {
                work,
                identity,
                fence,
                now_ms,
                handoff,
                verification,
            })
        });
        if result.is_ok() {
            self.mirror_reconcile(now_ms);
        }
        result
    }

    pub fn verification_receipt(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<CandidateVerification>, String> {
        self.with_attempt_ledger_read(|attempts| {
            Ok(attempts.verification_receipt(identity).cloned())
        })
    }

    pub fn candidate_handoff(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<CandidateHandoff>, String> {
        self.with_attempt_ledger_read(|attempts| Ok(attempts.candidate_handoff(identity).cloned()))
    }

    pub fn produce_candidate(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        candidate: &kiln_types::ExternalRef,
    ) -> Result<(), String> {
        self.with_attempt_ledger(|attempts| {
            attempts.produce_candidate(identity, fence, now_ms, candidate)
        })
    }

    pub fn begin_verification(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
    ) -> Result<(), String> {
        self.with_attempt_ledger(|attempts| attempts.begin_verification(identity, fence, now_ms))
    }

    pub fn fail(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        class: kiln_impl_core::FailureClass,
        cause: &str,
    ) -> Result<(), String> {
        let result = self
            .with_attempt_ledger(|attempts| attempts.fail(identity, fence, now_ms, class, cause));
        if result.is_ok() {
            grant_issuance::fence_or_revoke_for_attempt(
                &self.database,
                identity,
                class == kiln_impl_core::FailureClass::Unknown,
                now_ms,
            )?;
            self.mirror_reconcile(now_ms);
        }
        result
    }

    pub fn block(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        cause: &str,
    ) -> Result<(), String> {
        let result =
            self.with_attempt_ledger(|attempts| attempts.block(identity, fence, now_ms, cause));
        if result.is_ok() {
            grant_issuance::fence_or_revoke_for_attempt(&self.database, identity, false, now_ms)?;
            self.mirror_reconcile(now_ms);
        }
        result
    }

    pub fn cancel(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        cause: &str,
    ) -> Result<(), String> {
        let facts = self.authority_facts(identity, fence)?;
        let request = facts.request(
            ProtectedOperation::AttemptCancel,
            identity.as_str(),
            NO_EXPECTED_TARGET,
            &[cause],
            None,
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        let result = self.cancel_with_admission(identity, fence, now_ms, cause);
        if result.is_ok() {
            self.mirror_reconcile(now_ms);
        }
        result
    }

    pub fn supersede(
        &mut self,
        canonical_key: &ContentId,
        new_revision: u64,
        rule: kiln_impl_core::SupersessionRule,
        now_ms: u64,
    ) -> Result<Option<ContentId>, String> {
        let (superseded, is_unknown) = self.with_attempt_ledger(|attempts| {
            let superseded = attempts.supersede(canonical_key, new_revision, rule, now_ms)?;
            let is_unknown = superseded.as_ref().is_some_and(|attempt_id| {
                attempts
                    .get(attempt_id)
                    .is_some_and(|a| a.failure == Some(kiln_impl_core::FailureClass::Unknown))
            });
            Ok((superseded, is_unknown))
        })?;
        if let Some(attempt_id) = superseded.as_ref()
            && (rule == kiln_impl_core::SupersessionRule::AbortActive || is_unknown)
        {
            grant_issuance::fence_or_revoke_for_attempt(
                &self.database,
                attempt_id,
                is_unknown,
                now_ms,
            )?;
        }
        self.mirror_reconcile(now_ms);
        Ok(superseded)
    }

    /// Expire ended leases and return the active/reconciliation set.
    // r[impl kiln.implementation.recovery]
    pub fn recover(&mut self, now_ms: u64) -> Result<Recovery, String> {
        let (recovery, expired_statuses) = self.with_attempt_ledger(|attempts| {
            let expired = attempts.expire(now_ms)?;
            let statuses: Vec<(ContentId, bool)> = expired
                .iter()
                .map(|id| {
                    let is_unknown = attempts.get(id).is_some_and(|attempt| {
                        attempt.failure == Some(kiln_impl_core::FailureClass::Unknown)
                    });
                    (id.clone(), is_unknown)
                })
                .collect();
            let active = attempts
                .attempts()
                .filter(|attempt| attempt.phase.is_active())
                .chain(attempts.unresolved())
                .map(|attempt| attempt.identity.clone())
                .collect();
            Ok((Recovery { expired, active }, statuses))
        })?;
        for (attempt_id, is_unknown) in expired_statuses {
            grant_issuance::fence_or_revoke_for_attempt(
                &self.database,
                &attempt_id,
                is_unknown,
                now_ms,
            )?;
        }
        Ok(recovery)
    }
}
