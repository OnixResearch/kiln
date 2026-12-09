//! Claiming the next eligible work item, reserving its dispatch plan,
//! securing its Kiln claim scope, applying DRF fair-share ranking, and
//! decoupling transient foreign-swarm mirror outages.

use std::collections::BTreeMap;

struct ClaimEnv<'a> {
    inventory: &'a kiln_adapter_herdr::HerdrInventory,
    config: &'a crate::config::FleetConfig,
    foreign: &'a [kiln_fleet_core::ForeignClaim],
    now_ms: u64,
}

struct CandidateContext<'a> {
    held: &'a [kiln_fleet_core::FleetScope],
    inventory: &'a kiln_adapter_herdr::HerdrInventory,
    config: &'a crate::config::FleetConfig,
    effect: &'a super::EffectContext<'a>,
}

impl super::super::cycle::Dispatcher {
    // r[impl kiln.fleet.dispatch]
    // r[impl kiln.fleet.dispatch.foreign_decouple]
    // r[impl kiln.fleet.cycle.autonomous_control]
    pub(crate) fn claim_next(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        context: &super::EffectContext<'_>,
        deferred: &mut super::super::cycle::DeferredQueue,
    ) -> Result<bool, String> {
        let Some(foreign) = self.resolve_foreign_claims(context, deferred) else {
            return Ok(false);
        };
        let config = std::sync::Arc::clone(&self.service.config);
        let snap = self.store.fleet_snapshot(context.now_ms)?;
        let held = collect_held_scopes_from_state(&snap.fleet, context.now_ms, &foreign);
        let inventory = herdr.inventory();
        let candidate_ctx = CandidateContext {
            held: &held,
            inventory,
            config: &config,
            effect: context,
        };

        let mut fair_candidates = Vec::new();
        let mut eligible_machines: BTreeMap<kiln_types::ContentId, String> = BTreeMap::new();
        for row in snap.work.ranked() {
            let Some(work) = snap.work.get(&row.canonical_key) else {
                continue;
            };
            if !is_work_claimable(&snap.attempts, work, context.now_ms) {
                continue;
            }
            if let Ok(machine) = evaluate_candidate_outcome(work, &candidate_ctx)
                && let Ok(identity) = work.identity()
            {
                eligible_machines.insert(identity.clone(), machine);
                fair_candidates.push(kiln_fleet_core::fairness::FairWorkCandidate {
                    work_id: identity.as_str().to_owned(),
                    tenant: work.repository.to_ascii_lowercase(),
                    repository: work.repository.clone(),
                    priority: super::super::helpers::fairness::work_priority_to_fair_priority(
                        work.priority,
                    ),
                    needs_gpu: false,
                });
            }
        }

        if fair_candidates.is_empty() {
            if self.service.cluster().is_some() {
                // In cluster mode, compute deferral telemetry strictly read-only
                // from the snapshot so we never execute a local SQLite write.
                for row in snap.work.ranked() {
                    let Some(work) = snap.work.get(&row.canonical_key) else {
                        continue;
                    };
                    if !is_work_claimable(&snap.attempts, work, context.now_ms) {
                        continue;
                    }
                    if let Err(reason) = evaluate_candidate_outcome(work, &candidate_ctx) {
                        let work_label = work.identity().ok().map(|id| id.as_str().to_owned());
                        deferred.push(crate::controls::DeferredItem {
                            work: work_label,
                            reason,
                        });
                    }
                }
                return Ok(false);
            }
            let chosen: std::cell::RefCell<Option<(kiln_types::ContentId, String)>> =
                std::cell::RefCell::new(None);
            let defer = |work: &kiln_impl_core::ImplementationWork| -> Option<String> {
                evaluate_candidate(work, &candidate_ctx, &chosen)
            };
            let selection = self.store.claim_next_deferred(
                context.now_ms,
                config.policy.attempt_lease_ms,
                &defer,
            )?;
            self.record_selection_deferrals(&selection.deferred, deferred);
            return Ok(false);
        }

        let usage = super::super::helpers::fairness::collect_tenant_usage(
            &snap,
            context.now_ms,
            &|_| None,
        );
        let total_attempt_slots =
            super::super::helpers::fairness::compute_total_attempt_slots(&self.service)
                .unwrap_or(kiln_fleet_core::fairness::DEFAULT_MAX_ACTIVE_ATTEMPTS);
        let quotas = super::super::helpers::fairness::build_tenant_quotas(
            &self.service,
            &self.tenant_quotas,
            &fair_candidates,
            &usage,
            total_attempt_slots,
        );
        let plan = kiln_fleet_core::fairness::rank_work_fair_share(
            &fair_candidates,
            &quotas,
            &usage,
            kiln_fleet_core::fairness::FleetCapacity {
                total_attempt_slots,
                total_gpu_slots: 0,
            },
        );

        let mut quota_deferrals: BTreeMap<String, String> = BTreeMap::new();
        let mut selected_id: Option<kiln_types::ContentId> = None;
        for entry in &plan.entries {
            match &entry.decision {
                kiln_fleet_core::fairness::FairWorkDecision::Admit
                | kiln_fleet_core::fairness::FairWorkDecision::BorrowIdle => {
                    if selected_id.is_none()
                        && let Ok(cid) = kiln_types::ContentId::from_blake3_hex(&entry.work_id)
                    {
                        selected_id = Some(cid);
                    }
                }
                kiln_fleet_core::fairness::FairWorkDecision::DeferQuota { reason } => {
                    quota_deferrals.insert(entry.work_id.clone(), reason.clone());
                }
                kiln_fleet_core::fairness::FairWorkDecision::DeferCapacity => {
                    quota_deferrals.insert(
                        entry.work_id.clone(),
                        "deferred by fleet fair-share capacity".to_owned(),
                    );
                }
            }
        }

        let Some(target_work_id) = selected_id else {
            let pairs: Vec<(String, String)> = quota_deferrals.into_iter().collect();
            self.record_selection_deferrals(&pairs, deferred);
            return Ok(false);
        };

        let attempt_and_machine = if self.service.cluster().is_some() {
            let pairs: Vec<(String, String)> = quota_deferrals.into_iter().collect();
            self.record_selection_deferrals(&pairs, deferred);
            let op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::ClaimSpecificWork {
                work_identity: target_work_id.clone(),
                lease_ms: config.policy.attempt_lease_ms,
            };
            let claimed = self
                .service
                .replicate_dispatch_op::<Option<kiln_impl_core::ImplementationAttempt>>(
                    &op,
                    context.now_ms,
                )?
                .flatten();
            let machine_label = eligible_machines.get(&target_work_id).cloned();
            claimed.zip(machine_label.map(|label| (target_work_id, label)))
        } else {
            let chosen: std::cell::RefCell<Option<(kiln_types::ContentId, String)>> =
                std::cell::RefCell::new(None);
            let defer = |work: &kiln_impl_core::ImplementationWork| -> Option<String> {
                let Ok(identity) = work.identity() else {
                    return Some("work has invalid identity".to_owned());
                };
                if identity == target_work_id
                    && let Some(machine) = eligible_machines.get(&identity).cloned()
                {
                    chosen.replace(Some((identity, machine)));
                    return None;
                }
                if let Some(reason) = quota_deferrals.get(identity.as_str()) {
                    return Some(reason.clone());
                }
                if let Err(reason) = evaluate_candidate_outcome(work, &candidate_ctx) {
                    return Some(reason);
                }
                Some(format!(
                    "deferred by DRF fair-share ranking in favor of {}",
                    target_work_id.as_str()
                ))
            };
            let selection = self.store.claim_next_deferred(
                context.now_ms,
                config.policy.attempt_lease_ms,
                &defer,
            )?;
            self.record_selection_deferrals(&selection.deferred, deferred);
            match selection.attempt {
                Some(attempt) => {
                    let chosen_pair = chosen
                        .into_inner()
                        .ok_or_else(|| "claimed work had no chosen machine".to_owned())?;
                    Some((attempt, chosen_pair))
                }
                None => None,
            }
        };
        let Some((attempt, (work_identity, machine_label))) = attempt_and_machine else {
            return Ok(false);
        };
        let env = ClaimEnv {
            inventory,
            config: &config,
            foreign: &foreign,
            now_ms: context.now_ms,
        };
        self.finalize_claimed_attempt(&attempt, &work_identity, &machine_label, &env)
    }

