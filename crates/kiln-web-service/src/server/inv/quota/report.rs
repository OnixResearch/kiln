//! Fair-admission projection assembly and GET endpoint.

const ADMISSION_SCHEMA: &str = "kiln.implementation-admission.v1";

fn project_policy(
    policy: &kiln_core::fair_admission::AdmissionPolicy,
) -> Result<super::store::AdmissionPolicyView, &'static str> {
    let policy_id = policy
        .identity()
        .map_err(|_| "admission_ledger_malformed")?;
    let (strategy, strategy_weights) = match &policy.strategy {
        kiln_core::operations::FairnessStrategy::DominantShare => ("dominant_share", None),
        kiln_core::operations::FairnessStrategy::WeightedScalar { weights } => (
            "weighted_scalar",
            Some(
                weights
                    .iter()
                    .map(|(k, v)| (k.as_str().to_owned(), *v))
                    .collect(),
            ),
        ),
    };
    Ok(super::store::AdmissionPolicyView {
        identity: policy_id.as_str().to_owned(),
        version: policy.version,
        accounting_basis: policy.accounting_basis.as_str().to_owned(),
        strategy,
        strategy_weights,
        bounds: serde_json::json!({
            "max_items": policy.max_items,
            "max_bytes": policy.max_bytes,
            "max_wait_ms": policy.max_wait_ms,
            "max_observation_age_ms": policy.max_observation_age_ms,
            "max_retry_after_ms": policy.max_retry_after_ms,
            "max_children": policy.max_children,
            "max_active": policy.max_active,
        }),
        shares: policy
            .shares
            .iter()
            .map(|(k, v)| (k.as_str().to_owned(), *v))
            .collect(),
        group_limits: policy.group_limits.clone(),
        serving: policy.serving.clone(),
    })
}

fn project_accounts(
    ledger: &kiln_core::fair_admission::AdmissionLedger,
    totals: &super::rollup::ReservationTotals,
) -> (Vec<super::store::AdmissionAccountView>, bool) {
    let mut accounts = Vec::with_capacity(
        ledger
            .accounts
            .len()
            .min(super::store::MAX_ADMISSION_ACCOUNTS),
    );
    let mut is_truncated = false;
    for (id, acc) in &ledger.accounts {
        if accounts.len() >= super::store::MAX_ADMISSION_ACCOUNTS {
            is_truncated = true;
            break;
        }
        let (depth, root) = super::store::account_depth_and_root(ledger, id);
        accounts.push(super::store::AdmissionAccountView {
            identity: id.clone(),
            parent: acc.parent.clone(),
            parent_attempt: acc.parent_attempt.clone(),
            root,
            depth,
            tenant: acc.tenant.as_str().to_owned(),
            campaign: acc.campaign.as_str().to_owned(),
            deadline_ms: acc.deadline_ms,
            is_revoked: ledger.revoked.contains(id),
            allocated: super::rollup::clone_amounts_or_empty(&ledger.quotas, id),
            transferred_out: super::rollup::clone_amounts_or_empty(
                &totals.transferred_by_parent,
                id,
            ),
            available: acc.available.clone(),
            held: super::rollup::clone_amounts_or_empty(&totals.held_by_acc, id),
            tentative: super::rollup::clone_amounts_or_empty(&totals.tentative_by_acc, id),
            unknown: super::rollup::clone_amounts_or_empty(&totals.unknown_by_acc, id),
            consumed: acc.consumed.clone(),
            settled_measured: super::rollup::clone_amounts_or_empty(
                &totals.settled_measured_by_acc,
                id,
            ),
            settled_unknown: super::rollup::clone_amounts_or_empty(
                &totals.settled_unknown_by_acc,
                id,
            ),
            children: acc.children,
        });
    }
    (accounts, is_truncated)
}

fn project_queue_items(
    ledger: &kiln_core::fair_admission::AdmissionLedger,
    totals: &super::rollup::ReservationTotals,
) -> (Vec<serde_json::Value>, bool) {
    let mut queue_items =
        Vec::with_capacity(ledger.items.len().min(super::store::MAX_ADMISSION_ACCOUNTS));
    let mut is_truncated = false;
    for item in ledger.items.values() {
        if queue_items.len() >= super::store::MAX_ADMISSION_ACCOUNTS {
            is_truncated = true;
            break;
        }
        queue_items.push(serde_json::json!({
            "work_version": item.work_version,
            "account": item.account,
            "tenant": item.tenant,
            "campaign": item.campaign,
            "repository": item.repository,
            "priority": item.priority,
            "phase": item.phase,
            "reason": item.reason,
            "order": item.order,
            "claim": item.claim,
            "budget": item.budget,
            "held": super::rollup::clone_amounts_or_empty(&totals.held_by_work, &item.work_version),
            "settled_measured": super::rollup::clone_amounts_or_empty(&totals.settled_measured_by_work, &item.work_version),
            "settled_unknown": super::rollup::clone_amounts_or_empty(&totals.settled_unknown_by_work, &item.work_version),
        }));
    }
    (queue_items, is_truncated)
}

