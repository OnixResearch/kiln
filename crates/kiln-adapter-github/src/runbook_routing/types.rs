//! Routing outcome, audit, and pull-request origin types plus source-key and reply helpers.

use std::collections::BTreeMap;

use kiln_implementer::runbook_routing::NewAuditEntry;
use kiln_provider_api::PortResult;

use super::policy::*;
use crate::domain;
use crate::implementation::ImplementationIssuePolicy;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PullRequestHeadRepo {
    pub id: u64,
    pub name: String,
    pub full_name: Option<String>,
    pub owner_login: String,
    pub fork: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PullRequestHead {
    pub repo: Option<PullRequestHeadRepo>,
}

pub trait PullRequestOriginCheck {
    fn check_pull_request_head(
        &mut self,
        owner: &str,
        repository: &str,
        pull_request_number: u64,
    ) -> PortResult<PullRequestHead>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RoutingTriggerKind {
    Label,
    Comment,
}

impl RoutingTriggerKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Label => "label",
            Self::Comment => "comment",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoutingAuditRecord {
    pub recorded_at_ms: u64,
    pub repository_id: u64,
    pub repository: String,
    pub actor: String,
    pub trigger_kind: &'static str,
    pub issue_number: u64,
    pub comment_id: Option<u64>,
    pub label_name: Option<String>,
    pub runbook_id: Option<String>,
    pub outcome: &'static str,
    pub decision_code: String,
    pub request_id: Option<String>,
    pub dispatch_id: Option<String>,
}

impl RoutingAuditRecord {
    pub(super) fn to_new_audit_entry(&self) -> NewAuditEntry {
        NewAuditEntry {
            recorded_at_ms: self.recorded_at_ms,
            repository_id: self.repository_id,
            repository: self.repository.clone(),
            actor: self.actor.clone(),
            trigger_kind: self.trigger_kind.to_string(),
            issue_number: self.issue_number,
            comment_id: self.comment_id,
            label_name: self.label_name.clone(),
            runbook_id: self.runbook_id.clone(),
            outcome: self.outcome.to_string(),
            decision_code: self.decision_code.clone(),
            request_id: self.request_id.clone(),
            dispatch_id: self.dispatch_id.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoutingMatch {
    pub source_key: String,
    pub request_id: String,
    pub trigger_kind: RoutingTriggerKind,
    pub repository_id: u64,
    pub repository_key: String,
    pub issue_number: u64,
    pub comment_id: Option<u64>,
    pub label_name: Option<String>,
    pub actor: String,
    pub runbook_id: String,
    pub mode: RunbookRoutingMode,
    pub target: Option<String>,
    pub params: BTreeMap<String, RoutingParamValue>,
    pub fanout: Option<RoutingFanoutOptions>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoutingRefusal {
    pub code: &'static str,
    pub field: &'static str,
    pub message: &'static str,
    pub audit: RoutingAuditRecord,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RoutingOutcome {
    Matched(RoutingMatch),
    Ignored {
        reason: &'static str,
        audit: Option<RoutingAuditRecord>,
    },
    Refused(RoutingRefusal),
}

#[must_use]
pub fn comment_source_key(repo_id: u64, comment_id: u64, runbook_id: &str) -> String {
    format!("comment:{repo_id}:{comment_id}:{runbook_id}")
}

#[must_use]
pub fn label_source_key(repo_id: u64, issue_number: u64, label_name: &str) -> String {
    let label_hash = blake3::hash(label_name.as_bytes()).to_hex();
    format!("label:{repo_id}:{issue_number}:{label_hash}")
}

pub fn ensure_repository_enrolled(
    policy: &ImplementationIssuePolicy,
    enrollment: &kiln_impl_core::Enrollment,
) -> PortResult<()> {
    if !enrollment.repositories.contains(&policy.repository_key()) {
        return Err(domain(
            "implementation_unenrolled",
            "work.enrollment",
            "repository or actor is not enrolled for implementation",
        ));
    }
    Ok(())
}

#[must_use]
pub fn deterministic_request_id(
    source_key: &str,
    runbook_id: &str,
    mode: RunbookRoutingMode,
    target: Option<&str>,
) -> String {
    let mut hasher = blake3::Hasher::new();
    for part in [
        "kiln.github.runbook-route.v1",
        source_key,
        runbook_id,
        mode.as_str(),
        target.unwrap_or(""),
    ] {
        hasher.update(&(part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    format!("gh-rb-{}", hasher.finalize().to_hex())
}

#[must_use]
pub fn reply_marker(request_id: &str) -> String {
    format!("<!-- kiln-runbook-dispatch:{request_id} -->")
}

/// Format a concise GitHub issue/PR status reply from validated bounded
/// identifiers only. Never echoes credentials, tokens, params, paths, or logs.
pub fn format_runbook_reply_comment(
    console_base_url: Option<&str>,
    runbook_id: &str,
    mode: RunbookRoutingMode,
    dispatch_id: &str,
    target: Option<&str>,
    source_revision: Option<&str>,
    request_id: &str,
) -> PortResult<String> {
    if !valid_runbook_id(runbook_id)
        || !valid_safe_id(dispatch_id)
        || !valid_safe_id(request_id)
        || target.is_some_and(|t| !valid_target_spec(t))
        || source_revision.is_some_and(|rev| !valid_safe_id(rev))
    {
        return Err(domain(
            "github_comment_reply_invalid",
            "reply",
            "runbook reply contains invalid identifiers",
        ));
    }
    if let Some(base) = console_base_url {
        validate_console_base_url(base)?;
    }
    let marker = reply_marker(request_id);
    let body = match mode {
        RunbookRoutingMode::Dispatch => {
            let detail = match (target, source_revision) {
                (Some(t), Some(rev)) => format!(" (target `{t}`, revision `{rev}`)"),
                (Some(t), None) => format!(" (target `{t}`)"),
                (None, Some(rev)) => format!(" (revision `{rev}`)"),
                (None, None) => String::new(),
            };
            match console_base_url {
                Some(base) => format!(
                    "Kiln dispatched runbook `{runbook_id}` as run `{dispatch_id}`{detail}: {base}/?page=runs&run={dispatch_id}&view=pipeline\n{marker}"
                ),
                None => format!(
                    "Kiln dispatched runbook `{runbook_id}` as run `{dispatch_id}`{detail}.\n{marker}"
                ),
            }
        }
        RunbookRoutingMode::Fanout => match console_base_url {
            Some(base) => format!(
                "Kiln dispatched runbook `{runbook_id}` as fan-out `{dispatch_id}`: {base}/?page=runbooks&runbook={runbook_id}&fanout={dispatch_id}\n{marker}"
            ),
            None => format!(
                "Kiln dispatched runbook `{runbook_id}` as fan-out `{dispatch_id}`.\n{marker}"
            ),
        },
    };
    Ok(body)
}

fn valid_safe_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}