    fn resolve_foreign_claims(
        &mut self,
        context: &super::EffectContext<'_>,
        deferred: &mut super::super::cycle::DeferredQueue,
    ) -> Option<Vec<kiln_fleet_core::ForeignClaim>> {
        if let Some(live) = context.foreign {
            return Some(live.to_vec());
        }
        if let Some(cached) = &self.foreign_cache {
            let age_ms = context.now_ms.saturating_sub(cached.fetched_at_ms);
            if age_ms <= self.foreign_stale_ttl_ms {
                let active = cached.active_claims(context.now_ms);
                self.foreign_degraded_count = self.foreign_degraded_count.saturating_add(1);
                crate::log::warn(
                    "dispatch.foreign_mirror_degraded",
                    serde_json::json!({
                        "mode": "stale_cache",
                        "age_ms": age_ms,
                        "ttl_ms": self.foreign_stale_ttl_ms,
                        "cached_claims": active.len(),
                    }),
                );
                return Some(active);
            }
            self.foreign_degraded_count = self.foreign_degraded_count.saturating_add(1);
            crate::log::warn(
                "dispatch.foreign_mirror_stale_expired",
                serde_json::json!({
                    "age_ms": age_ms,
                    "ttl_ms": self.foreign_stale_ttl_ms,
                }),
            );
            deferred.push(crate::controls::DeferredItem {
                work: None,
                reason: format!(
                    "foreign swarm claims stale beyond grace TTL ({age_ms}ms > {}ms)",
                    self.foreign_stale_ttl_ms
                ),
            });
            return None;
        }
        if self.allow_local_fence_on_cold_outage {
            self.foreign_degraded_count = self.foreign_degraded_count.saturating_add(1);
            crate::log::warn(
                "dispatch.foreign_mirror_degraded",
                serde_json::json!({
                    "mode": "local_fence_only",
                    "ttl_ms": self.foreign_stale_ttl_ms,
                }),
            );
            return Some(Vec::new());
        }
        deferred.push(crate::controls::DeferredItem {
            work: None,
            reason: "foreign swarm claims unavailable".to_owned(),
        });
        None
    }

