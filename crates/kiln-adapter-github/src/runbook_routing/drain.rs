//! Queue draining and polling that execute admitted routes.

use kiln_implementer::runbook_routing::{
    DeliveryReservation, DeliveryStoreError, NewAuditEntry, RunbookRoutingStore,
};
use kiln_provider_api::{PortFailure, PortResult};
use serde::Serialize;

use super::admit::*;
use super::execute::*;
use super::policy::*;
use super::types::*;
use crate::comments::GithubCommentPort;
use crate::events::{DeliveryHeaders, authenticate, valid_delivery, valid_event_name};
use crate::implementation::ImplementationIssuePolicy;
use crate::runbook_dispatch::RunbookDispatchPort;
use crate::{domain, infrastructure};

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct RunbookRoutingSummary {
    pub drained: usize,
    pub matched: usize,
    pub dispatched: usize,
    pub replayed: usize,
    pub ignored: usize,
    pub refused: usize,
    pub dispatch_errors: usize,
    pub comments_posted: usize,
    pub comment_errors: usize,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct RunbookPollSummary {
    pub polled_comments: usize,
    pub polled_issues: usize,
    pub matched: usize,
    pub dispatched: usize,
    pub replayed: usize,
    pub ignored: usize,
    pub refused: usize,
    pub dispatch_errors: usize,
    pub comments_posted: usize,
    pub comment_errors: usize,
}

/// Drain up to `limit` queued GitHub deliveries through runbook routing,
/// dispatch admitted routes to `kiln-web-service`, and post safe status reply
/// comments.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn drain_runbooks_queue<C, D>(
    queue_config: &crate::profile::ImplementationQueueConfig,
    secret: &[u8],
    policy: &ImplementationIssuePolicy,
    enrollment: &kiln_impl_core::Enrollment,
    store: &mut RunbookRoutingStore,
    comments: &mut C,
    dispatcher: &mut D,
    limit: usize,
    now_ms: u64,
) -> PortResult<RunbookRoutingSummary>
where
    C: GithubCommentPort,
    D: RunbookDispatchPort,
{
    policy.validate()?;
    ensure_repository_enrolled(policy, enrollment)?;
    if secret.is_empty() || secret.len() > 65_536 {
        return Err(domain(
            "github_authentication",
            "signature",
            "GitHub event authentication failed",
        ));
    }
    let _routing_lock = acquire_routing_lock(store)?;
    let mut queue =
        kiln_implementer::DeliveryQueue::open(&queue_config.path, queue_config.maximum_deliveries)
            .map_err(|_| {
                infrastructure(
                    "github_implementation_queue",
                    "implementation delivery queue is unavailable",
                )
            })?;
    let deliveries = queue.list(limit).map_err(|_| {
        infrastructure(
            "github_implementation_queue",
            "implementation delivery queue could not be read",
        )
    })?;
    let console_base_url = policy
        .runbook_routing
        .as_ref()
        .and_then(|r| r.console_base_url.as_deref());
    let mut summary = RunbookRoutingSummary::default();
    for delivery in deliveries {
        let headers = DeliveryHeaders {
            delivery: delivery.delivery_id.clone(),
            event: delivery.event.clone(),
            signature: delivery.signature.clone(),
        };
        let trigger_kind = match headers.event.as_str() {
            "issues" => "label",
            "issue_comment" => "comment",
            _ => "unknown",
        };
        let precheck = (|| -> PortResult<()> {
            if delivery.body.is_empty() || delivery.body.len() > MAX_BODY_BYTES {
                return Err(domain(
                    "github_body_bound",
                    "body",
                    "GitHub event body is outside its admitted bound",
                ));
            }
            if !valid_delivery(&headers.delivery) || !valid_event_name(&headers.event) {
                return Err(domain(
                    "github_event_headers",
                    "headers",
                    "GitHub delivery or event header is invalid",
                ));
            }
            authenticate(&headers.signature, &delivery.body, secret)?;
            Ok(())
        })();
        if let Err(error) = precheck {
            match error {
                PortFailure::Domain(diag) => {
                    store
                        .record_audit(&NewAuditEntry {
                            recorded_at_ms: now_ms,
                            repository_id: policy.repository.repository_id,
                            repository: policy.repository_key(),
                            actor: "unknown".to_string(),
                            trigger_kind: trigger_kind.to_string(),
                            issue_number: 0,
                            comment_id: None,
                            label_name: None,
                            runbook_id: None,
                            outcome: "refused".to_string(),
                            decision_code: diag.code,
                            request_id: None,
                            dispatch_id: None,
                        })
                        .map_err(|e| infrastructure("github_routing_store", &e))?;
                    queue.remove(&delivery.delivery_id).map_err(|_| {
                        infrastructure(
                            "github_implementation_queue",
                            "refused delivery could not be removed from the queue",
                        )
                    })?;
                    summary.refused += 1;
                    summary.drained += 1;
                    continue;
                }
                other => return Err(other),
            }
        }

        let body_identity = blake3::hash(&delivery.body).to_hex().to_string();
        match store.reserve_delivery(&headers.delivery, &body_identity, &headers.event, now_ms) {
            Ok(DeliveryReservation::Fresh) => {}
            Ok(DeliveryReservation::Duplicate { outcome: prev }) => {
                if prev != "pending" {
                    summary.ignored += 1;
                    queue.remove(&delivery.delivery_id).map_err(|_| {
                        infrastructure(
                            "github_implementation_queue",
                            "duplicate delivery could not be removed from the queue",
                        )
                    })?;
                    summary.drained += 1;
                    continue;
                }
            }
            Err(DeliveryStoreError::Conflict) => {
                store
                    .record_audit(&NewAuditEntry {
                        recorded_at_ms: now_ms,
                        repository_id: policy.repository.repository_id,
                        repository: policy.repository_key(),
                        actor: "unknown".to_string(),
                        trigger_kind: trigger_kind.to_string(),
                        issue_number: 0,
                        comment_id: None,
                        label_name: None,
                        runbook_id: None,
                        outcome: "refused".to_string(),
                        decision_code: "github_delivery_conflict".to_string(),
                        request_id: None,
                        dispatch_id: None,
                    })
                    .map_err(|e| infrastructure("github_routing_store", &e))?;
                queue.remove(&delivery.delivery_id).map_err(|_| {
                    infrastructure(
                        "github_implementation_queue",
                        "conflicting delivery could not be removed from the queue",
                    )
                })?;
                summary.refused += 1;
                summary.drained += 1;
                continue;
            }
            Err(DeliveryStoreError::Capacity) => {
                return Err(infrastructure(
                    "github_routing_capacity",
                    "runbook routing delivery ledger is full",
                ));
            }
            Err(DeliveryStoreError::Invalid(msg) | DeliveryStoreError::Storage(msg)) => {
                return Err(infrastructure("github_routing_store", &msg));
            }
        }

        let outcome = match admit_runbook_routing_event_verified(
            policy,
            &enrollment.actors,
            &headers.event,
            &delivery.body,
            comments,
            now_ms,
        ) {
            Ok(outcome) => outcome,
            Err(PortFailure::Domain(diag)) => {
                store
                    .record_audit(&NewAuditEntry {
                        recorded_at_ms: now_ms,
                        repository_id: policy.repository.repository_id,
                        repository: policy.repository_key(),
                        actor: "unknown".to_string(),
                        trigger_kind: trigger_kind.to_string(),
                        issue_number: 0,
                        comment_id: None,
                        label_name: None,
                        runbook_id: None,
                        outcome: "refused".to_string(),
                        decision_code: diag.code,
                        request_id: None,
                        dispatch_id: None,
                    })
                    .map_err(|e| infrastructure("github_routing_store", &e))?;
                store
                    .set_delivery_outcome(&headers.delivery, "refused", now_ms)
                    .map_err(|e| infrastructure("github_routing_store", &e))?;
                queue.remove(&delivery.delivery_id).map_err(|_| {
                    infrastructure(
                        "github_implementation_queue",
                        "refused delivery could not be removed from the queue",
                    )
                })?;
                summary.refused += 1;
                summary.drained += 1;
                continue;
            }
            Err(other) => return Err(other),
        };
        match outcome {
            RoutingOutcome::Ignored { .. } => {
                store
                    .set_delivery_outcome(&headers.delivery, "ignored", now_ms)
                    .map_err(|e| infrastructure("github_routing_store", &e))?;
                summary.ignored += 1;
                queue.remove(&delivery.delivery_id).map_err(|_| {
                    infrastructure(
                        "github_implementation_queue",
                        "ignored delivery could not be removed from the queue",
                    )
                })?;
                summary.drained += 1;
            }
            RoutingOutcome::Refused(refusal) => {
                store
                    .record_audit(&refusal.audit.to_new_audit_entry())
                    .map_err(|e| infrastructure("github_routing_store", &e))?;
                store
                    .set_delivery_outcome(&headers.delivery, "refused", now_ms)
                    .map_err(|e| infrastructure("github_routing_store", &e))?;
                summary.refused += 1;
                queue.remove(&delivery.delivery_id).map_err(|_| {
                    infrastructure(
                        "github_implementation_queue",
                        "refused delivery could not be removed from the queue",
                    )
                })?;
                summary.drained += 1;
            }
            RoutingOutcome::Matched(matched) => {
                summary.matched += 1;
                let keep_queued = execute_matched_route(
                    policy,
                    console_base_url,
                    &matched,
                    store,
                    comments,
                    dispatcher,
                    now_ms,
                    &mut summary.dispatched,
                    &mut summary.replayed,
                    &mut summary.refused,
                    &mut summary.dispatch_errors,
                    &mut summary.comments_posted,
                    &mut summary.comment_errors,
                )?;
                if !keep_queued {
                    store
                        .set_delivery_outcome(&headers.delivery, "matched", now_ms)
                        .map_err(|e| infrastructure("github_routing_store", &e))?;
                    queue.remove(&delivery.delivery_id).map_err(|_| {
                        infrastructure(
                            "github_implementation_queue",
                            "routed delivery could not be removed from the queue",
                        )
                    })?;
                    summary.drained += 1;
                }
            }
        }
    }
    Ok(summary)
}

