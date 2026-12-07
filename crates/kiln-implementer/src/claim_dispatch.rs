//! Work claiming, dispatch reservation, transport, and execution start.

use super::*;

impl Implementer {
    /// Transactional currentness observation, not a physical resource grant.
    /// A caller must separately reserve its effect before external transport.
    pub fn authorize_current(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
    ) -> Result<ImplementationAttempt, String> {
        self.with_attempt_ledger_read(|attempts| {
            if !attempts.is_current(identity, fence, now_ms) {
                return Err(kiln_types::Diagnostic::new(
                    "implementation_fence_stale",
                    "attempt.fence",
                    "attempt does not own the current unexpired claim",
                ));
            }
            attempts.get(identity).cloned().ok_or_else(|| {
                kiln_types::Diagnostic::new(
                    "implementation_attempt_missing",
                    "attempt.identity",
                    "attempt is not retained",
                )
            })
        })
    }

    /// Resolve the frozen contract for one current active unexpired claim.
    /// Historical work is available only for an explicitly retained FinishActive
    /// supersession; this never authorizes publication of superseded results.
    // r[impl kiln.implementation.current_authority]
    pub fn active_work(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
    ) -> Result<ImplementationWork, String> {
        self.with_ledgers_read(|work, attempts| {
            let refusal = || kiln_types::Diagnostic::new(
                "implementation_frozen_work_stale", "attempt.work",
                "frozen work requires a current active claim and explicit finish-active lineage",
            );
            if !attempts.is_current(identity, fence, now_ms) { return Err(refusal()); }
            let attempt = attempts.get(identity).ok_or_else(refusal)?;
            let current = work.get(&attempt.canonical_key).ok_or_else(refusal)?;
            if current.identity()? == attempt.work_identity && current.revision == attempt.work_revision {
                return Ok(current.clone());
            }
            if attempt.superseded_by != Some(current.revision) || current.revision <= attempt.work_revision {
                return Err(refusal());
            }
            let mut frozen = work.superseded().iter().filter(|retained| {
                retained.revision == attempt.work_revision && retained.base == attempt.base
                    && retained.identity().is_ok_and(|id| id == attempt.work_identity)
                    && retained.canonical_key().is_ok_and(|key| key == attempt.canonical_key)
            });
            let retained = frozen.next().ok_or_else(refusal)?;
            if frozen.next().is_some() { return Err(refusal()); }
            Ok(retained.clone())
        })
    }

    /// Record an independently observed provider termination; never infer it
    /// from a timeout, expired lease, failed cancellation or missing process.
    pub fn reconcile_unknown(
        &mut self,
        identity: &ContentId,
        fence: u64,
        termination: &kiln_types::ExternalRef,
    ) -> Result<(), String> {
        self.with_attempt_ledger(|attempts| {
            attempts.reconcile_unknown(identity, fence, termination)
        })?;
        grant_issuance::resolve_unknown_for_attempt(&self.database, identity, termination)
    }