    fn record_selection_deferrals(
        &mut self,
        selection_deferred: &[(String, String)],
        deferred: &mut super::super::cycle::DeferredQueue,
    ) {
        if !selection_deferred.is_empty() {
            if selection_deferred != self.last_deferred.as_slice() {
                crate::log::info(
                    "dispatch.deferred",
                    super::super::helpers::format::bounded_deferred_log_fields(selection_deferred),
                );
                self.last_deferred = selection_deferred.to_vec();
            }
            for (work, reason) in selection_deferred {
                deferred.push(crate::controls::DeferredItem {
                    work: Some(work.clone()),
                    reason: reason.clone(),
                });
            }
        } else if !self.last_deferred.is_empty() {
            self.last_deferred.clear();
        }
    }

    fn finalize_claimed_attempt(
        &mut self,
        attempt: &kiln_impl_core::ImplementationAttempt,
        work_identity: &kiln_types::ContentId,
        machine_label: &str,
        env: &ClaimEnv<'_>,
    ) -> Result<bool, String> {
        if *work_identity != attempt.work_identity {
            emit_attempt_dispatch_failure_trace(
                "unknown/unknown",
                &env.config.machine,
                attempt,
                &format!("kiln@{}/{}", env.config.machine, machine_label),
                env.now_ms,
            );
            self.abandon(
                attempt,
                "claimed work differs from the placed work",
                env.now_ms,
            );
            return Ok(true);
        }
        let work = self
            .store
            .active_work(&attempt.identity, attempt.fence, env.now_ms)?;
        let Some(machine) = env.inventory.machine(machine_label).cloned() else {
            return Err("chosen machine left the inventory".to_owned());
        };
        let plan =
            match super::super::helpers::blueprint::interactive_plan(&work, attempt, &machine) {
                Ok(plan) => plan,
                Err(error) => {
                    emit_attempt_dispatch_failure_trace(
                        &work.repository,
                        &env.config.machine,
                        attempt,
                        &format!("kiln@{}/{}", env.config.machine, machine.label),
                        env.now_ms,
                    );
                    self.abandon(attempt, &error, env.now_ms);
                    return Ok(true);
                }
            };
        let reserve_op =
            crate::gateway::core::mux::dispatch_op::InternalDispatchOp::ReserveDispatchPlan {
                work: Box::new(work.clone()),
                attempt: attempt.identity.clone(),
                fence: attempt.fence,
                plan: Box::new(plan.clone()),
            };
        let reserve_res = match self
            .service
            .replicate_dispatch_op::<bool>(&reserve_op, env.now_ms)
        {
            Ok(Some(_)) => Ok(()),
            Ok(None) => self
                .store
                .reserve_dispatch_plan(&work, &attempt.identity, attempt.fence, env.now_ms, &plan)
                .map(|_| ()),
            Err(error) => Err(error),
        };
        if let Err(error) = reserve_res {
            emit_attempt_dispatch_failure_trace(
                &work.repository,
                &env.config.machine,
                attempt,
                &format!("kiln@{}/{}", env.config.machine, machine.label),
                env.now_ms,
            );
            self.abandon(
                attempt,
                &format!("interactive plan refused: {error}"),
                env.now_ms,
            );
            return Ok(true);
        }
        self.attach_attempt_finalizers(&attempt.identity, env.now_ms);
        self.reserve_attempt_scope(&work, attempt, &machine.label, env)
    }