/// Poll GitHub issue comments and open issue labels for runbook routing.
#[allow(clippy::too_many_arguments)]
pub fn poll_runbooks<C, D>(
    policy: &ImplementationIssuePolicy,
    enrollment: &kiln_impl_core::Enrollment,
    store: &mut RunbookRoutingStore,
    comments: &mut C,
    dispatcher: &mut D,
    since_ms: u64,
    max_pages: u32,
    now_ms: u64,
) -> PortResult<RunbookPollSummary>
where
    C: GithubCommentPort,
    D: RunbookDispatchPort,
{
    if max_pages == 0 || max_pages > crate::poll::MAX_POLL_PAGES {
        return Err(domain(
            "github_poll_page_bound",
            "poll.max_pages",
            "polling page bound is zero or exceeds its maximum",
        ));
    }
    policy.validate()?;
    ensure_repository_enrolled(policy, enrollment)?;
    let Some(routing) = &policy.runbook_routing else {
        return Ok(RunbookPollSummary::default());
    };
    let console_base_url = routing.console_base_url.as_deref();
    let mut summary = RunbookPollSummary::default();

    // 1. Poll issue/PR comments
    if !routing.commands.is_empty() {
        let mut page = 1_u32;
        for _ in 0..max_pages {
            let fetched = comments.list_issue_comments(
                &policy.repository.owner,
                &policy.repository.repository,
                since_ms,
                page,
                crate::poll::MAX_POLL_PAGE_SIZE,
            )?;
            summary.polled_comments += fetched.records.len();
            for record in fetched.records {
                // Only unedited comments (`created_at == updated_at`) match `created`.
                if record.updated_at_ms != record.created_at_ms {
                    summary.ignored += 1;
                    continue;
                }
                let Some(command_id) = parse_runbook_comment_command(&record.body) else {
                    summary.ignored += 1;
                    continue;
                };
                let Some(route) = routing.commands.iter().find(|r| r.command == command_id) else {
                    summary.ignored += 1;
                    continue;
                };
                let actor = WireActor {
                    login: record.actor,
                    actor_type: record.actor_type,
                };
                let outcome = evaluate_comment_route(
                    policy,
                    routing,
                    &enrollment.actors,
                    route,
                    &actor,
                    record.issue_number,
                    record.comment_id,
                    record.author_association.as_deref(),
                    record.is_pull_request,
                    comments,
                    now_ms,
                )?;
                handle_polled_outcome(
                    policy,
                    console_base_url,
                    outcome,
                    store,
                    comments,
                    dispatcher,
                    now_ms,
                    &mut summary,
                )?;
            }
            match fetched.next_page {
                Some(next) if next > page => page = next,
                _ => break,
            }
        }
    }

    // 2. Poll open issues for mapped labels
    if !routing.labels.is_empty() {
        let mut page = 1_u32;
        for _ in 0..max_pages {
            let fetched = comments.list_issues_for_routing(
                &policy.repository.owner,
                &policy.repository.repository,
                since_ms,
                page,
                crate::poll::MAX_POLL_PAGE_SIZE,
            )?;
            summary.polled_issues += fetched.records.len();
            for record in fetched.records {
                if record.state != "open" {
                    summary.ignored += 1;
                    continue;
                }
                for label in &record.labels {
                    let Some(route) = routing.labels.iter().find(|r| &r.label == label) else {
                        continue;
                    };
                    let actor = WireActor {
                        login: record.actor.clone(),
                        actor_type: record.actor_type.clone(),
                    };
                    let outcome = evaluate_label_route(
                        policy,
                        routing,
                        &enrollment.actors,
                        route,
                        &actor,
                        record.number,
                        record.author_association.as_deref(),
                        false,
                        comments,
                        now_ms,
                    )?;
                    handle_polled_outcome(
                        policy,
                        console_base_url,
                        outcome,
                        store,
                        comments,
                        dispatcher,
                        now_ms,
                        &mut summary,
                    )?;
                }
            }
            match fetched.next_page {
                Some(next) if next > page => page = next,
                _ => break,
            }
        }
    }

    Ok(summary)
}