    /// Retain immutable operator-admitted resource/profile requirements for an
    /// exact current work version. Readiness never grants provider resources.
    pub fn attach_work_needs(
        &mut self,
        attachment: &kiln_ci_core::inventory::WorkNeedsAttachment,
    ) -> Result<ContentId, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (admission, _) = load::<kiln_ci_core::fair_admission::AdmissionLedger>(
            &transaction,
            "fair-admission-v1",
        )?;
        let policy = admission
            .policy
            .as_ref()
            .ok_or("requirements need a current admitted policy")?
            .identity()
            .map_err(diagnostic)?;
        let current = work
            .current()
            .find(|work| {
                work.identity()
                    .is_ok_and(|id| id == attachment.work_identity)
                    && work.revision == attachment.work_revision
            })
            .ok_or("requirements do not bind current admitted work")?;
        attachment
            .validate_for(
                &current.identity().map_err(diagnostic)?,
                current.revision,
                &policy,
            )
            .map_err(text)?;
        let identity = attachment.identity().map_err(text)?;
        let key = format!(
            "needs:{}:{}",
            attachment.work_identity.as_str(),
            policy.as_str()
        );
        let (existing, version) =
            load::<Option<kiln_ci_core::inventory::WorkNeedsAttachment>>(&transaction, &key)?;
        if existing
            .as_ref()
            .is_some_and(|existing| existing != attachment)
        {
            return Err("work version already has different admitted requirements".to_string());
        }
        if existing.is_none() {
            save(&transaction, &key, version, &Some(attachment))?;
        }
        transaction.commit().map_err(text)?;
        Ok(identity)
    }

    /// Return only requirements matching the current work and caller-selected
    /// policy. Historical attachments remain auditable but cannot explain new work.
    pub fn work_needs(
        &mut self,
        work_identity: &ContentId,
        policy_identity: &ContentId,
    ) -> Result<Option<kiln_ci_core::inventory::WorkNeedsAttachment>, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (admission, _) = load::<kiln_ci_core::fair_admission::AdmissionLedger>(
            &transaction,
            "fair-admission-v1",
        )?;
        let policy = admission
            .policy
            .as_ref()
            .ok_or("requirements need a current admitted policy")?
            .identity()
            .map_err(diagnostic)?;
        if &policy != policy_identity {
            return Err("requirements policy is no longer current".into());
        }
        let current = work
            .current()
            .find(|work| work.identity().is_ok_and(|id| &id == work_identity))
            .ok_or("work identity is not current")?;
        let key = format!("needs:{}:{}", work_identity.as_str(), policy.as_str());
        let (attachment, _) =
            load::<Option<kiln_ci_core::inventory::WorkNeedsAttachment>>(&transaction, &key)?;
        if let Some(attachment) = &attachment {
            attachment
                .validate_for(work_identity, current.revision, policy_identity)
                .map_err(text)?;
        }
        transaction.commit().map_err(text)?;
        Ok(attachment)
    }

    /// Persist the transport intent and, for a fresh start, its launch in the
    /// same transaction. `Recover` after a possible prior dispatch carries the
    /// recorded launch; the caller MUST recover with it instead of dispatching.
    /// The launch sends no frozen request of its own.
    pub fn begin_dispatch_transport(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        plan: &ContentId,
        launch: Option<&kiln_impl_core::TransportLaunch>,
    ) -> Result<kiln_impl_core::TransportStart, String> {
        self.begin_dispatch_transport_sending(identity, fence, now_ms, plan, launch, None)
    }

    /// [`Self::begin_dispatch_transport`] for a launch that sends `request`:
    /// a fresh start records it for that launch in the same transaction as
    /// the intent and launch, under its own implementation-state kind.
    pub fn begin_dispatch_transport_sending(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        plan: &ContentId,
        launch: Option<&kiln_impl_core::TransportLaunch>,
        request: Option<&kiln_impl_core::FrozenRequest>,
    ) -> Result<kiln_impl_core::TransportStart, String> {
        self.with_launches(|attempts, launches, requests| {
            let previously_started =
                attempts.begin_dispatch_transport(identity, fence, now_ms, plan)?;
            let start = launches.start(identity, previously_started, launch)?;
            requests.record(identity, &start, launch, request);
            Ok(start)
        })
    }

    /// The launch recorded for an attempt, if any. It directs recovery only
    /// while the attempt's transport intent exists.
    pub fn dispatch_launch(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<kiln_impl_core::TransportLaunch>, String> {
        let transaction = self.connection.transaction().map_err(text)?;
        let (launches, _) =
            load::<kiln_impl_core::TransportLaunches>(&transaction, TRANSPORT_LAUNCH_KIND)?;
        transaction.commit().map_err(text)?;
        Ok(launches.recall(identity))
    }

    /// The request file the attempt's recorded launch sent, only while its
    /// transport intent and that exact launch are recorded. `None` for a
    /// launch an earlier binary recorded: it sent the admitted request.
    pub fn dispatch_request(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<kiln_impl_core::FrozenRequest>, String> {
        let transaction = self.connection.transaction().map_err(text)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (launches, _) =
            load::<kiln_impl_core::TransportLaunches>(&transaction, TRANSPORT_LAUNCH_KIND)?;
        let (requests, _) =
            load::<kiln_impl_core::TransportRequests>(&transaction, TRANSPORT_REQUEST_KIND)?;
        transaction.commit().map_err(text)?;
        Ok(requests.recall(
            identity,
            launches.recall(identity).as_ref(),
            attempts.dispatch_requires_recovery(identity),
        ))
    }

    /// The attempt, its transport intent, recorded launch and sent request
    /// from one read transaction that saves nothing, so a read-only ledger
    /// ([`Self::open_read_only`]) answers it. `None` for an attempt the
    /// ledger does not hold.
    pub fn dispatch_record(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<DispatchRecord>, String> {
        let transaction = self.connection.transaction().map_err(text)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (launches, _) =
            load::<kiln_impl_core::TransportLaunches>(&transaction, TRANSPORT_LAUNCH_KIND)?;
        let (requests, _) =
            load::<kiln_impl_core::TransportRequests>(&transaction, TRANSPORT_REQUEST_KIND)?;
        transaction.commit().map_err(text)?;
        let Some(attempt) = attempts.get(identity).cloned() else {
            return Ok(None);
        };
        let transport_started = attempts.dispatch_requires_recovery(identity);
        let launch = launches.recall(identity);
        let request = requests.recall(identity, launch.as_ref(), transport_started);
        Ok(Some(DispatchRecord {
            attempt,
            transport_started,
            launch,
            request,
        }))
    }

    /// Install or remove the optional mirror observer.
    pub fn set_mirror(&mut self, mirror: Option<Box<dyn MirrorObserver>>) {
        self.mirror = mirror;
    }

    /// Install or remove the optional swarm overlap check.
    ///
    /// The check runs before an exact campaign claim and returns a cause when an
    /// open external claim overlaps the work. It cannot approve or widen work.
    pub fn set_overlap(&mut self, overlap: Option<OverlapCheck>) {
        self.overlap = overlap;
    }

    pub(crate) fn mirror_reconcile(&mut self, now_ms: u64) {
        if self.mirror.is_none() {
            return;
        }
        let Ok(snapshots) = self.swarm_snapshots() else {
            return;
        };
        if let Some(observer) = self.mirror.as_mut() {
            let _ = observer.reconcile(&snapshots, now_ms);
        }
    }

    /// Claim the highest-ranked eligible work unit that is not already claimed.
    ///
    /// A second scheduler receives `None` when no other eligible work remains.
    // r[impl kiln.implementation.durable_store]
    pub fn claim_next(
        &mut self,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<Option<ImplementationAttempt>, String> {
        Ok(self
            .claim_next_deferred(now_ms, lease_ms, &|_| None)?
            .attempt)
    }

    /// Claim the next eligible work unit, deferring candidates the caller names.
    ///
    /// A deferred candidate keeps its cause for operator output and does not
    /// consume budget or a lease. Everything else matches [`Self::claim_next`].
    /// The new claim is admitted as an exact `ClaimAcquire` invocation inside
    /// the claim transaction; a denial commits nothing.
    ///
    /// # Errors
    /// Returns the ledger diagnostic when admission fails for a reason other
    /// than another claimant, exhausted budget, prior verification or recovery,
    /// or the redacted authority refusal for the selected claim.
    pub fn claim_next_deferred(
        &mut self,
        now_ms: u64,
        lease_ms: u64,
        defer: &dyn Fn(&ImplementationWork) -> Option<String>,
    ) -> Result<ClaimSelection, String> {
        let lease = lease_ms.to_string();
        let selection = self.with_claim_ledgers(|ledger, attempts, governed, authority, profile| {
            let expired = attempts.expire(now_ms)?;
            let mut attempts_mutated = !expired.is_empty();
            let mut deferred = Vec::new();
            for row in ledger.ranked() {
                let Some(work) = ledger
                    .current()
                    .find(|work| {
                        work.identity()
                            .is_ok_and(|identity| identity == row.identity)
                    })
                    .cloned()
                else {
                    continue;
                };
                if let Some(cause) = defer(&work) {
                    let identity = work
                        .identity()
                        .map(|identity| identity.as_str().to_owned())
                        .unwrap_or_default();
                    deferred.push((identity, cause));
                    continue;
                }
                // r[impl kiln.admission.host_owner]
                // A host-owner policy counts only claims made through admission.
                if governed {
                    return Err(kiln_types::Diagnostic::new(
                        "host_owner_admission_required",
                        "attempt.claim",
                        "a host-owner admission policy governs this store; claim through admission",
                    ));
                }
                match attempts.claim(&work, now_ms, lease_ms) {
                    Ok(attempt) => {
                        admission::authorize_claim(
                            ledger,
                            authority,
                            profile,
                            Some(&attempt),
                            &[&lease],
                            now_ms,
                        )?;
                        attempts_mutated = true;
                        return Ok((
                            ClaimSelection {
                                attempt: Some(attempt),
                                deferred,
                            },
                            attempts_mutated,
                        ));
                    }
                    Err(error)
                        if matches!(
                            error.code.as_str(),
                            "implementation_already_claimed"
                                | "implementation_budget_exhausted"
                                | "implementation_already_verified"
                                | "implementation_reconciliation_required"
                        ) => {}
                    Err(error) => return Err(error),
                }
            }
            Ok((
                ClaimSelection {
                    attempt: None,
                    deferred,
                },
                attempts_mutated,
            ))
        })?;
        if selection.attempt.is_some() {
            self.mirror_reconcile(now_ms);
        }
        Ok(selection)
    }

    /// Return every attempt with the work facts a swarm mirror needs.
    ///
    /// # Errors
    /// Returns the ledger diagnostic when the store cannot be read.
    pub fn swarm_snapshots(
        &mut self,
    ) -> Result<Vec<kiln_impl_core::swarm::AttemptSnapshot>, String> {
        self.with_ledgers_read(|ledger, attempts| {
            let mut snapshots = Vec::new();
            for attempt in attempts.attempts() {
                let Some(work) = ledger.current().find(|work| {
                    work.identity()
                        .is_ok_and(|identity| identity == attempt.work_identity)
                }) else {
                    continue;
                };
                let scope = work
                    .permitted_paths
                    .first()
                    .cloned()
                    .unwrap_or_else(|| work.project.clone());
                let base_revision = attempt
                    .base
                    .as_ref()
                    .map(|base| base.native_id.as_str().to_owned())
                    .unwrap_or_default();
                let lease_ms = attempt.lease_until_ms.saturating_sub(attempt.claimed_at_ms);
                let lease_minutes = u32::try_from((lease_ms / 60_000).max(1)).unwrap_or(u32::MAX);
                snapshots.push(kiln_impl_core::swarm::AttemptSnapshot {
                    identity: attempt.identity.as_str().to_owned(),
                    fence: attempt.fence,
                    terminal: !attempt.phase.is_active(),
                    repository: work.repository.clone(),
                    scope,
                    base_revision,
                    lease_minutes,
                });
            }
            Ok(snapshots)
        })
    }

    pub fn renew(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<u64, String> {
        let facts = self.authority_facts(identity, fence)?;
        let lease = lease_ms.to_string();
        let request = facts.request(
            ProtectedOperation::ClaimRenew,
            identity.as_str(),
            NO_EXPECTED_TARGET,
            &[&lease],
            None,
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        self.with_attempt_ledger(|attempts| attempts.renew(identity, fence, now_ms, lease_ms))
    }

    // r[impl kiln.implementation.authority.dispatch]
    /// Reserve one provider dispatch for a current attempt.
    ///
    /// The reservation's exact `Dispatch` request is admitted inside the
    /// transaction that writes it, after the attempt ledger's fence and phase
    /// checks and before anything is saved; a denial saves nothing.
    ///
    /// # Errors
    /// Returns the ledger refusal or the redacted authority denial.
    pub fn reserve_dispatch(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        plan: &ContentId,
        provider_profile: &kiln_types::ProviderProfileId,
    ) -> Result<DispatchReservation, String> {
        self.with_dispatch_ledgers(now_ms, true, |work, attempts, gate| {
            let reservation = attempts
                .reserve_dispatch(identity, fence, now_ms, plan, provider_profile)
                .map_err(diagnostic)?;
            let attempt = attempts.get(identity).ok_or("authority: attempt missing")?;
            let work = authority_bridge::frozen_work(work, attempt)
                .ok_or("authority: attempt work missing")?;
            authorize_reservation(gate, work, attempt, &reservation)?;
            Ok(reservation)
        })
    }

    // r[impl kiln.implementation.authority.dispatch]
    /// Admit and reserve one bounded dispatch plan for a current attempt.
    ///
    /// Like [`Self::reserve_dispatch`], the exact `Dispatch` request is
    /// admitted inside the reserving transaction before anything is saved. A
    /// session admitted by [`Self::authorize_dispatch_plan`] for the same
    /// request is revalidated rather than granted twice.
    ///
    /// # Errors
    /// Returns the attachment, ledger or redacted authority refusal.
    pub fn reserve_dispatch_plan(
        &mut self,
        work: &ImplementationWork,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        plan: &ImplementationDispatchPlan,
    ) -> Result<DispatchReservation, String> {
        if let Some(execution) = &plan.execution {
            let retained =
                self.work_needs(&plan.work_identity, &execution.requirements.policy_identity)?;
            if retained.as_ref() != Some(&execution.requirements) {
                return Err("dispatch requirements differ from current admitted attachment".into());
            }
        }
        self.with_dispatch_ledgers(now_ms, true, |_, attempts, gate| {
            let reservation = attempts
                .reserve_dispatch_plan(work, identity, fence, now_ms, plan)
                .map_err(diagnostic)?;
            let attempt = attempts.get(identity).ok_or("authority: attempt missing")?;
            authorize_reservation(gate, work, attempt, &reservation)?;
            Ok(reservation)
        })
    }

    // r[impl kiln.implementation.authority.dispatch]
    /// Admit the exact `Dispatch` request [`Self::reserve_dispatch_plan`]
    /// will make for `plan`, changing no attempt or reservation state.
    ///
    /// A shell that reads a credential before reserving calls this first, so
    /// an authority denial happens before the credential is read. The
    /// reservation then revalidates this session in its own transaction.
    ///
    /// # Errors
    /// Returns the ledger refusal the reservation would return or the
    /// redacted authority denial.
    pub fn authorize_dispatch_plan(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        plan: &ImplementationDispatchPlan,
    ) -> Result<(), String> {
        self.with_dispatch_ledgers(now_ms, false, |work, attempts, gate| {
            let work = work
                .current()
                .chain(work.superseded().iter())
                .find(|work| {
                    work.identity()
                        .is_ok_and(|work_identity| work_identity == plan.work_identity)
                })
                .ok_or("authority: dispatch plan work is not retained")?;
            // The reservation is computed on this transaction's copy of the
            // ledger, which is never saved.
            let reservation = attempts
                .reserve_dispatch_plan(work, identity, fence, now_ms, plan)
                .map_err(diagnostic)?;
            let attempt = attempts.get(identity).ok_or("authority: attempt missing")?;
            authorize_reservation(gate, work, attempt, &reservation)
        })
    }

    pub fn dispatch_plan(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<ImplementationDispatchPlan>, String> {
        self.with_attempt_ledger_read(|attempts| Ok(attempts.dispatch_plan(identity).cloned()))
    }

    pub fn dispatch_requires_recovery(&mut self, identity: &ContentId) -> Result<bool, String> {
        self.with_attempt_ledger_read(|attempts| Ok(attempts.dispatch_requires_recovery(identity)))
    }

    pub fn dispatch_reservation(
        &mut self,
        identity: &ContentId,
    ) -> Result<Option<DispatchReservation>, String> {
        self.with_attempt_ledger_read(|attempts| {
            Ok(attempts.dispatch_reservation(identity).cloned())
        })
    }

    // r[impl kiln.implementation.authority.dispatch]
    /// Record the started execution of a reserved dispatch: the durable
    /// launch record.
    ///
    /// The exact `Dispatch` request for the reservation's effect and this
    /// workflow is admitted inside the recording transaction, after the
    /// attempt ledger's checks and before anything is saved; a denial records
    /// nothing.
    ///
    /// # Errors
    /// Returns the ledger refusal or the redacted authority denial.
    pub fn start_execution(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        workflow: &kiln_types::ExternalRef,
    ) -> Result<(), String> {
        self.with_dispatch_ledgers(now_ms, true, |work, attempts, gate| {
            attempts
                .start_execution(identity, fence, now_ms, workflow)
                .map_err(diagnostic)?;
            let attempt = attempts.get(identity).ok_or("authority: attempt missing")?;
            let work = authority_bridge::frozen_work(work, attempt)
                .ok_or("authority: attempt work missing")?;
            let plan = attempt
                .dispatch
                .as_ref()
                .map(|dispatch| dispatch.plan.as_str())
                .unwrap_or_default();
            authority_bridge::authorize_dispatch(
                gate,
                work,
                attempt,
                &[
                    plan,
                    workflow.provider_namespace.as_str(),
                    workflow.native_kind.as_str(),
                    workflow.native_id.as_str(),
                ],
            )
        })
    }

    pub fn reconcile_dispatch(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        observed: &kiln_types::ExternalRef,
    ) -> Result<(), String> {
        // r[impl kiln.implementation.authority.reconcile]
        // Adopting an observed run settles the original dispatch effect: a
        // fresh invocation (new nonce) bound to the same reservation effect.
        let facts = self.authority_facts(identity, fence)?;
        let effect = facts
            .attempt
            .dispatch
            .as_ref()
            .map(|dispatch| dispatch.effect_id.as_str().to_string())
            .ok_or("dispatch reconciliation requires a durable reservation")?;
        let request = facts.request(
            ProtectedOperation::Dispatch,
            &effect,
            NO_EXPECTED_TARGET,
            &[
                observed.provider_namespace.as_str(),
                observed.native_kind.as_str(),
                observed.native_id.as_str(),
            ],
            None,
        )?;
        let currentness = self.attempt_currentness(identity, fence, now_ms);
        self.authorize_and_revalidate(&request, currentness, now_ms)?;
        self.with_attempt_ledger(|attempts| {
            attempts.reconcile_dispatch(identity, fence, now_ms, observed)
        })
    }

    /// End an attempt whose provider states that no worker effect of it can
    /// have started; see `AttemptLedger::settle_dispatch_without_execution`.
    pub fn settle_dispatch_without_execution(
        &mut self,
        identity: &ContentId,
        fence: u64,
        now_ms: u64,
        cause: &str,
    ) -> Result<(), String> {
        let result = self.with_launches(|attempts, launches, requests| {
            attempts.settle_dispatch_without_execution(identity, fence, now_ms, cause)?;
            launches.remove(identity);
            requests.remove(identity);
            Ok(())
        });
        if result.is_ok() {
            self.mirror_reconcile(now_ms);
        }
        result
    }
}