    fn attach_attempt_finalizers(&mut self, attempt_id: &kiln_types::ContentId, now_ms: u64) {
        // Attach canonical cleanup finalizers so the attempt cannot finish without
        // confirmed worktree, pane, and claim cleanup.
        for key in [
            kiln_fleet_core::finalizers::FinalizerKey::WorktreePruned,
            kiln_fleet_core::finalizers::FinalizerKey::HerdrPaneClosed,
            kiln_fleet_core::finalizers::FinalizerKey::ClaimReleased,
        ] {
            self.step_finalizer(
                attempt_id.as_str(),
                kiln_fleet_core::finalizers::FinalizerCommand::Attach { key },
                now_ms,
            );
        }
    }

    fn reserve_attempt_scope(
        &mut self,
        work: &kiln_impl_core::ImplementationWork,
        attempt: &kiln_impl_core::ImplementationAttempt,
        machine_label: &str,
        env: &ClaimEnv<'_>,
    ) -> Result<bool, String> {
        let short = super::super::helpers::format::short_identity(&attempt.identity);
        let scope = super::super::helpers::blueprint::work_scopes(work)
            .into_iter()
            .next()
            .ok_or("work has no claimable scope")?;
        let lease_ms = env
            .config
            .policy
            .claim_lease_ms
            .min(kiln_fleet_core::max_lease_for(&scope));
        let holder = kiln_fleet_core::FleetAgent {
            tool: super::super::helpers::constants::KILN_HOLDER_TOOL.to_owned(),
            host: env.config.machine.clone(),
            session: short.clone(),
        };
        let purpose = format!("Kiln implementation attempt {short}");
        let scope_text = scope.text();
        let holder_label = format!("{}@{}/{}", holder.tool, holder.host, holder.session);
        let claim_op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::FleetClaim {
            command: crate::gateway::core::mux::dispatch_op::WireDispatchClaimCommand::Acquire {
                scope: scope_text.clone(),
                holder: holder.clone(),
                purpose: purpose.clone(),
                lease_ms,
                attempt: Some(attempt.identity.clone()),
            },
            coordinator: env.config.machine.clone(),
            foreign: env
                .foreign
                .iter()
                .map(crate::gateway::leases::hold::grant::WireForeignClaim::from_core)
                .collect(),
        };
        let outcome = match self
            .service
            .replicate_dispatch_op::<kiln_fleet_core::ClaimOutcome>(&claim_op, env.now_ms)?
        {
            Some(outcome) => outcome,
            None => self
                .store
                .fleet_claim(
                    kiln_fleet_core::ClaimCommand::Acquire {
                        scope,
                        holder,
                        purpose,
                        lease_ms,
                        attempt: Some(attempt.identity.clone()),
                    },
                    env.now_ms,
                    &env.config.machine,
                    env.foreign,
                )?
                .0,
        };
        if let kiln_fleet_core::ClaimOutcome::Conflict(conflict) = outcome {
            let trace = build_claim_conflict_trace_for_dispatch(
                &work.repository,
                &env.config.machine,
                &scope_text,
                &holder_label,
                &conflict,
                attempt.fence,
                env.now_ms,
            );
            crate::merge_train::emit_failure_trace(&trace);
            self.abandon(
                attempt,
                &format!(
                    "attempt scope conflicts with {}",
                    serde_json::json!(conflict)
                ),
                env.now_ms,
            );
            return Ok(true);
        }
        if let kiln_fleet_core::ClaimOutcome::Granted(ref claim) = outcome {
            self.mirror_granted_claim(claim);
        }
        crate::log::info(
            "dispatch.claimed",
            serde_json::json!({ "attempt": attempt.identity, "fence": attempt.fence, "work": attempt.work_identity, "machine": machine_label }),
        );
        Ok(true)
    }

