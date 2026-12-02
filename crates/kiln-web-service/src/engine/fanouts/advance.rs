struct PassState {
    now_ms: u64,
    active_write_scopes: Vec<kiln_core::fleet::FleetScope>,
    busy_projects: std::collections::BTreeSet<String>,
}

struct SkipContext<'a> {
    fanout_id: &'a str,
    idx: usize,
    claim_policy: kiln_core::implementation::FanoutClaimPolicy,
    now_ms: u64,
}

enum ChildSlotDecision {
    Stop,
    Skip,
    Admit(Box<kiln_core::implementation::FanoutChild>),
}

impl crate::engine::Engine {
    pub(in crate::engine) fn advance_fanouts(&mut self) -> Result<(), String> {
        if self.state.fanouts.is_empty() {
            return Ok(());
        }
        let mut advance = PassState {
            now_ms: crate::engine::host_time_ms()?,
            active_write_scopes: self.active_mutating_write_scopes(),
            busy_projects: collect_busy_projects(&self.state.runs),
        };
        let mut ordered_ids: Vec<(u64, String)> = self
            .state
            .fanouts
            .values()
            .filter(|item| {
                item.admission == kiln_core::implementation::FanoutAdmissionState::Open
                    && item.pending_count() > 0
            })
            .map(|item| (item.ordinal, item.id.clone()))
            .collect();
        ordered_ids.sort();

        let mut is_changed = false;
        for (_, fanout_id) in ordered_ids {
            if self.advance_single_run(&fanout_id, &mut advance)? {
                is_changed = true;
            }
        }
        if is_changed {
            self.persist()?;
        }
        Ok(())
    }

    fn advance_single_run(
        &mut self,
        fanout_id: &str,
        advance: &mut PassState,
    ) -> Result<bool, String> {
        let Some(snapshot) = self.state.fanouts.get(fanout_id).cloned() else {
            return Ok(false);
        };
        if !snapshot.budget.can_admit() {
            return Ok(mark_budget_exhausted(self, fanout_id, advance.now_ms));
        }
        if snapshot.mode == kiln_core::implementation::FanoutMode::Mutating
            && matches!(self.fleet_claims, super::FleetClaimsSnapshot::Unavailable)
        {
            return Ok(false);
        }
        let live_claims = live_claims_snapshot(&self.fleet_claims);
        let mut is_changed = false;
        for idx in 0..snapshot.children.len() {
            let (decision, is_skipped) =
                self.evaluate_child_slot(&snapshot, idx, &live_claims, advance)?;
            if is_skipped {
                is_changed = true;
            }
            match decision {
                ChildSlotDecision::Stop => break,
                ChildSlotDecision::Skip => {}
                ChildSlotDecision::Admit(child) => {
                    if self.admit_child_slot(&snapshot, idx, *child, advance)? {
                        is_changed = true;
                    }
                }
            }
        }
        if maybe_exhaust_after_pass(self, fanout_id, advance.now_ms) {
            is_changed = true;
        }
        Ok(is_changed)
    }

    fn evaluate_child_slot(
        &mut self,
        snapshot: &kiln_core::implementation::FanOutRun,
        idx: usize,
        live_claims: &[kiln_core::fleet::FleetClaim],
        advance: &PassState,
    ) -> Result<(ChildSlotDecision, bool), String> {
        let Some(fanout) = self.state.fanouts.get(&snapshot.id) else {
            return Ok((ChildSlotDecision::Stop, false));
        };
        if fanout.active_count() >= u32::from(fanout.max_concurrency) || !fanout.budget.can_admit()
        {
            return Ok((ChildSlotDecision::Stop, false));
        }
        let claim_policy = fanout.claim_policy;
        let Some(child) = fanout.children.get(idx).cloned() else {
            return Ok((ChildSlotDecision::Stop, false));
        };
        if child.status != kiln_core::implementation::FanoutChildStatus::Pending {
            return Ok((ChildSlotDecision::Skip, false));
        }
        if snapshot.mode == kiln_core::implementation::FanoutMode::Mutating
            && let Some(scope) = &child.write_scope
        {
            if let Some(conflict) =
                kiln_core::implementation::find_claim_overlap(scope, live_claims, advance.now_ms)
            {
                let is_skipped = maybe_skip_conflicted_child(
                    self,
                    &SkipContext {
                        fanout_id: &snapshot.id,
                        idx,
                        claim_policy,
                        now_ms: advance.now_ms,
                    },
                    &conflict,
                )?;
                return Ok((ChildSlotDecision::Skip, is_skipped));
            }
            let has_active_overlap = advance
                .active_write_scopes
                .iter()
                .any(|active| kiln_core::fleet::overlaps(active, scope));
            if has_active_overlap {
                return Ok((ChildSlotDecision::Skip, false));
            }
        }
        if advance.busy_projects.contains(&child.project_id) {
            return Ok((ChildSlotDecision::Skip, false));
        }
        if self.state.runs.len() >= self.profile.bounds.max_runs {
            return Ok((ChildSlotDecision::Stop, false));
        }
        Ok((ChildSlotDecision::Admit(Box::new(child)), false))
    }

