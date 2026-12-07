//! Dispatch/fan-out execution of one matched route with reply reconciliation.

use kiln_implementer::runbook_routing::{
    DispatchPhase, DispatchReservation, NewAuditEntry, NewDispatchReservation, ReplyReservation,
    RunbookRoutingStore,
};
use kiln_provider_api::{PortFailure, PortResult};

use super::admit::*;
use super::policy::*;
use super::types::*;
use crate::comments::GithubCommentPort;
use crate::implementation::ImplementationIssuePolicy;
use crate::runbook_dispatch::{RunbookDispatchPayload, RunbookDispatchPort, RunbookFanoutPayload};
use crate::{domain, infrastructure};

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_matched_route<C: GithubCommentPort, D: RunbookDispatchPort>(
    policy: &ImplementationIssuePolicy,
    console_base_url: Option<&str>,
    matched: &RoutingMatch,
    store: &mut RunbookRoutingStore,
    comments: &mut C,
    dispatcher: &mut D,
    now_ms: u64,
    dispatched_count: &mut usize,
    replayed_count: &mut usize,
    refused_count: &mut usize,
    dispatch_errors: &mut usize,
    comments_posted: &mut usize,
    comment_errors: &mut usize,
) -> PortResult<bool> {
    let reservation = store
        .reserve_dispatch(&NewDispatchReservation {
            source_key: matched.source_key.clone(),
            request_id: matched.request_id.clone(),
            trigger_kind: matched.trigger_kind.as_str().to_string(),
            repository_id: matched.repository_id,
            issue_number: matched.issue_number,
            runbook_id: matched.runbook_id.clone(),
            dispatch_mode: matched.mode.as_str().to_string(),
            now_ms,
        })
        .map_err(|e| infrastructure("github_routing_store", &e))?;

    let (already_dispatched, existing_dispatch_id, existing_rev) = match reservation {
        DispatchReservation::Reserved(_) => (false, None, None),
        DispatchReservation::Existing(record) => match record.dispatch_phase {
            DispatchPhase::Dispatched => (true, record.dispatch_id, record.source_revision),
            DispatchPhase::Failed => {
                *replayed_count += 1;
                return Ok(false);
            }
            DispatchPhase::Reserved => (false, None, None),
        },
    };

    let (dispatch_id, source_revision) = if already_dispatched {
        *replayed_count += 1;
        let id = existing_dispatch_id.ok_or_else(|| {
            infrastructure(
                "github_routing_store",
                "dispatched record missing dispatch_id",
            )
        })?;
        (id, existing_rev)
    } else {
        let dispatch_result: PortResult<(String, Option<String>)> = match matched.mode {
            RunbookRoutingMode::Dispatch => {
                let target = matched.target.clone().ok_or_else(|| {
                    domain(
                        "github_runbook_routing_policy",
                        "target",
                        "dispatch route missing target",
                    )
                })?;
                dispatcher
                    .dispatch_runbook(
                        &matched.runbook_id,
                        &RunbookDispatchPayload {
                            request_id: matched.request_id.clone(),
                            target,
                            params: matched.params.clone(),
                        },
                    )
                    .map(|out| (out.run_id, Some(out.source_revision)))
            }
            RunbookRoutingMode::Fanout => {
                let opts = matched.fanout.clone().unwrap_or_default();
                let mut targets = opts.targets;
                if targets.is_empty()
                    && opts.target_globs.is_empty()
                    && let Some(target) = &matched.target
                {
                    targets.push(target.clone());
                }
                dispatcher
                    .dispatch_fanout(
                        &matched.runbook_id,
                        &RunbookFanoutPayload {
                            request_id: matched.request_id.clone(),
                            targets,
                            target_globs: opts.target_globs,
                            params: matched.params.clone(),
                            max_concurrency: opts.max_concurrency,
                            budget_cap: opts.budget_cap,
                            claim_policy: opts.claim_policy,
                            scope_path: opts.scope_path,
                        },
                    )
                    .map(|out| (out.fanout_id, None))
            }
        };

        match dispatch_result {
            Ok((dispatch_id, rev)) => {
                store
                    .mark_dispatched(&matched.source_key, &dispatch_id, rev.as_deref(), now_ms)
                    .map_err(|e| infrastructure("github_routing_store", &e))?;
                store
                    .record_audit(&NewAuditEntry {
                        recorded_at_ms: now_ms,
                        repository_id: matched.repository_id,
                        repository: matched.repository_key.clone(),
                        actor: sanitize_actor(&matched.actor),
                        trigger_kind: matched.trigger_kind.as_str().to_string(),
                        issue_number: matched.issue_number,
                        comment_id: matched.comment_id,
                        label_name: matched.label_name.clone(),
                        runbook_id: Some(matched.runbook_id.clone()),
                        outcome: "matched".to_string(),
                        decision_code: "dispatched".to_string(),
                        request_id: Some(matched.request_id.clone()),
                        dispatch_id: Some(dispatch_id.clone()),
                    })
                    .map_err(|e| infrastructure("github_routing_store", &e))?;
                *dispatched_count += 1;
                (dispatch_id, rev)
            }
            Err(PortFailure::Domain(diag)) => {
                store
                    .mark_dispatch_failed(&matched.source_key, &diag.code, now_ms)
                    .map_err(|e| infrastructure("github_routing_store", &e))?;
                store
                    .record_audit(&NewAuditEntry {
                        recorded_at_ms: now_ms,
                        repository_id: matched.repository_id,
                        repository: matched.repository_key.clone(),
                        actor: sanitize_actor(&matched.actor),
                        trigger_kind: matched.trigger_kind.as_str().to_string(),
                        issue_number: matched.issue_number,
                        comment_id: matched.comment_id,
                        label_name: matched.label_name.clone(),
                        runbook_id: Some(matched.runbook_id.clone()),
                        outcome: "refused".to_string(),
                        decision_code: diag.code,
                        request_id: Some(matched.request_id.clone()),
                        dispatch_id: None,
                    })
                    .map_err(|e| infrastructure("github_routing_store", &e))?;
                *refused_count += 1;
                *dispatch_errors += 1;
                return Ok(false);
            }
            Err(
                PortFailure::Retryable(inf)
                | PortFailure::Unknown(inf)
                | PortFailure::Infrastructure(inf)
                | PortFailure::TimedOut(inf)
                | PortFailure::Cancelled(inf),
            ) => {
                store
                    .record_audit(&NewAuditEntry {
                        recorded_at_ms: now_ms,
                        repository_id: matched.repository_id,
                        repository: matched.repository_key.clone(),
                        actor: sanitize_actor(&matched.actor),
                        trigger_kind: matched.trigger_kind.as_str().to_string(),
                        issue_number: matched.issue_number,
                        comment_id: matched.comment_id,
                        label_name: matched.label_name.clone(),
                        runbook_id: Some(matched.runbook_id.clone()),
                        outcome: "refused".to_string(),
                        decision_code: inf.code,
                        request_id: Some(matched.request_id.clone()),
                        dispatch_id: None,
                    })
                    .map_err(|e| infrastructure("github_routing_store", &e))?;
                *dispatch_errors += 1;
                // Keep queued so retry replays the exact deterministic request_id.
                return Ok(true);
            }
        }
    };

    // Status reply comment is best-effort and idempotent; failure/ambiguity
    // NEVER cancels or alters the canonical dispatched run.
    let reply_reservation = store
        .reserve_reply(&matched.source_key, now_ms)
        .map_err(|e| infrastructure("github_routing_store", &e))?;
    match reply_reservation {
        ReplyReservation::AlreadyPublished { .. } | ReplyReservation::Skipped => {}
        ReplyReservation::NeedsReconciliation => {
            let marker = reply_marker(&matched.request_id);
            match comments.find_issue_comment_by_marker(
                &policy.repository.owner,
                &policy.repository.repository,
                matched.issue_number,
                &marker,
            ) {
                Ok(Some(existing)) => {
                    store
                        .mark_reply_published(&matched.source_key, existing.comment_id, now_ms)
                        .map_err(|e| infrastructure("github_routing_store", &e))?;
                }
                Ok(None) => {
                    post_reply_and_record(
                        policy,
                        console_base_url,
                        matched,
                        &dispatch_id,
                        source_revision.as_deref(),
                        store,
                        comments,
                        now_ms,
                        comments_posted,
                        comment_errors,
                    )?;
                }
                Err(error) => {
                    // Keep reply_phase = "reserved" so every subsequent pass stays
                    // in NeedsReconciliation until marker lookup succeeds!
                    let _ = store.record_reply_reconciliation_error(
                        &matched.source_key,
                        crate::service::error_code(&error),
                        now_ms,
                    );
                    *comment_errors += 1;
                }
            }
        }
        ReplyReservation::ReadyToPost => {
            post_reply_and_record(
                policy,
                console_base_url,
                matched,
                &dispatch_id,
                source_revision.as_deref(),
                store,
                comments,
                now_ms,
                comments_posted,
                comment_errors,
            )?;
        }
    }
    Ok(false)
}