    fn mirror_granted_claim(&mut self, claim: &kiln_fleet_core::FleetClaim) {
        if let Some(issue_identifier) = self
            .service
            .resolve_linear_issue_for_claim(claim, &mut self.store)
        {
            self.service.mirror_linear_event(
                kiln_adapter_linear::mirror::LinearClaimMirrorEvent::Grant {
                    issue_identifier,
                    holder: format!(
                        "{}@{}/{}",
                        claim.holder.tool, claim.holder.host, claim.holder.session
                    ),
                    scope: claim.scope.text(),
                    fence: claim.fence,
                    expires_ms: claim.expires_ms,
                    purpose: claim.purpose.clone(),
                },
            );
        }
    }
}

fn collect_held_scopes_from_state(
    fleet: &kiln_implementer::FleetState,
    now_ms: u64,
    foreign: &[kiln_fleet_core::ForeignClaim],
) -> Vec<kiln_fleet_core::FleetScope> {
    fleet
        .claims
        .live(now_ms)
        .map(|claim| claim.scope.clone())
        .chain(foreign.iter().map(|claim| claim.scope.clone()))
        .collect()
}

fn is_work_claimable(
    attempts: &kiln_impl_core::AttemptLedger,
    work: &kiln_impl_core::ImplementationWork,
    now_ms: u64,
) -> bool {
    let Ok(canonical_key) = work.canonical_key() else {
        return false;
    };
    let Ok(work_identity) = work.identity() else {
        return false;
    };
    if attempts
        .unresolved()
        .any(|attempt| attempt.canonical_key == canonical_key)
    {
        return false;
    }
    if let Some(active) = attempts.current(&canonical_key)
        && active.phase.is_active()
        && active.lease_until_ms > now_ms
    {
        return false;
    }
    if attempts.attempts().any(|attempt| {
        attempt.canonical_key == canonical_key
            && attempt.work_identity == work_identity
            && attempt.phase == kiln_impl_core::AttemptPhase::Verified
    }) {
        return false;
    }
    attempts.consumed_attempts(&canonical_key) < work.budget.attempts
}

fn evaluate_candidate_outcome(
    work: &kiln_impl_core::ImplementationWork,
    candidate_ctx: &CandidateContext<'_>,
) -> Result<String, String> {
    if !work
        .permitted_effects
        .contains(kiln_impl_core::INTERACTIVE_AGENT_EFFECT)
    {
        return Err("work does not permit interactive_agent; left for Lattice".to_owned());
    }
    if work.permitted_paths.is_empty() {
        return Err(
            "work has no permitted_paths; promote with explicit permitted_paths before interactive dispatch"
                .to_owned(),
        );
    }
    if super::super::helpers::blueprint::git_base(work).is_none() {
        return Err("work has no exact git base commit".to_owned());
    }
    let scopes = super::super::helpers::blueprint::work_scopes(work);
    if let Some(scope) = candidate_ctx.held.iter().find(|claim| {
        scopes
            .iter()
            .any(|scope| kiln_fleet_core::overlaps(scope, claim))
    }) {
        return Err(format!("overlaps the live claim on {}", scope.text()));
    }
    let policy = super::super::helpers::constants::default_pressure_policy();
    super::super::helpers::routing::choose_machine_with_policy(
        &super::super::helpers::routing::MachineChoiceInput {
            inventory: candidate_ctx.inventory,
            occupancy: candidate_ctx.effect.occupancy,
            kinds: &candidate_ctx.config.dispatch.kinds,
            repository: &work.repository,
            now_ms: candidate_ctx.effect.now_ms,
            policy: &policy,
        },
    )
    .ok_or_else(|| {
        format!(
            "no free slot within resource ceilings on a machine with a checkout of {}",
            work.repository
        )
    })
}

