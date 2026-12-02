//! Work backlog projection and `GET /v1/work` handler.

struct RankedInputs<'a> {
    ledger: &'a kiln_impl_core::WorkLedger,
    attempts_ledger: &'a kiln_impl_core::AttemptLedger,
    now_ms: u64,
    filter: Option<&'a crate::gateway::core::WorkFilter>,
}

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn build_work_payload(
        &self,
        ledger: &kiln_impl_core::WorkLedger,
        attempts_ledger: &kiln_impl_core::AttemptLedger,
        ready_unclaimed: u32,
        now_ms: u64,
    ) -> serde_json::Value {
        self.build_work_payload_filtered(ledger, attempts_ledger, ready_unclaimed, now_ms, None)
    }

    pub(in crate::gateway) fn build_work_payload_filtered(
        &self,
        ledger: &kiln_impl_core::WorkLedger,
        attempts_ledger: &kiln_impl_core::AttemptLedger,
        ready_unclaimed: u32,
        now_ms: u64,
        filter: Option<&crate::gateway::core::WorkFilter>,
    ) -> serde_json::Value {
        let inputs = RankedInputs {
            ledger,
            attempts_ledger,
            now_ms,
            filter,
        };
        let (total_ranked, ranked) = self.project_ranked_work(&inputs);
        let (total_blocked, blocked_rows) = self.project_blocked_work(ledger, filter);
        let is_truncated = total_ranked > crate::gateway::core::MAX_LISTED_WORK
            || total_blocked > crate::gateway::core::MAX_LISTED_WORK;
        serde_json::json!({
            "ready_unclaimed": ready_unclaimed,
            "total_ranked": total_ranked,
            "total_blocked": total_blocked,
            "ranked": ranked,
            "blocked": blocked_rows,
            "truncated": is_truncated,
        })
    }

    pub(in crate::gateway) fn work(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let filter = super::index::parse_work_list_query(request.query.as_deref(), principal)?;
        let mut pool = self.open("GET /v1/work")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let head_rv = implementer
            .fleet_head_rv()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let ledger = implementer
            .work()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let attempts = implementer
            .attempts()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let ready_unclaimed = implementer
            .fleet_ready_work(now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let payload = self.build_work_payload_filtered(
            &ledger,
            &attempts,
            ready_unclaimed,
            now_ms,
            filter.as_ref(),
        );
        let etag = crate::gateway::core::diag::compute_json_etag("rv", head_rv, &payload);
        if request.matches_etag(&etag) {
            return Ok(crate::http::Response::not_modified(etag));
        }
        Ok(crate::http::Response::new(200, payload).with_etag(etag))
    }

    fn resolve_work_owner_tenant(
        &self,
        work_id: &str,
        repository: &str,
        actor: &str,
    ) -> (String, String) {
        let meta = self.work_meta_for(work_id);
        let owner = meta
            .as_ref()
            .map(|item| item.owner.clone())
            .unwrap_or_else(|| actor.to_owned());
        let tenant = meta
            .and_then(|item| item.tenant)
            .unwrap_or_else(|| repository.to_ascii_lowercase());
        (owner, tenant)
    }

    fn collect_tick_deferrals(&self) -> std::collections::BTreeMap<String, String> {
        let mut deferrals: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        if let Ok(guard) = self.last_tick.lock()
            && let Some(tick) = guard.as_ref()
        {
            for item in &tick.deferred {
                if let Some(work_id) = &item.work {
                    deferrals
                        .entry(work_id.clone())
                        .or_insert_with(|| item.reason.clone());
                }
            }
        }
        deferrals
    }

    fn project_ranked_work(&self, inputs: &RankedInputs<'_>) -> (usize, Vec<serde_json::Value>) {
        let ready = inputs.ledger.ranked();
        let attempt_counts = collect_attempt_counts(inputs.attempts_ledger);
        let deferrals = self.collect_tick_deferrals();
        let mut probe = inputs.attempts_ledger.clone();
        let all_ranked: Vec<serde_json::Value> = ready
            .iter()
            .filter_map(|row| {
                self.project_ranked_row(inputs, (&attempt_counts, &deferrals), &mut probe, row)
            })
            .collect();
        let total_ranked = all_ranked.len();
        let ranked = all_ranked
            .into_iter()
            .take(crate::gateway::core::MAX_LISTED_WORK)
            .collect();
        (total_ranked, ranked)
    }

    fn project_ranked_row(
        &self,
        inputs: &RankedInputs<'_>,
        counts: (
            &std::collections::BTreeMap<kiln_types::ContentId, usize>,
            &std::collections::BTreeMap<String, String>,
        ),
        probe: &mut kiln_impl_core::AttemptLedger,
        row: &kiln_impl_core::RankedWork,
    ) -> Option<serde_json::Value> {
        let (attempt_counts, deferrals) = counts;
        let work = inputs.ledger.get(&row.canonical_key)?;
        let (owner, tenant) =
            self.resolve_work_owner_tenant(row.identity.as_str(), &work.repository, &work.actor);
        if let Some(active_filter) = inputs.filter
            && !super::index::work_matches_filter(
                active_filter,
                &work.repository,
                &owner,
                &work.actor,
                &tenant,
            )
        {
            return None;
        }
        let is_interactive = work
            .permitted_effects
            .contains(kiln_impl_core::INTERACTIVE_AGENT_EFFECT);
        let is_exhausted = matches!(
            probe.claim(work, inputs.now_ms, 1),
            Err(ref diag) if diag.code == "implementation_budget_exhausted"
        );
        let attempt_count = attempt_counts.get(&row.canonical_key).copied().unwrap_or(0);
        let dispatch_target = if is_interactive { "fleet" } else { "lattice" };
        let deferral_reason = deferrals
            .get(row.identity.as_str())
            .cloned()
            .or_else(|| is_exhausted.then(|| "attempt budget exhausted".to_owned()))
            .or_else(|| {
                (!is_interactive)
                    .then(|| "work does not permit interactive_agent; left for Lattice".to_owned())
            });
        let source_kind = work.aliases.first().map(|alias| alias.kind.as_str());
        Some(serde_json::json!({
            "identity": row.identity,
            "priority": row.priority,
            "repository": work.repository,
            "title": work.title,
            "requested_outcome": work.requested_outcome,
            "revision": work.revision,
            "permitted_paths": work.permitted_paths,
            "source_kind": source_kind,
            "sources": work.aliases,
            "interactive": is_interactive,
            "exhausted": is_exhausted,
            "attempt_count": attempt_count,
            "budget_attempts": work.budget.attempts,
            "dispatch_target": dispatch_target,
            "deferral_reason": deferral_reason,
            "tenant": tenant,
            "owner": owner,
        }))
    }

    fn project_blocked_work(
        &self,
        ledger: &kiln_impl_core::WorkLedger,
        filter: Option<&crate::gateway::core::WorkFilter>,
    ) -> (usize, Vec<serde_json::Value>) {
        let all_blocked: Vec<_> = ledger
            .current()
            .filter_map(|work| {
                let key = work.canonical_key().ok()?;
                match ledger.eligibility_of(&key)? {
                    kiln_impl_core::Eligibility::Blocked { reasons } => {
                        let identity = work.identity().ok()?;
                        let (owner, tenant) = self.resolve_work_owner_tenant(
                            identity.as_str(),
                            &work.repository,
                            &work.actor,
                        );
                        if let Some(active_filter) = filter
                            && !super::index::work_matches_filter(
                                active_filter,
                                &work.repository,
                                &owner,
                                &work.actor,
                                &tenant,
                            )
                        {
                            return None;
                        }
                        Some((identity, work, reasons, owner, tenant))
                    }
                    kiln_impl_core::Eligibility::Ready => None,
                }
            })
            .collect();
        let total_blocked = all_blocked.len();
        let blocked_rows: Vec<serde_json::Value> = all_blocked
            .into_iter()
            .take(crate::gateway::core::MAX_LISTED_WORK)
            .map(|(identity, work, reasons, owner, tenant)| {
                let source_kind = work.aliases.first().map(|alias| alias.kind.as_str());
                serde_json::json!({
                    "identity": identity,
                    "priority": work.priority,
                    "repository": work.repository,
                    "title": work.title,
                    "requested_outcome": work.requested_outcome,
                    "revision": work.revision,
                    "permitted_paths": work.permitted_paths,
                    "source_kind": source_kind,
                    "sources": work.aliases,
                    "reasons": reasons,
                    "tenant": tenant,
                    "owner": owner,
                })
            })
            .collect();
        (total_blocked, blocked_rows)
    }
}

fn collect_attempt_counts(
    attempts_ledger: &kiln_impl_core::AttemptLedger,
) -> std::collections::BTreeMap<kiln_types::ContentId, usize> {
    let mut attempt_counts: std::collections::BTreeMap<kiln_types::ContentId, usize> =
        std::collections::BTreeMap::new();
    for attempt in attempts_ledger.attempts() {
        *attempt_counts
            .entry(attempt.canonical_key.clone())
            .or_insert(0) += 1;
    }
    attempt_counts
}