#[allow(clippy::too_many_arguments)]
fn post_reply_and_record<C: GithubCommentPort>(
    policy: &ImplementationIssuePolicy,
    console_base_url: Option<&str>,
    matched: &RoutingMatch,
    dispatch_id: &str,
    source_revision: Option<&str>,
    store: &mut RunbookRoutingStore,
    comments: &mut C,
    now_ms: u64,
    comments_posted: &mut usize,
    comment_errors: &mut usize,
) -> PortResult<()> {
    let body = format_runbook_reply_comment(
        console_base_url,
        &matched.runbook_id,
        matched.mode,
        dispatch_id,
        matched.target.as_deref(),
        source_revision,
        &matched.request_id,
    )?;
    match comments.post_issue_comment(
        &policy.repository.owner,
        &policy.repository.repository,
        matched.issue_number,
        &body,
    ) {
        Ok(posted) => {
            store
                .mark_reply_published(&matched.source_key, posted.comment_id, now_ms)
                .map_err(|e| infrastructure("github_routing_store", &e))?;
            *comments_posted += 1;
        }
        Err(
            PortFailure::Unknown(inf) | PortFailure::TimedOut(inf) | PortFailure::Cancelled(inf),
        ) => {
            // Keep reply_phase = "reserved" so the next pass reconciles read-only!
            let _ = store.record_reply_reconciliation_error(&matched.source_key, &inf.code, now_ms);
            *comment_errors += 1;
        }
        Err(error) => {
            let _ = store.mark_reply_failed(
                &matched.source_key,
                crate::service::error_code(&error),
                now_ms,
            );
            *comment_errors += 1;
        }
    }
    Ok(())
}