fn evaluate_candidate(
    work: &kiln_impl_core::ImplementationWork,
    candidate_ctx: &CandidateContext<'_>,
    chosen: &std::cell::RefCell<Option<(kiln_types::ContentId, String)>>,
) -> Option<String> {
    let machine = match evaluate_candidate_outcome(work, candidate_ctx) {
        Ok(machine) => machine,
        Err(reason) => return Some(reason),
    };
    let identity = work.identity().ok()?;
    chosen.replace(Some((identity, machine)));
    None
}

fn build_claim_conflict_trace_for_dispatch(
    repository: &str,
    host: &str,
    requested_scope: &str,
    holder_label: &str,
    conflict: &kiln_fleet_core::ClaimConflict,
    fence: u64,
    now_ms: u64,
) -> serde_json::Value {
    let (scope, competing_holder) = match conflict {
        kiln_fleet_core::ClaimConflict::Claim { holder, scope, .. } => {
            (scope.as_str(), holder.as_str())
        }
        kiln_fleet_core::ClaimConflict::Attempt { attempt, scope } => {
            (scope.as_str(), attempt.as_str())
        }
        kiln_fleet_core::ClaimConflict::Foreign { author, scope, .. } => {
            (scope.as_str(), author.as_str())
        }
    };
    let effective_scope = if scope.is_empty() {
        requested_scope
    } else {
        scope
    };
    crate::merge_train::build_claim_conflict_failure_trace(
        &crate::merge_train::ClaimConflictTraceInput {
            repository,
            host,
            scope: effective_scope,
            holder: holder_label,
            competing_holder,
            fence,
            orphaned: false,
            at_ms: now_ms,
        },
    )
}

fn emit_attempt_dispatch_failure_trace(
    repository: &str,
    host: &str,
    attempt: &kiln_impl_core::ImplementationAttempt,
    holder_label: &str,
    now_ms: u64,
) {
    let lease_expired_by_ms = now_ms.saturating_sub(attempt.lease_until_ms).max(1);
    let record = crate::merge_train::build_attempt_failure_trace(
        &crate::merge_train::AttemptFailureTraceInput {
            repository,
            host,
            attempt_id: attempt.identity.as_str(),
            work_id: attempt.work_identity.as_str(),
            holder: holder_label,
            lease_expired_by_ms,
            at_ms: now_ms,
        },
    );
    crate::merge_train::emit_failure_trace(&record);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_conflict_trace_emits_bounded_kiln_failure_trace_v1_record() {
        let conflict = kiln_fleet_core::ClaimConflict::Foreign {
            message_id: "<msg-1@swarm.blr.dev>".to_owned(),
            author: "agent@aspen3/session-9".to_owned(),
            scope: "onixresearch/kiln crates/kiln-fleet".to_owned(),
        };
        let trace = build_claim_conflict_trace_for_dispatch(
            "onixresearch/kiln",
            "britton-desktop",
            "onixresearch/kiln crates/kiln-fleet",
            "kiln@britton-desktop/attempt-1",
            &conflict,
            7,
            1_700_000_000_000,
        );
        assert_eq!(
            trace.get("schema").and_then(serde_json::Value::as_str),
            Some(crate::merge_train::FAILURE_TRACE_SCHEMA_V1)
        );
        assert_eq!(
            trace.get("repository").and_then(serde_json::Value::as_str),
            Some("onixresearch/kiln")
        );
        assert_eq!(
            trace.pointer("/events/0/kind/type").and_then(serde_json::Value::as_str),
            Some("claim_conflict_orphan_race")
        );
        assert_eq!(
            trace
                .pointer("/events/0/kind/competing_holder")
                .and_then(serde_json::Value::as_str),
            Some("agent@aspen3/session-9")
        );
        assert_eq!(
            trace.pointer("/events/0/kind/fence").and_then(serde_json::Value::as_u64),
            Some(7)
        );
    }
}
