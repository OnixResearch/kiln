//! Ledger reads, API tokens, PR approvals, build reuse, and remediation records.

use super::*;

impl Implementer {
    pub fn work(&mut self) -> Result<WorkLedger, String> {
        self.with_work_ledger_read(|ledger| Ok(ledger.clone()))
    }

    pub fn attempts(&mut self) -> Result<AttemptLedger, String> {
        self.with_attempt_ledger_read(|attempts| Ok(attempts.clone()))
    }

    pub fn attempt(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<ImplementationAttempt>, String> {
        self.with_attempt_ledger_read(|attempts| Ok(attempts.get(identity).cloned()))
    }

    /// Apply one plan-review command in the work-ledger transaction (#93).
    /// Acceptance only records a decision; a claim still needs ready work.
    // r[impl kiln.implementation.plan_review]
    pub fn plan_review(&mut self, command: &PlanReviewCommand) -> Result<PlanReviewResult, String> {
        self.with_work_ledger(|ledger| ledger.apply_plan_review(command))
    }

    /// Feedback on the latest plan of one exact work version, for its author.
    pub fn plan_feedback(&mut self, work: &ContentId) -> Result<PlanFeedback, String> {
        self.with_work_ledger_read(|ledger| ledger.plan_feedback(work))
    }

    /// Insert or update one minted API token record in `fleet_api_tokens`.
    pub fn upsert_api_token(&mut self, record: &ApiTokenRecord) -> Result<(), String> {
        let role = encode_enum_tag(record.role, "token role")?;
        let allowed_repos_json = serde_json::to_string(&record.allowed_repos).map_err(text)?;
        let created_ms = u64_to_i64(record.created_ms)?;
        let expires_ms = u64_to_i64(record.expires_ms)?;
        let revoked_at_ms = record.revoked_at_ms.map(u64_to_i64).transpose()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        transaction
            .execute(
                "INSERT INTO fleet_api_tokens (
                    token_id, label, owner, role, allowed_repos_json, digest_blake3,
                    created_ms, expires_ms, revoked_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(token_id) DO UPDATE SET
                    label = excluded.label,
                    owner = excluded.owner,
                    role = excluded.role,
                    allowed_repos_json = excluded.allowed_repos_json,
                    digest_blake3 = excluded.digest_blake3,
                    created_ms = excluded.created_ms,
                    expires_ms = excluded.expires_ms,
                    revoked_at_ms = excluded.revoked_at_ms",
                params![
                    record.token_id,
                    record.label,
                    record.owner,
                    role,
                    allowed_repos_json,
                    record.digest_blake3,
                    created_ms,
                    expires_ms,
                    revoked_at_ms,
                ],
            )
            .map_err(text)?;
        transaction.commit().map_err(text)
    }

    /// Return all persisted API token records ordered deterministically by creation time.
    pub fn list_api_tokens(&self) -> Result<Vec<ApiTokenRecord>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT token_id, label, owner, role, allowed_repos_json, digest_blake3,
                        created_ms, expires_ms, revoked_at_ms
                 FROM fleet_api_tokens
                 ORDER BY created_ms ASC, token_id ASC",
            )
            .map_err(text)?;
        let mut rows = statement.query([]).map_err(text)?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().map_err(text)? {
            records.push(decode_api_token_row(row)?);
        }
        Ok(records)
    }

    /// Revoke a persisted API token record via `kiln_fleet_core::tokens::revoke_api_token`.
    pub fn revoke_api_token_record(
        &mut self,
        token_id: &str,
        now_ms: u64,
    ) -> Result<Option<ApiTokenRecord>, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let existing = match transaction.query_row(
            "SELECT token_id, label, owner, role, allowed_repos_json, digest_blake3,
                    created_ms, expires_ms, revoked_at_ms
             FROM fleet_api_tokens
             WHERE token_id = ?1",
            params![token_id],
            |row| Ok(decode_api_token_row(row)),
        ) {
            Ok(decoded) => decoded?,
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                transaction.commit().map_err(text)?;
                return Ok(None);
            }
            Err(error) => return Err(text(error)),
        };
        let updated = revoke_api_token(&existing, now_ms).map_err(diagnostic)?;
        let revoked_at_ms = updated.revoked_at_ms.map(u64_to_i64).transpose()?;
        transaction
            .execute(
                "UPDATE fleet_api_tokens SET revoked_at_ms = ?2 WHERE token_id = ?1",
                params![token_id, revoked_at_ms],
            )
            .map_err(text)?;
        transaction.commit().map_err(text)?;
        Ok(Some(updated))
    }

    /// Insert or update one candidate-bound PR approval record in `fleet_pr_approvals`.
    pub fn upsert_pr_approval(&mut self, record: &PrApprovalRecord) -> Result<(), String> {
        let pull_request_number = u64_to_i64(record.pull_request_number)?;
        let association = encode_enum_tag(record.association, "author association")?;
        let status = encode_enum_tag(record.status, "pr approval status")?;
        let decided_ms = record.decided_ms.map(u64_to_i64).transpose()?;
        let created_ms = u64_to_i64(record.created_ms)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        transaction
            .execute(
                "INSERT INTO fleet_pr_approvals (
                    approval_id, repository, pull_request_number, candidate_id, revision,
                    author, association, status, decided_by, decided_ms, reason, created_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(approval_id) DO UPDATE SET
                    repository = excluded.repository,
                    pull_request_number = excluded.pull_request_number,
                    candidate_id = excluded.candidate_id,
                    revision = excluded.revision,
                    author = excluded.author,
                    association = excluded.association,
                    status = excluded.status,
                    decided_by = excluded.decided_by,
                    decided_ms = excluded.decided_ms,
                    reason = excluded.reason,
                    created_ms = excluded.created_ms",
                params![
                    record.approval_id,
                    record.repository,
                    pull_request_number,
                    record.candidate_id,
                    record.revision,
                    record.author,
                    association,
                    status,
                    record.decided_by,
                    decided_ms,
                    record.reason,
                    created_ms,
                ],
            )
            .map_err(text)?;
        transaction.commit().map_err(text)
    }

    /// Return all persisted PR approval records ordered deterministically by creation time.
    pub fn list_pr_approvals(&self) -> Result<Vec<PrApprovalRecord>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT approval_id, repository, pull_request_number, candidate_id, revision,
                        author, association, status, decided_by, decided_ms, reason, created_ms
                 FROM fleet_pr_approvals
                 ORDER BY created_ms ASC, approval_id ASC",
            )
            .map_err(text)?;
        let mut rows = statement.query([]).map_err(text)?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().map_err(text)? {
            records.push(decode_pr_approval_row(row)?);
        }
        Ok(records)
    }

    /// Record or update a realized Nix derivation build hit in `nix_build_reuse`.
    pub fn record_nix_build_reuse(&mut self, hit: &CachedBuildHit) -> Result<(), String> {
        let output_paths_json = serde_json::to_string(&hit.output_paths).map_err(text)?;
        let built_at_ms = u64_to_i64(hit.built_at_ms)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        transaction
            .execute(
                "INSERT INTO nix_build_reuse (drv_hash, output_paths_json, built_at_ms)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(drv_hash) DO UPDATE SET
                    output_paths_json = excluded.output_paths_json,
                    built_at_ms = excluded.built_at_ms",
                params![hit.drv_hash, output_paths_json, built_at_ms],
            )
            .map_err(text)?;
        transaction.commit().map_err(text)
    }

    /// Look up one previously realized Nix derivation build hit by `drv_hash`.
    pub fn lookup_nix_build_reuse(&self, drv_hash: &str) -> Result<Option<CachedBuildHit>, String> {
        match self.connection.query_row(
            "SELECT drv_hash, output_paths_json, built_at_ms
             FROM nix_build_reuse
             WHERE drv_hash = ?1",
            params![drv_hash],
            |row| {
                let drv_hash: String = row.get(0)?;
                let output_paths_json: String = row.get(1)?;
                let built_at_ms: i64 = row.get(2)?;
                Ok((drv_hash, output_paths_json, built_at_ms))
            },
        ) {
            Ok((drv_hash, output_paths_json, built_at_ms)) => Ok(Some(CachedBuildHit {
                drv_hash,
                output_paths: serde_json::from_str(&output_paths_json).map_err(text)?,
                built_at_ms: i64_to_u64(built_at_ms)?,
            })),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(error) => Err(text(error)),
        }
    }

    /// Insert or update one remediation attempt record in `fleet_remediation_attempts`.
    ///
    /// Runs in an `IMMEDIATE` SQLite transaction, enforces [`MAX_REMEDIATION_ATTEMPT_ROWS`]
    /// on newly inserted rows, and rejects invalid or out-of-bounds field values.
    ///
    /// # Errors
    /// Returns a diagnostic string when validation fails, the bounded row limit is
    /// reached, or SQLite cannot commit the transaction.
    pub fn record_remediation_attempt(
        &mut self,
        record: &RemediationAttemptRecord,
        repository: &str,
        branch: &str,
        revision: &str,
        work_identity: Option<&str>,
        prompt_summary: &str,
    ) -> Result<(), String> {
        let finished_ms = if record.active {
            None
        } else {
            Some(self.now_ms().max(record.started_ms))
        };
        let row = RemediationAttemptRow {
            record,
            repository,
            branch,
            revision,
            finished_ms,
            work_identity,
            prompt_summary,
        };
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        upsert_remediation_attempt_tx(&transaction, &row, true)?;
        transaction.commit().map_err(text)
    }

    /// Return persisted remediation attempt records ordered deterministically by
    /// `started_ms ASC, attempt_number ASC`, optionally filtered by `fingerprint`.
    ///
    /// # Errors
    /// Returns a diagnostic string when `fingerprint` is invalid or SQLite fails
    /// to read or decode the stored rows.
    pub fn list_remediation_attempts(
        &self,
        fingerprint: Option<&str>,
    ) -> Result<Vec<RemediationAttemptRecord>, String> {
        query_remediation_attempts(&self.connection, fingerprint)
    }

    /// Evaluate a CI or deploy-guard failure report against `policy` and durable
    /// remediation history inside one `IMMEDIATE` SQLite transaction.
    ///
    /// Persists a new active `fleet_remediation_attempts` row with deterministic
    /// `attempt_key` and BLAKE3 `work_identity` only when [`plan_remediation`]
    /// returns [`RemediationDecision::EnqueueRepairWork`]. All non-enqueue
    /// outcomes persist nothing and return `enqueued: false`.
    ///
    /// # Errors
    /// Returns a diagnostic string when input validation fails, the bounded row
    /// limit is reached, or SQLite cannot commit the transaction.
    pub fn enqueue_remediation_work(
        &mut self,
        policy: &RemediationPolicy,
        report: &RemediationFailureReport,
        now_ms: u64,
    ) -> Result<RemediationApplyOutcome, String> {
        let fingerprint = compute_failure_fingerprint(report).map_err(diagnostic)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let history = query_remediation_attempts(&transaction, Some(&fingerprint))?;
        let decision = plan_remediation(policy, report, &history, now_ms).map_err(diagnostic)?;

        let (enqueued, attempt_key, work_identity) = match &decision {
            RemediationDecision::EnqueueRepairWork(plan) => {
                let attempt_key = remediation_attempt_key(&plan.fingerprint, plan.attempt_number);
                let work_identity = remediation_work_identity(&attempt_key, &plan.candidate_id)?;
                let record = RemediationAttemptRecord {
                    fingerprint: plan.fingerprint.clone(),
                    candidate_id: plan.candidate_id.clone(),
                    attempt_number: plan.attempt_number,
                    started_ms: now_ms,
                    active: true,
                };
                let row = RemediationAttemptRow {
                    record: &record,
                    repository: &plan.repository,
                    branch: &plan.branch,
                    revision: &plan.revision,
                    finished_ms: None,
                    work_identity: Some(&work_identity),
                    prompt_summary: &plan.prompt_summary,
                };
                upsert_remediation_attempt_tx(&transaction, &row, false)?;
                (true, Some(attempt_key), Some(work_identity))
            }
            RemediationDecision::Disabled
            | RemediationDecision::BranchNotEligible { .. }
            | RemediationDecision::SkipActiveDuplicate { .. }
            | RemediationDecision::DeferCooldown { .. }
            | RemediationDecision::EscalateOperator { .. } => (false, None, None),
        };

        transaction.commit().map_err(text)?;
        Ok(RemediationApplyOutcome {
            fingerprint,
            decision,
            enqueued,
            attempt_key,
            work_identity,
        })
    }
}
