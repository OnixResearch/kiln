//! Webhook admission: authenticated `issues`/`issue_comment` deliveries to routing outcomes.

use std::collections::BTreeSet;

use kiln_provider_api::PortResult;
use serde::Deserialize;

use super::policy::*;
use super::types::*;
use crate::domain;
use crate::events::{DeliveryHeaders, EventPolicy, authenticate, valid_delivery, valid_event_name};
use crate::implementation::{ImplementationIssuePolicy, timestamp_millis, valid_label};

#[derive(Deserialize)]
pub(super) struct WireActor {
    pub(super) login: String,
    #[serde(default, rename = "type")]
    pub(super) actor_type: Option<String>,
}

#[derive(Deserialize)]
struct WireRepository {
    id: u64,
    name: String,
    #[serde(default)]
    full_name: Option<String>,
    owner: WireActor,
}

#[derive(Deserialize)]
struct WireLabel {
    name: String,
}

#[derive(Deserialize)]
struct WireIssue {
    number: u64,
    state: String,
    updated_at: String,
    #[serde(default)]
    pull_request: Option<serde_json::Value>,
    #[serde(default)]
    author_association: Option<String>,
}

#[derive(Deserialize)]
struct WireComment {
    id: u64,
    body: String,
    user: WireActor,
    #[serde(default)]
    author_association: Option<String>,
}

#[derive(Deserialize)]
struct IssuesRoutingEnvelope {
    action: String,
    issue: WireIssue,
    repository: WireRepository,
    sender: WireActor,
    #[serde(default)]
    label: Option<WireLabel>,
}

#[derive(Deserialize)]
struct IssueCommentRoutingEnvelope {
    action: String,
    issue: WireIssue,
    comment: WireComment,
    repository: WireRepository,
    sender: WireActor,
}

