//! Work backlog projection and `GET /v1/work` handler.

struct RankedInputs<'a> {
    ledger: &'a kiln_impl_core::WorkLedger,
    attempts_ledger: &'a kiln_impl_core::AttemptLedger,
    now_ms: u64,
    filter: Option<&'a crate::gateway::core::WorkFilter>,
}

struct RankedEndpointScan {
    total_matched: usize,
    actionable_total: usize,
    deferred_ranked_total: usize,
    rows: Vec<serde_json::Value>,
}

impl crate::gateway::core::Service {
    #[cfg(test)]
    pub(in crate::gateway) fn build_work_payload(
        &self,
        ledger: &kiln_impl_core::WorkLedger,
        attempts_ledger: &kiln_impl_core::AttemptLedger,
        ready_unclaimed: u32,
        now_ms: u64,
    ) -> serde_json::Value {
        self.build_work_payload_with_options(
            ledger,
            attempts_ledger,
            ready_unclaimed,
            now_ms,
            None,
            crate::gateway::core::WorkPayloadOptions::default(),
        )
    }

    pub(in crate::gateway) fn build_work_payload_with_options(
        &self,
        ledger: &kiln_impl_core::WorkLedger,
        attempts_ledger: &kiln_impl_core::AttemptLedger,
        ready_unclaimed: u32,
        now_ms: u64,
        filter: Option<&crate::gateway::core::WorkFilter>,
        options: crate::gateway::core::WorkPayloadOptions,
    ) -> serde_json::Value {
        let inputs = RankedInputs {
            ledger,
            attempts_ledger,
            now_ms,
            filter,
        };
        let effective_limit = if options.slim {
            options.limit.unwrap_or(0)
        } else {
            options.limit.unwrap_or(crate::gateway::core::MAX_LISTED_WORK)
        }
        .min(crate::gateway::core::MAX_LISTED_WORK);

        if options.cursor.is_some() || (options.include_cursor && options.limit.is_some()) {
            return self.build_paginated_work_payload(
                &inputs,
                ready_unclaimed,
                options.cursor.unwrap_or(0),
                effective_limit,
            );
        }

        let (total_ranked, ranked) =
            self.project_ranked_work(&inputs, 0, effective_limit, options.slim);
        let (total_blocked, blocked_rows) =
            self.project_blocked_work(ledger, filter, 0, effective_limit, options.slim);
        let work_total = total_ranked.saturating_add(total_blocked);
        let is_truncated = total_ranked > effective_limit || total_blocked > effective_limit;

        if options.slim && options.limit.is_none() {
            return serde_json::json!({
                "ready_unclaimed": ready_unclaimed,
                "total_ranked": total_ranked,
                "total_blocked": total_blocked,
                "work_total": work_total,
                "truncated": total_ranked > 0 || total_blocked > 0,
                "slim": true,
            });
        }
        let mut payload = serde_json::json!({
            "ready_unclaimed": ready_unclaimed,
            "total_ranked": total_ranked,
            "total_blocked": total_blocked,
            "work_total": work_total,
            "ranked": ranked,
            "blocked": blocked_rows,
            "truncated": is_truncated,
        });
        if options.slim
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("slim".to_owned(), serde_json::Value::Bool(true));
        }
        payload
    }

    fn build_paginated_work_payload(
        &self,
        inputs: &RankedInputs<'_>,
        ready_unclaimed: u32,
        cursor: usize,
        limit: usize,
    ) -> serde_json::Value {
        let total_ranked = self.count_matching_ranked(inputs);
        let total_blocked = self.count_matching_blocked(inputs.ledger, inputs.filter);
        let work_total = total_ranked.saturating_add(total_blocked);
        let offset = cursor.min(work_total);
        let end = offset.saturating_add(limit).min(work_total);

        let ranked_skip = offset.min(total_ranked);
        let ranked_end = end.min(total_ranked);
        let ranked_take = ranked_end.saturating_sub(ranked_skip);

        let blocked_skip = offset.saturating_sub(total_ranked);
        let blocked_end = end.saturating_sub(total_ranked).min(total_blocked);
        let blocked_take = blocked_end.saturating_sub(blocked_skip);

        let (_, ranked) = self.project_ranked_work(inputs, ranked_skip, ranked_take, false);
        let (_, blocked_rows) =
            self.project_blocked_work(inputs.ledger, inputs.filter, blocked_skip, blocked_take, false);
        let next_cursor = (end < work_total).then(|| end.to_string());
        let is_truncated = offset > 0 || end < work_total;

        serde_json::json!({
            "ready_unclaimed": ready_unclaimed,
            "total_ranked": total_ranked,
            "total_blocked": total_blocked,
            "work_total": work_total,
            "ranked": ranked,
            "blocked": blocked_rows,
            "truncated": is_truncated,
            "next_cursor": next_cursor,
        })
    }

    pub(in crate::gateway) fn work(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed = super::index::parse_work_endpoint_query(request.query.as_deref(), principal)?;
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
        let inputs = RankedInputs {
            ledger: &ledger,
            attempts_ledger: &attempts,
            now_ms,
            filter: parsed.base.filter.as_ref(),
        };
        let payload = self.build_work_endpoint_payload(&inputs, ready_unclaimed, &parsed);
        let etag = crate::gateway::core::diag::compute_json_etag("rv", head_rv, &payload);
        if request.matches_etag(&etag) {
            return Ok(crate::http::Response::not_modified(etag));
        }
        Ok(crate::http::Response::new(200, payload).with_etag(etag))
    }

    fn build_work_endpoint_payload(
        &self,
        inputs: &RankedInputs<'_>,
        ready_unclaimed: u32,
        query: &super::index::WorkEndpointQuery,
    ) -> serde_json::Value {
        let is_paginated =
            query.base.limit.is_some() || query.offset.is_some() || query.base.cursor.is_some();
        let offset = query.offset.or(query.base.cursor).unwrap_or(0);
        let effective_limit = if is_paginated {
            query
                .base
                .limit
                .unwrap_or(super::index::MAX_WORK_PAGE_LIMIT)
        } else {
            crate::gateway::core::MAX_LISTED_WORK
        };

        let ranked_scan = self.scan_ranked_endpoint_rows(
            inputs,
            query.actionable_only,
            query.compact,
            if is_paginated { offset } else { 0 },
            effective_limit,
        );
        let total_ranked = ranked_scan.total_matched;
        let blocked_all_count = self.count_matching_blocked(inputs.ledger, inputs.filter);
        let (total_blocked, blocked_rows) = if query.actionable_only {
            (0, Vec::new())
        } else if is_paginated {
            let blocked_skip = offset.saturating_sub(total_ranked);
            let remaining = effective_limit.saturating_sub(ranked_scan.rows.len());
            self.project_blocked_work_compact(
                inputs.ledger,
                inputs.filter,
                blocked_skip,
                remaining,
                query.compact,
            )
        } else {
            self.project_blocked_work_compact(
                inputs.ledger,
                inputs.filter,
                0,
                effective_limit,
                query.compact,
            )
        };

        let work_total = total_ranked.saturating_add(total_blocked);
        let returned = ranked_scan.rows.len().saturating_add(blocked_rows.len());
        let actionable_total = ranked_scan.actionable_total;
        let deferred_total = ranked_scan
            .deferred_ranked_total
            .saturating_add(blocked_all_count);
        let queue_total = actionable_total.saturating_add(deferred_total);

        if is_paginated {
            let clamped_offset = offset.min(work_total);
            let end = clamped_offset.saturating_add(returned).min(work_total);
            let has_more = end < work_total;
            let next_cursor = has_more.then(|| end.to_string());
            let is_truncated = clamped_offset > 0 || has_more;
            return serde_json::json!({
                "ready_unclaimed": ready_unclaimed,
                "total_ranked": total_ranked,
                "total_blocked": total_blocked,
                "work_total": work_total,
                "total_matched": work_total,
                "returned": returned,
                "has_more": has_more,
                "actionable_total": actionable_total,
                "deferred_total": deferred_total,
                "queue_total": queue_total,
                "ranked": ranked_scan.rows,
                "blocked": blocked_rows,
                "truncated": is_truncated,
                "next_cursor": next_cursor,
            });
        }

        let is_truncated = total_ranked > effective_limit || total_blocked > effective_limit;
        serde_json::json!({
            "ready_unclaimed": ready_unclaimed,
            "total_ranked": total_ranked,
            "total_blocked": total_blocked,
            "work_total": work_total,
            "total_matched": work_total,
            "returned": returned,
            "has_more": is_truncated,
            "actionable_total": actionable_total,
            "deferred_total": deferred_total,
            "queue_total": queue_total,
            "ranked": ranked_scan.rows,
            "blocked": blocked_rows,
            "truncated": is_truncated,
        })
    }

    fn scan_ranked_endpoint_rows(
        &self,
        inputs: &RankedInputs<'_>,
        actionable_only: bool,
        compact: bool,
        skip: usize,
        limit: usize,
    ) -> RankedEndpointScan {
        let ready = inputs.ledger.ranked();
        let attempt_counts = collect_attempt_counts(inputs.attempts_ledger);
        let deferrals = self.collect_tick_deferrals();
        let mut probe = inputs.attempts_ledger.clone();
        let mut total_matched = 0_usize;
        let mut actionable_total = 0_usize;
        let mut deferred_ranked_total = 0_usize;
        let mut rows = Vec::with_capacity(limit.min(ready.len()));

        for row in ready {
            let Some(work) = inputs.ledger.get(&row.canonical_key) else {
                continue;
            };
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
                continue;
            }
            let is_interactive = work
                .permitted_effects
                .contains(kiln_impl_core::INTERACTIVE_AGENT_EFFECT);
            let is_exhausted = matches!(
                probe.claim(work, inputs.now_ms, 1),
                Err(ref diag) if diag.code == "implementation_budget_exhausted"
            );
            let attempt_count = attempt_counts.get(&row.canonical_key).copied().unwrap_or(0);
            let deferral_reason = deferrals
                .get(row.identity.as_str())
                .cloned()
                .or_else(|| is_exhausted.then(|| "attempt budget exhausted".to_owned()))
                .or_else(|| {
                    (!is_interactive).then(|| {
                        "work does not permit interactive_agent; left for Lattice".to_owned()
                    })
                });
            let is_actionable = deferral_reason.is_none()
                && !is_exhausted
                && !work.permitted_paths.is_empty();
            if is_actionable {
                actionable_total = actionable_total.saturating_add(1);
            } else {
                deferred_ranked_total = deferred_ranked_total.saturating_add(1);
            }
            if actionable_only && !is_actionable {
                continue;
            }
            let idx = total_matched;
            total_matched = total_matched.saturating_add(1);
            if idx >= skip && rows.len() < limit {
                if compact {
                    rows.push(serde_json::json!({
                        "identity": row.identity,
                        "repository": work.repository,
                        "title": work.title,
                        "priority": row.priority,
                        "permitted_paths": work.permitted_paths,
                        "attempt_count": attempt_count,
                        "exhausted": is_exhausted,
                        "deferral_reason": deferral_reason,
                    }));
                } else {
                    let dispatch_target = if is_interactive { "fleet" } else { "lattice" };
                    let source_kind = work.aliases.first().map(|alias| alias.kind.as_str());
                    rows.push(serde_json::json!({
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
                    }));
                }
            }
        }

        RankedEndpointScan {
            total_matched,
            actionable_total,
            deferred_ranked_total,
            rows,
        }
    }

    fn project_blocked_work_compact(
        &self,
        ledger: &kiln_impl_core::WorkLedger,
        filter: Option<&crate::gateway::core::WorkFilter>,
        skip: usize,
        limit: usize,
        compact: bool,
    ) -> (usize, Vec<serde_json::Value>) {
        if !compact {
            return self.project_blocked_work(ledger, filter, skip, limit, false);
        }
        let mut total_blocked = 0_usize;
        let mut blocked_rows = Vec::with_capacity(limit.min(32));
        for work in ledger.current() {
            let Some(key) = work.canonical_key().ok() else {
                continue;
            };
            let Some(kiln_impl_core::Eligibility::Blocked { reasons }) = ledger.eligibility_of(&key)
            else {
                continue;
            };
            let Some(identity) = work.identity().ok() else {
                continue;
            };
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
                continue;
            }
            let current_idx = total_blocked;
            total_blocked = total_blocked.saturating_add(1);
            if current_idx >= skip && blocked_rows.len() < limit {
                blocked_rows.push(serde_json::json!({
                    "identity": identity,
                    "repository": work.repository,
                    "title": work.title,
                    "priority": work.priority,
                    "permitted_paths": work.permitted_paths,
                    "reasons": reasons,
                }));
            }
        }
        (total_blocked, blocked_rows)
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
        if let Ok(guard) = self.last_tick.read()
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

    fn count_matching_ranked(&self, inputs: &RankedInputs<'_>) -> usize {
        inputs
            .ledger
            .ranked()
            .iter()
            .filter(|row| {
                let Some(work) = inputs.ledger.get(&row.canonical_key) else {
                    return false;
                };
                let (owner, tenant) = self.resolve_work_owner_tenant(
                    row.identity.as_str(),
                    &work.repository,
                    &work.actor,
                );
                inputs.filter.is_none_or(|active_filter| {
                    super::index::work_matches_filter(
                        active_filter,
                        &work.repository,
                        &owner,
                        &work.actor,
                        &tenant,
                    )
                })
            })
            .count()
    }

    fn count_matching_blocked(
        &self,
        ledger: &kiln_impl_core::WorkLedger,
        filter: Option<&crate::gateway::core::WorkFilter>,
    ) -> usize {
        ledger
            .current()
            .filter(|work| {
                let Some(key) = work.canonical_key().ok() else {
                    return false;
                };
                if !matches!(
                    ledger.eligibility_of(&key),
                    Some(kiln_impl_core::Eligibility::Blocked { .. })
                ) {
                    return false;
                }
                let Some(identity) = work.identity().ok() else {
                    return false;
                };
                let (owner, tenant) = self.resolve_work_owner_tenant(
                    identity.as_str(),
                    &work.repository,
                    &work.actor,
                );
                filter.is_none_or(|active_filter| {
                    super::index::work_matches_filter(
                        active_filter,
                        &work.repository,
                        &owner,
                        &work.actor,
                        &tenant,
                    )
                })
            })
            .count()
    }

    fn project_ranked_work(
        &self,
        inputs: &RankedInputs<'_>,
        skip: usize,
        limit: usize,
        slim: bool,
    ) -> (usize, Vec<serde_json::Value>) {
        let ready = inputs.ledger.ranked();
        let attempt_counts = collect_attempt_counts(inputs.attempts_ledger);
        let deferrals = self.collect_tick_deferrals();
        let mut probe = inputs.attempts_ledger.clone();
        let mut total_ranked = 0_usize;
        let mut ranked = Vec::with_capacity(limit.min(ready.len()));
        for row in ready {
            let should_emit = total_ranked >= skip && ranked.len() < limit;
            let Some(projected) = self.project_ranked_row(
                inputs,
                (&attempt_counts, &deferrals),
                &mut probe,
                &row,
                slim,
                should_emit,
            ) else {
                continue;
            };
            total_ranked = total_ranked.saturating_add(1);
            if let Some(item) = projected {
                ranked.push(item);
            }
        }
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
        slim: bool,
        include_row: bool,
    ) -> Option<Option<serde_json::Value>> {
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
        if !include_row {
            return Some(None);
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
        if slim {
            return Some(Some(serde_json::json!({
                "identity": row.identity,
                "priority": row.priority,
                "repository": work.repository,
                "title": work.title,
                "dispatch_target": dispatch_target,
                "exhausted": is_exhausted,
                "attempt_count": attempt_count,
            })));
        }
        let deferral_reason = deferrals
            .get(row.identity.as_str())
            .cloned()
            .or_else(|| is_exhausted.then(|| "attempt budget exhausted".to_owned()))
            .or_else(|| {
                (!is_interactive)
                    .then(|| "work does not permit interactive_agent; left for Lattice".to_owned())
            });
        let source_kind = work.aliases.first().map(|alias| alias.kind.as_str());
        Some(Some(serde_json::json!({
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
        })))
    }

    fn project_blocked_work(
        &self,
        ledger: &kiln_impl_core::WorkLedger,
        filter: Option<&crate::gateway::core::WorkFilter>,
        skip: usize,
        limit: usize,
        slim: bool,
    ) -> (usize, Vec<serde_json::Value>) {
        let mut total_blocked = 0_usize;
        let mut blocked_rows = Vec::with_capacity(limit.min(32));
        for work in ledger.current() {
            let Some(key) = work.canonical_key().ok() else {
                continue;
            };
            let Some(kiln_impl_core::Eligibility::Blocked { reasons }) = ledger.eligibility_of(&key)
            else {
                continue;
            };
            let Some(identity) = work.identity().ok() else {
                continue;
            };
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
                continue;
            }
            let current_idx = total_blocked;
            total_blocked = total_blocked.saturating_add(1);
            if current_idx >= skip && blocked_rows.len() < limit {
                if slim {
                    blocked_rows.push(serde_json::json!({
                        "identity": identity,
                        "priority": work.priority,
                        "repository": work.repository,
                        "title": work.title,
                        "reasons": reasons,
                    }));
                } else {
                    let source_kind = work.aliases.first().map(|alias| alias.kind.as_str());
                    blocked_rows.push(serde_json::json!({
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
                    }));
                }
            }
        }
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

#[cfg(test)]
mod tests {
    fn content(ch: char) -> Result<kiln_types::ContentId, String> {
        kiln_types::ContentId::from_blake3_hex(ch.to_string().repeat(64))
            .map_err(|err| err.message)
    }

    fn work_item(
        title: &str,
        priority: u8,
        dependency: Option<kiln_types::ContentId>,
        seed: char,
    ) -> Result<kiln_impl_core::ImplementationWork, String> {
        Ok(kiln_impl_core::ImplementationWork {
            schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
            revision: 1,
            actor: "operator".to_owned(),
            repository: "onix/kiln".to_owned(),
            project: "kiln".to_owned(),
            base: Some(
                kiln_types::ExternalRef::new("git", "commit", &"a".repeat(40))
                    .map_err(|err| err.message)?,
            ),
            title: title.to_owned(),
            requested_outcome: format!("{title} outcome"),
            acceptance: vec![kiln_impl_core::AcceptanceObligation {
                id: "case".to_owned(),
                statement: format!("{title} passes"),
            }],
            dependencies: dependency.into_iter().collect(),
            permitted_paths: vec!["crates/kiln-fleet".to_owned()],
            permitted_effects: std::collections::BTreeSet::from([
                kiln_impl_core::INTERACTIVE_AGENT_EFFECT.to_owned(),
            ]),
            verification_profile: content('b')?,
            budget: kiln_impl_core::WorkBudget {
                attempts: 2,
                minutes_per_attempt: 15,
            },
            terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
            priority,
            aliases: vec![kiln_impl_core::SourceRef {
                kind: kiln_impl_core::WorkSourceKind::CairnTask,
                source: kiln_types::ExternalRef::new("cairn", "task", title)
                    .map_err(|err| err.message)?,
                native_id: title.to_owned(),
                version: content(seed)?,
            }],
        })
    }

    fn work_item_for_repo(
        repository: &str,
        title: &str,
        priority: u8,
        dependency: Option<kiln_types::ContentId>,
        permitted_paths: Vec<String>,
        interactive: bool,
        seed: char,
    ) -> Result<kiln_impl_core::ImplementationWork, String> {
        let mut effects = std::collections::BTreeSet::new();
        if interactive {
            effects.insert(kiln_impl_core::INTERACTIVE_AGENT_EFFECT.to_owned());
        } else {
            effects.insert("lattice_only".to_owned());
        }
        Ok(kiln_impl_core::ImplementationWork {
            schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
            revision: 1,
            actor: "operator".to_owned(),
            repository: repository.to_owned(),
            project: "kiln".to_owned(),
            base: Some(
                kiln_types::ExternalRef::new("git", "commit", &"a".repeat(40))
                    .map_err(|err| err.message)?,
            ),
            title: title.to_owned(),
            requested_outcome: format!("{title} detailed outcome {}", "x".repeat(256)),
            acceptance: vec![kiln_impl_core::AcceptanceObligation {
                id: "case".to_owned(),
                statement: format!("{title} passes"),
            }],
            dependencies: dependency.into_iter().collect(),
            permitted_paths,
            permitted_effects: effects,
            verification_profile: content('b')?,
            budget: kiln_impl_core::WorkBudget {
                attempts: 1,
                minutes_per_attempt: 15,
            },
            terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
            priority,
            aliases: vec![kiln_impl_core::SourceRef {
                kind: kiln_impl_core::WorkSourceKind::CairnTask,
                source: kiln_types::ExternalRef::new("cairn", "task", title)
                    .map_err(|err| err.message)?,
                native_id: title.to_owned(),
                version: content(seed)?,
            }],
        })
    }

    fn test_service_with_repos(
        root: &std::path::Path,
        repos: &[&str],
    ) -> Result<crate::gateway::core::Service, String> {
        let enrollment = kiln_impl_core::Enrollment {
            repositories: repos.iter().map(|r| (*r).to_owned()).collect(),
            actors: std::collections::BTreeSet::from(["operator".to_owned()]),
        };
        let enrollment_path = root.join("enrollment.json");
        std::fs::write(
            &enrollment_path,
            serde_json::to_vec(&enrollment).map_err(|err| err.to_string())?,
        )
        .map_err(|err| err.to_string())?;
        let doc = serde_json::json!({
            "schema": "kiln.fleet.v1",
            "machine": "britton-desktop",
            "listen": ["127.0.0.1:8095"],
            "peers": {},
            "operators": ["britton-desktop"],
            "tailscale": root.join("tailscale"),
            "implementer": {
                "database": root.join("implementer.sqlite"),
                "enrollment": enrollment_path,
            },
            "inventory": root.join("inventory.json"),
            "swarm": null,
            "capture": null,
            "policy": {},
            "dispatch": { "enabled": false, "kinds": [] },
            "authority_operator": "britton-desktop",
        });
        let config = crate::config::FleetConfig::from_json(
            &serde_json::to_vec(&doc).map_err(|err| err.to_string())?,
        )?;
        crate::gateway::core::Service::new(config)
    }

    fn test_service(root: &std::path::Path) -> Result<crate::gateway::core::Service, String> {
        test_service_with_repos(root, &["onix/kiln"])
    }

    #[test]
    // r[verify kiln.storage.snapshot_slim_pagination]
    fn work_cursor_pagination_walks_ranked_and_blocked_across_pages() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let service = test_service(dir.path())?;
        {
            let mut store = service.store.open_coordinator()?;
            for (title, priority, seed) in [("r-1", 30, '1'), ("r-2", 20, '2'), ("r-3", 10, '3')] {
                store.admit(&work_item(title, priority, None, seed)?, None)?;
            }
            for (title, priority, seed) in [("b-1", 15, '4'), ("b-2", 5, '5')] {
                store.admit(&work_item(title, priority, Some(content('d')?), seed)?, None)?;
            }
        }

        let mut cursor: Option<String> = None;
        let mut collected_ranked = Vec::new();
        let mut collected_blocked = Vec::new();
        let mut pages = 0_usize;
        let mut prev_etag: Option<String> = None;

        loop {
            pages = pages.saturating_add(1);
            let query = match &cursor {
                Some(c) => format!("limit=2&cursor={c}"),
                None => "limit=2".to_owned(),
            };
            let resp = service.route(
                "britton-desktop",
                &crate::http::Request::new("GET".into(), "/v1/work".into(), Some(query), Vec::new()),
                5_000,
            );
            assert_eq!(resp.status, 200, "{}", resp.body);
            assert_eq!(resp.body.get("work_total"), Some(&serde_json::json!(5)));
            assert_eq!(resp.body.get("total_matched"), Some(&serde_json::json!(5)));
            if let Some(prev) = &prev_etag {
                assert_ne!(resp.etag.as_deref(), Some(prev.as_str()));
            }
            prev_etag = resp.etag.clone();

            if let Some(arr) = resp.body.get("ranked").and_then(serde_json::Value::as_array) {
                for item in arr {
                    if let Some(title) = item.get("title").and_then(serde_json::Value::as_str) {
                        collected_ranked.push(title.to_owned());
                    }
                }
            }
            if let Some(arr) = resp.body.get("blocked").and_then(serde_json::Value::as_array) {
                for item in arr {
                    if let Some(title) = item.get("title").and_then(serde_json::Value::as_str) {
                        collected_blocked.push(title.to_owned());
                    }
                }
            }
            match resp.body.get("next_cursor").and_then(serde_json::Value::as_str) {
                Some(next) => cursor = Some(next.to_owned()),
                None => break,
            }
        }

        assert_eq!(pages, 3);
        assert_eq!(collected_ranked, vec!["r-1", "r-2", "r-3"]);
        assert_eq!(collected_blocked.len(), 2);
        Ok(())
    }

    #[test]
    fn work_filters_actionable_repo_compact_and_offset_pagination() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let service = test_service_with_repos(dir.path(), &["onix/kiln", "onix/other"])?;
        {
            let mut store = service.store.open_coordinator()?;
            // 3 actionable items in onix/kiln
            for (title, priority, seed) in [("a-1", 40, '1'), ("a-2", 30, '2'), ("a-3", 20, '3')] {
                store.admit(
                    &work_item_for_repo(
                        "onix/kiln",
                        title,
                        priority,
                        None,
                        vec!["crates/kiln-fleet".to_owned()],
                        true,
                        seed,
                    )?,
                    None,
                )?;
            }
            // Empty permitted_paths -> excluded by actionable_only
            store.admit(
                &work_item_for_repo("onix/kiln", "no-paths", 35, None, Vec::new(), true, '4')?,
                None,
            )?;
            // Non-interactive (Lattice) -> deferral_reason non-null -> excluded by actionable_only
            store.admit(
                &work_item_for_repo(
                    "onix/kiln",
                    "lattice-only",
                    25,
                    None,
                    vec!["crates/kiln-fleet".to_owned()],
                    false,
                    '5',
                )?,
                None,
            )?;
            // Exhausted item -> excluded by actionable_only
            let exhausted_work = work_item_for_repo(
                "onix/kiln",
                "exhausted-item",
                50,
                None,
                vec!["crates/kiln-fleet".to_owned()],
                true,
                '6',
            )?;
            store.admit(&exhausted_work, None)?;
            let _ = store.claim_next(1_000, 1)?;
            // Blocked item -> excluded by actionable_only
            store.admit(
                &work_item_for_repo(
                    "onix/kiln",
                    "blocked-item",
                    15,
                    Some(content('d')?),
                    vec!["crates/kiln-fleet".to_owned()],
                    true,
                    '7',
                )?,
                None,
            )?;
            // Different repo actionable item
            store.admit(
                &work_item_for_repo(
                    "onix/other",
                    "other-repo-item",
                    45,
                    None,
                    vec!["crates/other".to_owned()],
                    true,
                    '8',
                )?,
                None,
            )?;
        }

        // Full unfiltered response stays backwards-compatible.
        let full = service.route(
            "britton-desktop",
            &crate::http::Request::new("GET".into(), "/v1/work".into(), None, Vec::new()),
            5_000,
        );
        assert_eq!(full.status, 200, "{}", full.body);
        assert_eq!(full.body.get("total_matched"), Some(&serde_json::json!(8)));
        assert_eq!(full.body.get("returned"), Some(&serde_json::json!(8)));
        assert_eq!(full.body.get("has_more"), Some(&serde_json::json!(false)));
        assert!(full.body.pointer("/ranked/0/requested_outcome").is_some());
        assert!(full.body.pointer("/ranked/0/sources").is_some());

        // Repo filter isolates onix/other.
        let other_repo = service.route(
            "britton-desktop",
            &crate::http::Request::new(
                "GET".into(),
                "/v1/work".into(),
                Some("repo=onix%2Fother".to_owned()),
                Vec::new(),
            ),
            5_000,
        );
        assert_eq!(other_repo.status, 200, "{}", other_repo.body);
        assert_eq!(
            other_repo.body.get("total_matched"),
            Some(&serde_json::json!(1))
        );
        assert_eq!(
            other_repo.body.pointer("/ranked/0/title"),
            Some(&serde_json::json!("other-repo-item"))
        );

        // actionable_only=true + compact=true + limit=2 + offset=1 on onix/kiln
        let filtered = service.route(
            "britton-desktop",
            &crate::http::Request::new(
                "GET".into(),
                "/v1/work".into(),
                Some(
                    "repo=onix/kiln&actionable_only=true&compact=true&limit=2&offset=1".to_owned(),
                ),
                Vec::new(),
            ),
            5_000,
        );
        assert_eq!(filtered.status, 200, "{}", filtered.body);
        assert_eq!(
            filtered.body.get("total_matched"),
            Some(&serde_json::json!(3))
        );
        assert_eq!(filtered.body.get("returned"), Some(&serde_json::json!(2)));
        assert_eq!(
            filtered.body.get("has_more"),
            Some(&serde_json::json!(false))
        );
        assert_eq!(
            filtered.body.get("actionable_total"),
            Some(&serde_json::json!(3))
        );
        assert_eq!(
            filtered.body.get("deferred_total"),
            Some(&serde_json::json!(4))
        );
        assert_eq!(
            filtered.body.get("queue_total"),
            Some(&serde_json::json!(7))
        );
        assert_eq!(
            filtered.body.pointer("/ranked/0/title"),
            Some(&serde_json::json!("a-2"))
        );
        assert_eq!(
            filtered.body.pointer("/ranked/1/title"),
            Some(&serde_json::json!("a-3"))
        );
        assert_eq!(
            filtered
                .body
                .get("blocked")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(0)
        );

        // Compact omits verbose requested_outcome and sources and keeps the 8 concise fields.
        let compact_row = filtered
            .body
            .pointer("/ranked/0")
            .and_then(serde_json::Value::as_object)
            .ok_or("missing compact ranked row")?;
        assert!(!compact_row.contains_key("requested_outcome"));
        assert!(!compact_row.contains_key("sources"));
        for required_key in [
            "identity",
            "repository",
            "title",
            "priority",
            "permitted_paths",
            "attempt_count",
            "exhausted",
            "deferral_reason",
        ] {
            assert!(
                compact_row.contains_key(required_key),
                "compact row missing `{required_key}`"
            );
        }

        // Compact payload is strictly smaller than full payload for the same unfiltered queue.
        let compact_all = service.route(
            "britton-desktop",
            &crate::http::Request::new(
                "GET".into(),
                "/v1/work".into(),
                Some("compact=true".to_owned()),
                Vec::new(),
            ),
            5_000,
        );
        assert_eq!(compact_all.status, 200);
        assert!(compact_all.body.to_string().len() < full.body.to_string().len());

        // Page 1 with limit=2&offset=0 reports has_more=true; offset past end returns empty.
        let page1 = service.route(
            "britton-desktop",
            &crate::http::Request::new(
                "GET".into(),
                "/v1/work".into(),
                Some("repo=onix/kiln&actionable_only=true&limit=2&offset=0".to_owned()),
                Vec::new(),
            ),
            5_000,
        );
        assert_eq!(page1.status, 200);
        assert_eq!(page1.body.get("returned"), Some(&serde_json::json!(2)));
        assert_eq!(page1.body.get("has_more"), Some(&serde_json::json!(true)));

        let past_end = service.route(
            "britton-desktop",
            &crate::http::Request::new(
                "GET".into(),
                "/v1/work".into(),
                Some("repo=onix/kiln&actionable_only=true&limit=10&offset=99".to_owned()),
                Vec::new(),
            ),
            5_000,
        );
        assert_eq!(past_end.status, 200);
        assert_eq!(
            past_end.body.get("total_matched"),
            Some(&serde_json::json!(3))
        );
        assert_eq!(past_end.body.get("returned"), Some(&serde_json::json!(0)));
        assert_eq!(
            past_end.body.get("has_more"),
            Some(&serde_json::json!(false))
        );
        Ok(())
    }

    #[test]
    fn work_query_fails_closed_on_invalid_params() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let service = test_service(dir.path())?;
        for bad_query in [
            "limit=0",
            "limit=201",
            "limit=abc",
            "limit=-5",
            "offset=-1",
            "offset=abc",
            "actionable_only=yes",
            "actionable_only=1",
            "compact=nope",
            "compact=0",
            "offset=0&cursor=0",
            "compact=true&compact=false",
            "actionable_only=true&actionable_only=true",
            "limit=10&limit=20",
            "offset=1&offset=2",
            "bogus=1",
        ] {
            let resp = service.route(
                "britton-desktop",
                &crate::http::Request::new(
                    "GET".into(),
                    "/v1/work".into(),
                    Some(bad_query.to_owned()),
                    Vec::new(),
                ),
                5_000,
            );
            assert_eq!(
                resp.status, 400,
                "expected 400 for query `{bad_query}`, got {}: {}",
                resp.status, resp.body
            );
        }
        Ok(())
    }
}