fn project_attempt_list(
    attempts: Option<&kiln_core::implementation::AttemptLedger>,
) -> (Vec<super::probe::AdmissionAttemptMetricsView>, bool) {
    let Some(attempt_ledger) = attempts else {
        return (Vec::new(), false);
    };
    let mut sorted: Vec<_> = attempt_ledger.attempts().collect();
    sorted.sort_by(|left, right| {
        std::cmp::Reverse(left.claimed_at_ms)
            .cmp(&std::cmp::Reverse(right.claimed_at_ms))
            .then_with(|| left.identity.cmp(&right.identity))
    });
    let mut attempt_metrics =
        Vec::with_capacity(sorted.len().min(super::store::MAX_ADMISSION_METRICS));
    let mut is_truncated = false;
    for attempt in sorted {
        if attempt_metrics.len() >= super::store::MAX_ADMISSION_METRICS {
            is_truncated = true;
            break;
        }
        attempt_metrics.push(super::probe::project_attempt_metrics(attempt));
    }
    (attempt_metrics, is_truncated)
}

fn build_admission_projection(
    ledger: &kiln_core::fair_admission::AdmissionLedger,
    attempts: Option<&kiln_core::implementation::AttemptLedger>,
) -> Result<serde_json::Value, &'static str> {
    let policy_view = ledger.policy.as_ref().map(project_policy).transpose()?;
    let totals = super::rollup::tally_reservations(ledger);
    let (accounts, is_accounts_truncated) = project_accounts(ledger, &totals);
    let serving: Vec<super::store::AdmissionServingView> = ledger
        .serving
        .values()
        .map(|obs| super::store::AdmissionServingView {
            provider: obs.provider.as_str().to_owned(),
            scope: obs.scope.clone(),
            bounds: obs.bounds.clone(),
            readiness: obs.readiness,
            origin: obs.origin,
            remaining_slots: obs.remaining_slots,
            queued: obs.queued,
            observed_at_ms: obs.observed_at_ms,
            valid_until_ms: obs.valid_until_ms,
            source_generation: obs.source_generation,
            sequence: obs.sequence,
            deployment_generation: obs.deployment_generation,
        })
        .collect();
    let (queue_items, is_queue_truncated) = project_queue_items(ledger, &totals);
    let (attempt_metrics, is_metrics_truncated) = project_attempt_list(attempts);
    let is_truncated = is_accounts_truncated || is_queue_truncated || is_metrics_truncated;
    Ok(serde_json::json!({
        "schema": ADMISSION_SCHEMA,
        "configured": policy_view.is_some(),
        "policy": policy_view,
        "accounts": accounts,
        "serving": serving,
        "queue_items": queue_items,
        "attempt_metrics": attempt_metrics,
        "bounded": true,
        "truncated": is_truncated,
        "non_claims": [
            "fair-admission projection is display-only and confers no claim, reservation, or serving grant",
            "transfers reduce parent available quota and are never counted as consumption",
            "unrecorded AttemptMetrics telemetry stays null and is never zero-filled",
            "serving snapshots are wait evidence only and never replace owner request admission",
        ],
    }))
}

// r[impl kiln.admission.live_console_governance]
pub(crate) fn admission_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if principal.role == crate::engine::Role::Worker {
        return crate::server::error_response(403, "admission_forbidden");
    }
    if request.method != "GET" {
        return crate::server::error_response(405, "admission_read_only");
    }
    if request.target != "/api/implementation/admission" || !request.body.is_empty() {
        return crate::server::error_response(400, "admission_query_invalid");
    }
    let Some(database) = context.implementation_work else {
        return crate::server::error_response(503, "implementation_work_not_configured");
    };
    let ledger = match super::store::read_admission_ledger(database) {
        Ok(ledger) => ledger,
        Err(code) => return crate::server::error_response(503, code),
    };
    let attempts = match kiln_implementer::observation::ImplementationObservation::open(database)
        .and_then(|obs| obs.dispatch_recovery_ledgers())
    {
        Ok((_, attempts)) => attempts,
        Err(_) => return crate::server::error_response(503, "implementation_work_unavailable"),
    };
    match build_admission_projection(&ledger, attempts.as_ref()) {
        Ok(payload) => super::super::json_ok(payload),
        Err(code) => crate::server::error_response(503, code),
    }
}