/// `issue_comment`) against the reviewed `ImplementationIssuePolicy`.
pub fn admit_runbook_routing_event<C: PullRequestOriginCheck>(
    policy: &ImplementationIssuePolicy,
    enrolled_actors: &BTreeSet<String>,
    headers: &DeliveryHeaders,
    body: &[u8],
    secret: &[u8],
    pr_check: &mut C,
    now_ms: u64,
) -> PortResult<RoutingOutcome> {
    policy.validate()?;
    if body.is_empty() || body.len() > MAX_BODY_BYTES {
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
    authenticate(&headers.signature, body, secret)?;
    admit_runbook_routing_event_verified(
        policy,
        enrolled_actors,
        &headers.event,
        body,
        pr_check,
        now_ms,
    )
}

pub(super) fn admit_runbook_routing_event_verified<C: PullRequestOriginCheck>(
    policy: &ImplementationIssuePolicy,
    enrolled_actors: &BTreeSet<String>,
    event: &str,
    body: &[u8],
    pr_check: &mut C,
    now_ms: u64,
) -> PortResult<RoutingOutcome> {
    let Some(routing) = &policy.runbook_routing else {
        let _: serde::de::IgnoredAny = serde_json::from_slice(body).map_err(|_| {
            domain(
                "github_event_payload",
                "body",
                "GitHub event payload is malformed or inconsistent",
            )
        })?;
        return Ok(RoutingOutcome::Ignored {
            reason: "runbook_routing_disabled",
            audit: None,
        });
    };
    match event {
        "issues" => admit_issues_event(policy, routing, enrolled_actors, body, pr_check, now_ms),
        "issue_comment" => {
            admit_issue_comment_event(policy, routing, enrolled_actors, body, pr_check, now_ms)
        }
        _ => {
            let _: serde::de::IgnoredAny = serde_json::from_slice(body).map_err(|_| {
                domain(
                    "github_event_payload",
                    "body",
                    "GitHub event payload is malformed or inconsistent",
                )
            })?;
            Ok(RoutingOutcome::Ignored {
                reason: "unsupported_event",
                audit: None,
            })
        }
    }
}

fn admit_issues_event<C: PullRequestOriginCheck>(
    policy: &ImplementationIssuePolicy,
    routing: &RunbookRoutingPolicy,
    enrolled_actors: &BTreeSet<String>,
    body: &[u8],
    pr_check: &mut C,
    now_ms: u64,
) -> PortResult<RoutingOutcome> {
    let envelope: IssuesRoutingEnvelope = serde_json::from_slice(body).map_err(|_| {
        domain(
            "github_event_payload",
            "body",
            "GitHub issue payload is malformed or inconsistent",
        )
    })?;
    if !repository_matches_policy(&policy.repository, &envelope.repository) {
        return Ok(refusal(
            "github_repository_mismatch",
            "repository",
            "GitHub event repository does not match the admitted policy",
            RoutingAuditRecord {
                recorded_at_ms: now_ms,
                repository_id: envelope.repository.id,
                repository: format_repo(&envelope.repository),
                actor: sanitize_actor(&envelope.sender.login),
                trigger_kind: "label",
                issue_number: envelope.issue.number,
                comment_id: None,
                label_name: envelope.label.as_ref().map(|l| l.name.clone()),
                runbook_id: None,
                outcome: "refused",
                decision_code: "github_repository_mismatch".to_string(),
                request_id: None,
                dispatch_id: None,
            },
        ));
    }
    if envelope.issue.number == 0 || !matches!(envelope.issue.state.as_str(), "open" | "closed") {
        return Err(domain(
            "github_issue_payload",
            "issue",
            "GitHub issue payload is malformed or inconsistent",
        ));
    }
    let _updated_at_ms = timestamp_millis(&envelope.issue.updated_at).ok_or_else(|| {
        domain(
            "github_issue_payload",
            "issue.updated_at",
            "GitHub issue timestamp is invalid",
        )
    })?;
    if envelope.action != "labeled" || envelope.issue.state != "open" {
        return Ok(RoutingOutcome::Ignored {
            reason: if envelope.action != "labeled" {
                "issue_action_ignored"
            } else {
                "issue_not_open"
            },
            audit: None,
        });
    }
    let Some(label) = envelope.label else {
        return Ok(RoutingOutcome::Ignored {
            reason: "missing_label",
            audit: None,
        });
    };
    if !valid_label(&label.name) {
        return Err(domain(
            "github_issue_payload",
            "label",
            "GitHub issue label is invalid",
        ));
    }
    let Some(route) = routing.labels.iter().find(|r| r.label == label.name) else {
        return Ok(RoutingOutcome::Ignored {
            reason: "unmapped_label",
            audit: None,
        });
    };
    evaluate_label_route(
        policy,
        routing,
        enrolled_actors,
        route,
        &envelope.sender,
        envelope.issue.number,
        envelope.issue.author_association.as_deref(),
        envelope.issue.pull_request.is_some(),
        pr_check,
        now_ms,
    )
}

fn admit_issue_comment_event<C: PullRequestOriginCheck>(
    policy: &ImplementationIssuePolicy,
    routing: &RunbookRoutingPolicy,
    enrolled_actors: &BTreeSet<String>,
    body: &[u8],
    pr_check: &mut C,
    now_ms: u64,
) -> PortResult<RoutingOutcome> {
    let envelope: IssueCommentRoutingEnvelope = serde_json::from_slice(body).map_err(|_| {
        domain(
            "github_event_payload",
            "body",
            "GitHub issue_comment payload is malformed or inconsistent",
        )
    })?;
    if !repository_matches_policy(&policy.repository, &envelope.repository) {
        return Ok(refusal(
            "github_repository_mismatch",
            "repository",
            "GitHub event repository does not match the admitted policy",
            RoutingAuditRecord {
                recorded_at_ms: now_ms,
                repository_id: envelope.repository.id,
                repository: format_repo(&envelope.repository),
                actor: sanitize_actor(&envelope.sender.login),
                trigger_kind: "comment",
                issue_number: envelope.issue.number,
                comment_id: Some(envelope.comment.id),
                label_name: None,
                runbook_id: None,
                outcome: "refused",
                decision_code: "github_repository_mismatch".to_string(),
                request_id: None,
                dispatch_id: None,
            },
        ));
    }
    if envelope.issue.number == 0
        || envelope.comment.id == 0
        || envelope.comment.body.len() > MAX_COMMENT_BODY_BYTES
        || !matches!(envelope.issue.state.as_str(), "open" | "closed")
    {
        return Err(domain(
            "github_issue_comment_payload",
            "issue_comment",
            "GitHub issue_comment payload is malformed or inconsistent",
        ));
    }
    if envelope.action != "created" {
        return Ok(RoutingOutcome::Ignored {
            reason: "comment_action_ignored",
            audit: None,
        });
    }
    let Some(command_id) = parse_runbook_comment_command(&envelope.comment.body) else {
        return Ok(RoutingOutcome::Ignored {
            reason: "not_runbook_command",
            audit: None,
        });
    };
    let Some(route) = routing.commands.iter().find(|r| r.command == command_id) else {
        return Ok(RoutingOutcome::Ignored {
            reason: "unmapped_command",
            audit: None,
        });
    };
    if !is_admitted_actor(&envelope.sender, enrolled_actors, routing)
        || envelope.sender.login != envelope.comment.user.login
    {
        return Ok(refusal(
            "github_actor_denied",
            "sender.login",
            "comment sender is not allowlisted or does not match comment author",
            RoutingAuditRecord {
                recorded_at_ms: now_ms,
                repository_id: policy.repository.repository_id,
                repository: policy.repository_key(),
                actor: sanitize_actor(&envelope.sender.login),
                trigger_kind: "comment",
                issue_number: envelope.issue.number,
                comment_id: Some(envelope.comment.id),
                label_name: None,
                runbook_id: Some(route.runbook_id.clone()),
                outcome: "refused",
                decision_code: "github_actor_denied".to_string(),
                request_id: None,
                dispatch_id: None,
            },
        ));
    }
    evaluate_comment_route(
        policy,
        routing,
        enrolled_actors,
        route,
        &envelope.comment.user,
        envelope.issue.number,
        envelope.comment.id,
        envelope.comment.author_association.as_deref(),
        envelope.issue.pull_request.is_some(),
        pr_check,
        now_ms,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_label_route<C: PullRequestOriginCheck>(
    policy: &ImplementationIssuePolicy,
    routing: &RunbookRoutingPolicy,
    enrolled_actors: &BTreeSet<String>,
    route: &LabelRunbookRoute,
    actor: &WireActor,
    issue_number: u64,
    author_association: Option<&str>,
    is_pull_request: bool,
    pr_check: &mut C,
    now_ms: u64,
) -> PortResult<RoutingOutcome> {
    let source_key = label_source_key(policy.repository.repository_id, issue_number, &route.label);
    evaluate_route(
        &RouteEvalInput {
            policy,
            routing,
            enrolled_actors,
            actor,
            issue_number,
            author_association,
            is_pull_request,
            now_ms,
        },
        &RouteRuleRef {
            runbook_id: &route.runbook_id,
            target: route.target.as_deref(),
            target_ref: route.target_ref.as_deref(),
            params: &route.params,
            mode: route.mode,
            fanout: route.fanout.as_ref(),
        },
        RouteTriggerSpec {
            trigger_kind: RoutingTriggerKind::Label,
            trigger_label: "label",
            actor_field: "sender.login",
            association_field: "issue.author_association",
            comment_id: None,
            label_name: Some(&route.label),
            source_key,
            enforce_comment_policy: false,
        },
        pr_check,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_comment_route<C: PullRequestOriginCheck>(
    policy: &ImplementationIssuePolicy,
    routing: &RunbookRoutingPolicy,
    enrolled_actors: &BTreeSet<String>,
    route: &CommandRunbookRoute,
    actor: &WireActor,
    issue_number: u64,
    comment_id: u64,
    author_association: Option<&str>,
    is_pull_request: bool,
    pr_check: &mut C,
    now_ms: u64,
) -> PortResult<RoutingOutcome> {
    let source_key = comment_source_key(
        policy.repository.repository_id,
        comment_id,
        &route.runbook_id,
    );
    evaluate_route(
        &RouteEvalInput {
            policy,
            routing,
            enrolled_actors,
            actor,
            issue_number,
            author_association,
            is_pull_request,
            now_ms,
        },
        &RouteRuleRef {
            runbook_id: &route.runbook_id,
            target: route.target.as_deref(),
            target_ref: route.target_ref.as_deref(),
            params: &route.params,
            mode: route.mode,
            fanout: route.fanout.as_ref(),
        },
        RouteTriggerSpec {
            trigger_kind: RoutingTriggerKind::Comment,
            trigger_label: "comment",
            actor_field: "comment.user.login",
            association_field: "comment.author_association",
            comment_id: Some(comment_id),
            label_name: None,
            source_key,
            enforce_comment_policy: true,
        },
        pr_check,
    )
}

struct RouteRuleRef<'a> {
    runbook_id: &'a str,
    target: Option<&'a str>,
    target_ref: Option<&'a str>,
    params: &'a std::collections::BTreeMap<String, RoutingParamValue>,
    mode: RunbookRoutingMode,
    fanout: Option<&'a RoutingFanoutOptions>,
}

struct RouteTriggerSpec<'a> {
    trigger_kind: RoutingTriggerKind,
    trigger_label: &'static str,
    actor_field: &'static str,
    association_field: &'static str,
    comment_id: Option<u64>,
    label_name: Option<&'a str>,
    source_key: String,
    enforce_comment_policy: bool,
}

struct RouteEvalInput<'a> {
    policy: &'a ImplementationIssuePolicy,
    routing: &'a RunbookRoutingPolicy,
    enrolled_actors: &'a BTreeSet<String>,
    actor: &'a WireActor,
    issue_number: u64,
    author_association: Option<&'a str>,
    is_pull_request: bool,
    now_ms: u64,
}

fn evaluate_route<C: PullRequestOriginCheck>(
    input: &RouteEvalInput<'_>,
    rule: &RouteRuleRef<'_>,
    trigger: RouteTriggerSpec<'_>,
    pr_check: &mut C,
) -> PortResult<RoutingOutcome> {
    let repository_key = input.policy.repository_key();
    let repo_id = input.policy.repository.repository_id;
    let base_audit = |code: &str| RoutingAuditRecord {
        recorded_at_ms: input.now_ms,
        repository_id: repo_id,
        repository: repository_key.clone(),
        actor: sanitize_actor(&input.actor.login),
        trigger_kind: trigger.trigger_label,
        issue_number: input.issue_number,
        comment_id: trigger.comment_id,
        label_name: trigger.label_name.map(str::to_string),
        runbook_id: Some(rule.runbook_id.to_string()),
        outcome: "refused",
        decision_code: code.to_string(),
        request_id: None,
        dispatch_id: None,
    };
    if trigger.enforce_comment_policy {
        if !input.is_pull_request && !input.routing.allow_issue_comments {
            return Ok(refusal(
                "github_issue_comment_denied",
                "issue_comment",
                "issue comments are disabled for runbook routing",
                base_audit("github_issue_comment_denied"),
            ));
        }
        if input.is_pull_request && !input.routing.allow_pull_request_comments {
            return Ok(refusal(
                "github_pull_request_comment_denied",
                "issue_comment",
                "pull request comments are disabled for runbook routing",
                base_audit("github_pull_request_comment_denied"),
            ));
        }
    }
    if !is_admitted_actor(input.actor, input.enrolled_actors, input.routing) {
        return Ok(refusal(
            "github_actor_denied",
            trigger.actor_field,
            "GitHub actor is not allowlisted for runbook routing",
            base_audit("github_actor_denied"),
        ));
    }
    if input.routing.require_push_association
        && !kiln_ci_core::untrusted::author_has_push_access(input.author_association)
    {
        return Ok(refusal(
            "github_outside_contributor_denied",
            trigger.association_field,
            "outside contributors cannot trigger runbook routing",
            base_audit("github_outside_contributor_denied"),
        ));
    }
    if input.is_pull_request
        && let Some(refusal_outcome) =
            verify_pr_origin(input.policy, pr_check, input.issue_number, base_audit)?
    {
        return Ok(refusal_outcome);
    }
    let resolved_target = resolve_rule_target(input.policy, rule.target, rule.target_ref);
    let request_id = deterministic_request_id(
        &trigger.source_key,
        rule.runbook_id,
        rule.mode,
        resolved_target.as_deref(),
    );
    Ok(RoutingOutcome::Matched(RoutingMatch {
        source_key: trigger.source_key,
        request_id,
        trigger_kind: trigger.trigger_kind,
        repository_id: repo_id,
        repository_key,
        issue_number: input.issue_number,
        comment_id: trigger.comment_id,
        label_name: trigger.label_name.map(str::to_string),
        actor: input.actor.login.clone(),
        runbook_id: rule.runbook_id.to_string(),
        mode: rule.mode,
        target: resolved_target,
        params: rule.params.clone(),
        fanout: rule.fanout.cloned(),
    }))
}

fn verify_pr_origin<C: PullRequestOriginCheck, F: Fn(&str) -> RoutingAuditRecord>(
    policy: &ImplementationIssuePolicy,
    pr_check: &mut C,
    pull_request_number: u64,
    make_audit: F,
) -> PortResult<Option<RoutingOutcome>> {
    let head = match pr_check.check_pull_request_head(
        &policy.repository.owner,
        &policy.repository.repository,
        pull_request_number,
    ) {
        Ok(head) => head,
        Err(_) => {
            return Ok(Some(refusal(
                "github_pr_origin_unverified",
                "pull_request.head.repo",
                "pull request head repository could not be verified",
                make_audit("github_pr_origin_unverified"),
            )));
        }
    };
    let Some(repo) = head.repo else {
        return Ok(Some(refusal(
            "github_fork_denied",
            "pull_request.head.repo",
            "pull request head repository is missing or a deleted fork",
            make_audit("github_fork_denied"),
        )));
    };
    let full_name_ok = repo.full_name.as_deref().is_none_or(|full| {
        full.split_once('/').is_some_and(|(o, n)| {
            o.eq_ignore_ascii_case(&policy.repository.owner)
                && n.eq_ignore_ascii_case(&policy.repository.repository)
        })
    });
    let same_repo = !repo.fork
        && repo.id == policy.repository.repository_id
        && repo
            .owner_login
            .eq_ignore_ascii_case(&policy.repository.owner)
        && repo
            .name
            .eq_ignore_ascii_case(&policy.repository.repository)
        && full_name_ok;
    if !same_repo {
        return Ok(Some(refusal(
            "github_fork_denied",
            "pull_request.head.repo",
            "fork pull requests are refused for runbook routing",
            make_audit("github_fork_denied"),
        )));
    }
    Ok(None)
}

fn resolve_rule_target(
    policy: &ImplementationIssuePolicy,
    target: Option<&str>,
    target_ref: Option<&str>,
) -> Option<String> {
    if let Some(target) = target {
        return Some(target.to_string());
    }
    target_ref.map(|reference| {
        format!(
            "{}/{}@{reference}",
            policy.repository.owner, policy.repository.repository
        )
    })
}

fn is_admitted_actor(
    actor: &WireActor,
    enrolled_actors: &BTreeSet<String>,
    routing: &RunbookRoutingPolicy,
) -> bool {
    if actor
        .actor_type
        .as_deref()
        .is_some_and(|kind| !kind.eq_ignore_ascii_case("User"))
    {
        return false;
    }
    valid_routing_actor_login(&actor.login)
        && enrolled_actors.contains(&actor.login)
        && routing.allows_actor(&actor.login)
}

fn repository_matches_policy(policy: &EventPolicy, repo: &WireRepository) -> bool {
    if repo.id == 0
        || repo.id != policy.repository_id
        || !repo.owner.login.eq_ignore_ascii_case(&policy.owner)
        || !repo.name.eq_ignore_ascii_case(&policy.repository)
    {
        return false;
    }
    if let Some(full_name) = &repo.full_name {
        let Some((owner, name)) = full_name.split_once('/') else {
            return false;
        };
        if !owner.eq_ignore_ascii_case(&repo.owner.login) || !name.eq_ignore_ascii_case(&repo.name)
        {
            return false;
        }
    }
    true
}

fn format_repo(repo: &WireRepository) -> String {
    format!(
        "{}/{}",
        sanitize_actor(&repo.owner.login),
        sanitize_actor(&repo.name)
    )
}

pub(super) fn sanitize_actor(value: &str) -> String {
    value
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_ACTOR_BYTES)
        .collect()
}

pub(super) fn refusal(
    code: &'static str,
    field: &'static str,
    message: &'static str,
    audit: RoutingAuditRecord,
) -> RoutingOutcome {
    RoutingOutcome::Refused(RoutingRefusal {
        code,
        field,
        message,
        audit,
    })
}