    fn admit_child_slot(
        &mut self,
        snapshot: &kiln_core::implementation::FanOutRun,
        idx: usize,
        child: kiln_core::implementation::FanoutChild,
        advance: &mut PassState,
    ) -> Result<bool, String> {
        let Some(project) = self
            .profile
            .projects
            .iter()
            .find(|item| item.id == child.project_id)
            .cloned()
        else {
            return Ok(false);
        };
        let approval_gate = self
            .runbook_profile
            .as_ref()
            .and_then(|reg| reg.find(&snapshot.runbook_id))
            .map_or(crate::runbooks::ApprovalGate::None, |rb| rb.approval_gate);
        let binding = super::support::build_child_binding(snapshot, &child, approval_gate);
        let run_id = self.enqueue_fanout_child(
            &project,
            &snapshot.id,
            child.index,
            child.source.clone(),
            binding,
        )?;
        let Some(fanout) = self.state.fanouts.get_mut(&snapshot.id) else {
            return Err("fanout disappeared during admission".to_owned());
        };
        fanout
            .admit_child(idx, run_id, advance.now_ms)
            .map_err(|diag| format!("fanout child admission failed: {}", diag.code))?;
        advance.busy_projects.insert(child.project_id);
        if let Some(scope) = child.write_scope {
            advance.active_write_scopes.push(scope);
        }
        Ok(true)
    }

    fn active_mutating_write_scopes(&self) -> Vec<kiln_core::fleet::FleetScope> {
        self.state
            .runs
            .values()
            .filter_map(|run| super::support::extract_active_write_scope(self, run))
            .collect()
    }
}

fn collect_busy_projects(
    runs: &std::collections::BTreeMap<String, crate::engine::model::RunRecord>,
) -> std::collections::BTreeSet<String> {
    runs.values()
        .filter(|run| {
            !run.is_engine_owned_execution() && !run.outcome().is_terminal() && !run.waiting()
        })
        .map(|run| run.project_id.clone())
        .collect()
}

fn live_claims_snapshot(
    snapshot: &super::FleetClaimsSnapshot,
) -> Vec<kiln_core::fleet::FleetClaim> {
    match snapshot {
        super::FleetClaimsSnapshot::Available(claims) => claims.clone(),
        super::FleetClaimsSnapshot::Unconfigured | super::FleetClaimsSnapshot::Unavailable => {
            Vec::new()
        }
    }
}

fn mark_budget_exhausted(engine: &mut crate::engine::Engine, fanout_id: &str, now_ms: u64) -> bool {
    if let Some(fanout) = engine.state.fanouts.get_mut(fanout_id) {
        fanout.exhaust_budget(now_ms);
        return true;
    }
    false
}

fn maybe_exhaust_after_pass(
    engine: &mut crate::engine::Engine,
    fanout_id: &str,
    now_ms: u64,
) -> bool {
    if let Some(fanout) = engine.state.fanouts.get_mut(fanout_id)
        && fanout.pending_count() > 0
        && !fanout.budget.can_admit()
    {
        fanout.exhaust_budget(now_ms);
        return true;
    }
    false
}

fn maybe_skip_conflicted_child(
    engine: &mut crate::engine::Engine,
    ctx: &SkipContext<'_>,
    conflict: &kiln_core::fleet::ClaimConflict,
) -> Result<bool, String> {
    if ctx.claim_policy != kiln_core::implementation::FanoutClaimPolicy::Skip {
        return Ok(false);
    }
    let Some(fanout) = engine.state.fanouts.get_mut(ctx.fanout_id) else {
        return Ok(false);
    };
    let reason = format!("fleet_claim_conflict:{}", super::conflict_scope(conflict));
    fanout
        .skip_child(ctx.idx, &reason, ctx.now_ms)
        .map_err(|diag| format!("fanout skip failed: {}", diag.code))?;
    Ok(true)
}
