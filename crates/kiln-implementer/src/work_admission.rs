//! Work admission, supersession, compaction, and operator work mutations.

use super::*;

impl Implementer {
    /// Admit one source observation through the pure work ledger.
    pub fn admit(
        &mut self,
        work: &ImplementationWork,
        mapping: Option<&SourceMapping>,
    ) -> Result<AdmissionDecision, String> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(text)?
            .as_millis();
        let now_ms = u64::try_from(now_ms).map_err(text)?;
        self.admit_with_supersession(
            work,
            mapping,
            kiln_impl_core::SupersessionRule::AbortActive,
            now_ms,
        )
    }

    /// Admit a source observation and apply its configured supersession rule in
    /// the same transaction. The old attempt's contract is never rewritten.
    // r[impl kiln.implementation.current_authority]
    pub fn admit_with_supersession(
        &mut self,
        work: &ImplementationWork,
        mapping: Option<&SourceMapping>,
        rule: kiln_impl_core::SupersessionRule,
        now_ms: u64,
    ) -> Result<AdmissionDecision, String> {
        let enrollment = self.enrollment.clone();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut ledger, work_version) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (mut attempts, attempt_version) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let decision = ledger
            .admit(work, mapping, &enrollment)
            .map_err(diagnostic)?;
        let work_mutated = matches!(
            decision,
            AdmissionDecision::Admitted { .. } | AdmissionDecision::Superseded { .. }
        );
        let superseded = if matches!(decision, AdmissionDecision::Superseded { .. }) {
            let key = work.canonical_key().map_err(diagnostic)?;
            attempts
                .supersede(&key, work.revision, rule, now_ms)
                .map_err(diagnostic)?
                .map(|attempt_id| {
                    let is_unknown = attempts.get(&attempt_id).is_some_and(|attempt| {
                        attempt.failure == Some(kiln_impl_core::FailureClass::Unknown)
                    });
                    (attempt_id, is_unknown)
                })
        } else {
            None
        };
        if work_mutated {
            save(&transaction, WORK_KIND, work_version, &ledger)?;
        }
        if superseded.is_some() {
            save(&transaction, ATTEMPT_KIND, attempt_version, &attempts)?;
        }
        transaction.commit().map_err(text)?;
        if let Some((attempt_id, is_unknown)) = superseded
            && (rule == kiln_impl_core::SupersessionRule::AbortActive || is_unknown)
        {
            grant_issuance::fence_or_revoke_for_attempt(
                &self.database,
                &attempt_id,
                is_unknown,
                now_ms,
            )?;
        }
        Ok(decision)
    }

    /// Admit a complete Cairn implementation-ready snapshot and reconcile
    /// missing `cairn_task` entries for `repository` in one transaction.
    ///
    /// Never reconciles or retires on incomplete or non-final outcomes. Performs
    /// zero SQLite writes and zero ledger re-serialization when no work item
    /// is admitted, superseded, retired, or auto-compacted. When retained
    /// `superseded` history exceeds [`AUTO_COMPACT_SUPERSEDED_THRESHOLD`],
    /// automatically compacts redundant entries in the same transaction and runs
    /// `VACUUM` after commit when at least [`AUTO_VACUUM_REMOVED_THRESHOLD`]
    /// entries are removed.
    ///
    /// # Errors
    /// Returns a diagnostic when the snapshot outcome is incomplete/unsupported,
    /// the repository is not enrolled, any work item fails validation or belongs
    /// to another repository, or SQLite fails to commit.
    pub fn admit_cairn_snapshot_batch(
        &mut self,
        repository: &str,
        outcome: &str,
        complete: bool,
        works: &[ImplementationWork],
        now_ms: u64,
    ) -> Result<CairnBatchIntakeReport, String> {
        if !complete || !matches!(outcome, "ready" | "empty" | "blocked" | "completion_only") {
            return Err(format!(
                "cairn_snapshot_incomplete: refusing batch admission/reconciliation for outcome={outcome} complete={complete}"
            ));
        }
        if outcome == "ready" && works.is_empty() {
            return Err(
                "cairn_snapshot_selection: ready Cairn snapshot batch cannot be empty".into(),
            );
        }
        if outcome != "ready" && !works.is_empty() {
            return Err(
                "cairn_snapshot_selection: non-ready Cairn snapshot batch must have no works"
                    .into(),
            );
        }
        if !self.enrollment.repositories.contains(repository) {
            return Err(format!(
                "implementation_unenrolled: repository `{repository}` is not enrolled for implementation"
            ));
        }
        for work in works {
            if !work.repository.eq_ignore_ascii_case(repository) {
                return Err(format!(
                    "cairn_snapshot_repository_mismatch: work repository `{}` does not match `{repository}`",
                    work.repository
                ));
            }
        }
        let enrollment = self.enrollment.clone();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut ledger, work_version) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (mut attempts, attempt_version) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let mut report = CairnBatchIntakeReport::default();
        let mut active_keys = std::collections::BTreeSet::new();
        let mut superseded_attempts: Vec<(ContentId, bool)> = Vec::new();
        let mut work_mutated = false;
        let mut attempts_mutated = false;

        for work in works {
            let key = work.canonical_key().map_err(diagnostic)?;
            active_keys.insert(key.as_str().to_owned());
            let decision = ledger.admit(work, None, &enrollment).map_err(diagnostic)?;
            match decision {
                AdmissionDecision::Admitted { .. } => {
                    report.admitted += 1;
                    work_mutated = true;
                }
                AdmissionDecision::Duplicate { .. } => {
                    report.duplicate += 1;
                }
                AdmissionDecision::Stale { .. } => {}
                AdmissionDecision::Superseded { .. } => {
                    report.superseded += 1;
                    work_mutated = true;
                    if let Some(attempt_id) = attempts
                        .supersede(
                            &key,
                            work.revision,
                            kiln_impl_core::SupersessionRule::AbortActive,
                            now_ms,
                        )
                        .map_err(diagnostic)?
                    {
                        attempts_mutated = true;
                        let is_unknown = attempts.get(&attempt_id).is_some_and(|attempt| {
                            attempt.failure == Some(kiln_impl_core::FailureClass::Unknown)
                        });
                        superseded_attempts.push((attempt_id, is_unknown));
                    }
                }
            }
        }

        let referenced_work: std::collections::BTreeSet<(ContentId, u64)> = attempts
            .attempts()
            .map(|attempt| (attempt.work_identity.clone(), attempt.work_revision))
            .collect();
        let retired = ledger.retire_missing_cairn_work(repository, &active_keys, &referenced_work);
        report.retired = retired.len();
        if !retired.is_empty() {
            work_mutated = true;
        }
        if ledger.superseded().len() > AUTO_COMPACT_SUPERSEDED_THRESHOLD {
            let removed = ledger.compact_superseded(&referenced_work);
            report.compacted_removed = usize::try_from(removed).unwrap_or(usize::MAX);
            if removed > 0 {
                work_mutated = true;
            }
        }

        if work_mutated {
            save(&transaction, WORK_KIND, work_version, &ledger)?;
        }
        if attempts_mutated {
            save(&transaction, ATTEMPT_KIND, attempt_version, &attempts)?;
        }
        transaction.commit().map_err(text)?;

        for (attempt_id, is_unknown) in superseded_attempts {
            grant_issuance::fence_or_revoke_for_attempt(
                &self.database,
                &attempt_id,
                is_unknown,
                now_ms,
            )?;
        }
        if report.compacted_removed >= AUTO_VACUUM_REMOVED_THRESHOLD {
            self.connection.execute_batch("VACUUM").map_err(text)?;
        }
        Ok(report)
    }

    /// Compact redundant `WorkLedger.superseded` entries while preserving every
    /// `(work_identity, work_revision)` referenced by any retained attempt, save
    /// only if changed, and run SQLite `VACUUM` to reclaim disk space.
    ///
    /// # Errors
    /// Returns a diagnostic when the ledger cannot be loaded, saved, or vacuumed.
    pub fn compact_work_ledger(&mut self) -> Result<CompactionReport, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut work, work_version) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let referenced_work: std::collections::BTreeSet<(ContentId, u64)> = attempts
            .attempts()
            .map(|attempt| (attempt.work_identity.clone(), attempt.work_revision))
            .collect();
        let before_superseded = work.superseded().len();
        let removed = work.compact_superseded(&referenced_work);
        let after_superseded = work.superseded().len();
        if removed > 0 {
            save(&transaction, WORK_KIND, work_version, &work)?;
        }
        transaction.commit().map_err(text)?;
        self.connection.execute_batch("VACUUM").map_err(text)?;
        Ok(CompactionReport {
            before_superseded,
            after_superseded,
            removed: usize::try_from(removed).unwrap_or(usize::MAX),
            vacuumed: true,
        })
    }

    /// Admit an operator-created work item through the work ledger in a single
    /// immediate transaction.
    ///
    /// # Errors
    /// Returns a diagnostic string when repository enrollment, text bounds,
    /// priority (`1..=255`), budget (`1..=10`), permitted paths, or SQLite fail.
    pub fn admit_operator_work(
        &mut self,
        spec: &OperatorWorkSpec,
        caller_actor: &str,
        _now_ms: u64,
    ) -> Result<(ContentId, AdmissionDecision, ImplementationWork), String> {
        if !self.enrollment.repositories.contains(&spec.repository) {
            return Err(format!(
                "implementation_unenrolled: repository `{}` is not enrolled for implementation",
                spec.repository
            ));
        }
        if spec.title.trim().is_empty()
            || spec.title.len() > MAX_TITLE_BYTES
            || spec.title.contains('\0')
        {
            return Err(
                "work_invalid: title must be non-empty, within bounds, and free of NUL bytes"
                    .to_owned(),
            );
        }
        if spec.requested_outcome.trim().is_empty()
            || spec.requested_outcome.len() > MAX_OUTCOME_BYTES
            || spec.requested_outcome.contains('\0')
        {
            return Err(
                "work_invalid: requested_outcome must be non-empty, within bounds, and free of NUL bytes"
                    .to_owned(),
            );
        }
        let priority = validate_work_priority(spec.priority)?;
        let budget_attempts = u8::try_from(spec.budget_attempts)
            .ok()
            .filter(|attempts| (1..=MAX_ATTEMPTS_BOUND).contains(attempts))
            .ok_or_else(|| {
                format!(
                    "work_budget_invalid: budget_attempts must be between 1 and {MAX_ATTEMPTS_BOUND}"
                )
            })?;
        let actor = if self.enrollment.actors.contains(caller_actor) {
            caller_actor.to_owned()
        } else if self.enrollment.actors.contains("operator") {
            "operator".to_owned()
        } else {
            self.enrollment
                .actors
                .iter()
                .next()
                .cloned()
                .ok_or_else(|| {
                    "implementation_unenrolled: no enrolled actor is configured".to_owned()
                })?
        };
        let native_id =
            operator_work_native_id(&spec.repository, &spec.title, &spec.requested_outcome);
        let source_version = ContentId::from_blake3_hex(&native_id)
            .map_err(|err| format!("work_invalid: {}: {}", err.code, err.message))?;
        let source_ref = SourceRef {
            kind: WorkSourceKind::CairnArtifact,
            source: ExternalRef::new("kiln", "operator_work", &native_id).map_err(diagnostic)?,
            native_id,
            version: source_version,
        };
        let mut permitted_effects = std::collections::BTreeSet::from(["write_source".to_owned()]);
        if spec.interactive {
            permitted_effects.insert(INTERACTIVE_AGENT_EFFECT.to_owned());
        }
        let project = spec
            .repository
            .rsplit('/')
            .find(|segment| !segment.is_empty())
            .unwrap_or(&spec.repository)
            .chars()
            .take(100)
            .collect();
        let acceptance_statement =
            truncate_utf8_bytes(&spec.requested_outcome, MAX_OBLIGATION_BYTES);

        let enrollment = self.enrollment.clone();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut ledger, work_version) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let verification_profile = ledger
            .current()
            .find(|existing| existing.repository == spec.repository)
            .map(|existing| existing.verification_profile.clone())
            .unwrap_or_else(default_operator_verification_profile);

        let work = ImplementationWork {
            schema: IMPLEMENTATION_WORK_SCHEMA.to_owned(),
            revision: 1,
            actor,
            repository: spec.repository.clone(),
            project,
            base: None,
            title: spec.title.clone(),
            requested_outcome: spec.requested_outcome.clone(),
            acceptance: vec![AcceptanceObligation {
                id: "operator_outcome".to_owned(),
                statement: acceptance_statement,
            }],
            dependencies: Vec::new(),
            permitted_paths: spec.permitted_paths.clone(),
            permitted_effects,
            verification_profile,
            budget: WorkBudget {
                attempts: budget_attempts,
                minutes_per_attempt: OPERATOR_WORK_MINUTES_PER_ATTEMPT,
            },
            terminal_policy: TerminalPolicy::VerifiedPullRequest,
            priority,
            aliases: vec![source_ref],
        };
        let identity = work.identity().map_err(diagnostic)?;
        let decision = ledger.admit(&work, None, &enrollment).map_err(diagnostic)?;
        if matches!(
            decision,
            AdmissionDecision::Admitted { .. } | AdmissionDecision::Superseded { .. }
        ) {
            save(&transaction, WORK_KIND, work_version, &ledger)?;
        }
        transaction.commit().map_err(text)?;
        Ok((identity, decision, work))
    }

    /// Update the priority (`1..=255`) of an active work item by bumping
    /// `revision + 1` and admitting it through `WorkLedger`.
    ///
    /// # Errors
    /// Returns a diagnostic when `priority` is out of range, `work_id` is not
    /// active, or SQLite fails to commit.
    pub fn reprioritize_work(
        &mut self,
        work_id: &ContentId,
        priority: u16,
        _now_ms: u64,
    ) -> Result<WorkMutationOutcome, String> {
        let priority = validate_work_priority(priority)?;
        self.mutate_active_work(work_id, |work, _| {
            work.priority = priority;
            Ok(())
        })
    }

    /// Increase an active work item's attempt budget (`budget.attempts`) by
    /// `add_attempts` above `max(consumed_attempts, current_budget)`, capped at
    /// `MAX_ATTEMPTS_BOUND` (`10`), on `revision + 1`.
    ///
    /// # Errors
    /// Returns a diagnostic when `add_attempts == 0`, the budget is already at
    /// `MAX_ATTEMPTS_BOUND`, `work_id` is not active, or SQLite fails to commit.
    pub fn reset_work_budget(
        &mut self,
        work_id: &ContentId,
        add_attempts: u32,
        _now_ms: u64,
    ) -> Result<WorkMutationOutcome, String> {
        if add_attempts == 0 {
            return Err("work_budget_invalid: add_attempts must be at least 1".to_owned());
        }
        self.mutate_active_work(work_id, |work, attempts| {
            let key = work.canonical_key().map_err(diagnostic)?;
            let consumed = attempts.consumed_attempts(&key);
            let base = u32::from(consumed).max(u32::from(work.budget.attempts));
            let max_attempts = u32::from(MAX_ATTEMPTS_BOUND);
            if base >= max_attempts {
                return Err(format!(
                    "work_budget_maxed: work item is already at maximum attempt budget ({MAX_ATTEMPTS_BOUND})"
                ));
            }
            let next = base.saturating_add(add_attempts).min(max_attempts);
            work.budget.attempts = u8::try_from(next).map_err(text)?;
            Ok(())
        })
    }

    /// Toggle `interactive_agent` in `permitted_effects` (and optionally
    /// replace `permitted_paths`) for an active work item on `revision + 1`.
    ///
    /// # Errors
    /// Returns a diagnostic when `work_id` is not active, `permitted_paths`
    /// fails validation, or SQLite fails to commit.
    pub fn promote_work_fleet(
        &mut self,
        work_id: &ContentId,
        interactive: bool,
        permitted_paths: Option<Vec<String>>,
        _now_ms: u64,
    ) -> Result<WorkMutationOutcome, String> {
        self.mutate_active_work(work_id, |work, _| {
            if interactive {
                work.permitted_effects
                    .insert(INTERACTIVE_AGENT_EFFECT.to_owned());
            } else {
                work.permitted_effects.remove(INTERACTIVE_AGENT_EFFECT);
            }
            if let Some(paths) = permitted_paths {
                work.permitted_paths = paths;
            }
            Ok(())
        })
    }

    /// Retire an active work item from `WorkLedger` while preserving referenced
    /// attempt history in `superseded`.
    ///
    /// # Errors
    /// Returns a diagnostic when `reason` is empty/invalid, `work_id` is not
    /// active in `WorkLedger`, or SQLite fails to commit.
    pub fn cancel_work(
        &mut self,
        work_id: &ContentId,
        reason: &str,
        _now_ms: u64,
    ) -> Result<ImplementationWork, String> {
        if reason.trim().is_empty()
            || reason.len() > MAX_TITLE_BYTES
            || reason.chars().any(char::is_control)
        {
            return Err(
                "work_cancel_reason_invalid: reason must be non-empty, within bounds, and free of control characters"
                    .to_owned(),
            );
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut ledger, work_version) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let referenced_work: std::collections::BTreeSet<(ContentId, u64)> = attempts
            .attempts()
            .map(|attempt| (attempt.work_identity.clone(), attempt.work_revision))
            .collect();
        let retired = ledger
            .retire_work(work_id, &referenced_work)
            .ok_or_else(|| "work_not_found: work item is not active in the ledger".to_owned())?;
        save(&transaction, WORK_KIND, work_version, &ledger)?;
        transaction.commit().map_err(text)?;
        Ok(retired)
    }

    pub(crate) fn mutate_active_work(
        &mut self,
        work_id: &ContentId,
        mutate: impl FnOnce(&mut ImplementationWork, &AttemptLedger) -> Result<(), String>,
    ) -> Result<WorkMutationOutcome, String> {
        let enrollment = self.enrollment.clone();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut ledger, work_version) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let existing = ledger
            .find_current_by_identity(work_id)
            .cloned()
            .ok_or_else(|| "work_not_found: work item is not active in the ledger".to_owned())?;
        let mut updated = existing.clone();
        updated.revision = existing
            .revision
            .checked_add(1)
            .ok_or_else(|| "work_revision_overflow: work revision overflow".to_owned())?;
        mutate(&mut updated, &attempts)?;
        let decision = ledger
            .admit(&updated, None, &enrollment)
            .map_err(diagnostic)?;
        let (new_work_id, resulting_work) = match &decision {
            AdmissionDecision::Admitted { identity, .. }
            | AdmissionDecision::Superseded { identity, .. } => {
                save(&transaction, WORK_KIND, work_version, &ledger)?;
                (identity.clone(), updated)
            }
            AdmissionDecision::Duplicate { identity } => (identity.clone(), existing),
            AdmissionDecision::Stale { current } => (current.clone(), existing),
        };
        transaction.commit().map_err(text)?;
        Ok(WorkMutationOutcome {
            work_id: work_id.clone(),
            new_work_id,
            work: resulting_work,
        })
    }
}