#[allow(clippy::too_many_arguments)]
fn handle_polled_outcome<C: GithubCommentPort, D: RunbookDispatchPort>(
    policy: &ImplementationIssuePolicy,
    console_base_url: Option<&str>,
    outcome: RoutingOutcome,
    store: &mut RunbookRoutingStore,
    comments: &mut C,
    dispatcher: &mut D,
    now_ms: u64,
    summary: &mut RunbookPollSummary,
) -> PortResult<()> {
    match outcome {
        RoutingOutcome::Ignored { .. } => {
            summary.ignored += 1;
        }
        RoutingOutcome::Refused(refusal) => {
            let _routing_lock = acquire_routing_lock(store)?;
            store
                .record_audit(&refusal.audit.to_new_audit_entry())
                .map_err(|e| infrastructure("github_routing_store", &e))?;
            summary.refused += 1;
        }
        RoutingOutcome::Matched(matched) => {
            let _routing_lock = acquire_routing_lock(store)?;
            summary.matched += 1;
            let _ = execute_matched_route(
                policy,
                console_base_url,
                &matched,
                store,
                comments,
                dispatcher,
                now_ms,
                &mut summary.dispatched,
                &mut summary.replayed,
                &mut summary.refused,
                &mut summary.dispatch_errors,
                &mut summary.comments_posted,
                &mut summary.comment_errors,
            )?;
        }
    }
    Ok(())
}

fn acquire_routing_lock(
    store: &RunbookRoutingStore,
) -> PortResult<kiln_implementer::RunbookRoutingLock> {
    store.acquire_lock().map_err(|msg| {
        if msg.contains("busy") {
            PortFailure::Retryable(kiln_provider_api::InfrastructureFailure {
                code: "github_routing_store_busy".to_string(),
                message: msg,
            })
        } else {
            infrastructure("github_routing_store", &msg)
        }
    })
}
