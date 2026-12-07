//! Runbook routing tests: shared fixtures and mocks.

use std::collections::{BTreeMap, BTreeSet};

use kiln_implementer::runbook_routing::RunbookRoutingStore;
use kiln_provider_api::{PortFailure, PortResult};

use super::admit::*;
use super::drain::*;
use super::policy::*;
use super::types::*;
use crate::comments::GithubCommentPort;
use crate::comments::{
    GithubCommentClient, IssueCommentPollPage, IssueCommentPollRecord, IssueRoutingPollPage,
    IssueRoutingPollRecord, PostedIssueComment,
};
use crate::events::{DeliveryHeaders, EventPolicy};
use crate::implementation::ImplementationIssuePolicy;
use crate::runbook_dispatch::{
    RunbookDispatchOutcome, RunbookDispatchPayload, RunbookDispatchPort, RunbookFanoutOutcome,
    RunbookFanoutPayload, WebDispatchConfig, WebRunbookDispatchClient,
};
use crate::secret::ResolvedSecret;
use crate::{domain, infrastructure};
use hmac::{Hmac, Mac};
use kiln_impl_core::{AcceptanceObligation, TerminalPolicy, WorkBudget};
use kiln_provider_api::InfrastructureFailure;
use kiln_types::ContentId;
use sha2::Sha256;
use std::io::Write;
use std::net::TcpListener;

const SECRET: &[u8] = b"routing-webhook-secret-token";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sign(body: &[u8], event: &str, delivery: &str) -> DeliveryHeaders {
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET).unwrap_or_else(|_| unreachable!());
    mac.update(body);
    DeliveryHeaders {
        delivery: delivery.to_string(),
        event: event.to_string(),
        signature: format!("sha256={}", hex(&mac.finalize().into_bytes())),
    }
}

fn routing_policy() -> ImplementationIssuePolicy {
    ImplementationIssuePolicy {
        repository: EventPolicy {
            owner: "OnixResearch".to_string(),
            repository: "kiln".to_string(),
            repository_id: 42,
            allow_fork_pull_requests: false,
            untrusted_pull_requests: Default::default(),
        },
        project: "kiln".to_string(),
        base: None,
        requested_outcome: "implement".to_string(),
        acceptance: vec![AcceptanceObligation {
            id: "accepted".to_string(),
            statement: "verified".to_string(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["crates".to_string()],
        permitted_effects: BTreeSet::from(["write_source".to_string()]),
        verification_profile: ContentId::from_blake3_hex("a".repeat(64))
            .unwrap_or_else(|_| unreachable!()),
        budget: WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        selection: None,
        runbook_routing: Some(RunbookRoutingPolicy {
            allowed_actors: vec!["maintainer".to_string()],
            allow_issue_comments: true,
            allow_pull_request_comments: true,
            require_push_association: true,
            console_base_url: Some("https://kiln.example.invalid".to_string()),
            labels: vec![
                LabelRunbookRoute {
                    label: "runbook:flake-update".to_string(),
                    runbook_id: "flake-update".to_string(),
                    target: None,
                    target_ref: Some("refs/heads/main".to_string()),
                    params: BTreeMap::from([(
                        "dry_run".to_string(),
                        RoutingParamValue::Bool(false),
                    )]),
                    mode: RunbookRoutingMode::Dispatch,
                    fanout: None,
                },
                LabelRunbookRoute {
                    label: "runbook:fleet-check".to_string(),
                    runbook_id: "fleet-check".to_string(),
                    target: None,
                    target_ref: None,
                    params: BTreeMap::new(),
                    mode: RunbookRoutingMode::Fanout,
                    fanout: Some(RoutingFanoutOptions {
                        targets: vec!["OnixResearch/kiln@refs/heads/main".to_string()],
                        target_globs: Vec::new(),
                        max_concurrency: Some(2),
                        budget_cap: Some(8),
                        claim_policy: Some(RoutingClaimPolicy::Refuse),
                        scope_path: Some("crates/kiln-core".to_string()),
                    }),
                },
            ],
            commands: vec![CommandRunbookRoute {
                command: "flake-update".to_string(),
                runbook_id: "flake-update".to_string(),
                target: Some("OnixResearch/kiln@refs/heads/main".to_string()),
                target_ref: None,
                params: BTreeMap::from([(
                    "secret_path".to_string(),
                    RoutingParamValue::Text("flake.lock".to_string()),
                )]),
                mode: RunbookRoutingMode::Dispatch,
                fanout: None,
            }],
        }),
    }
}

fn enrolled() -> BTreeSet<String> {
    BTreeSet::from(["maintainer".to_string()])
}

fn enrollment() -> kiln_impl_core::Enrollment {
    kiln_impl_core::Enrollment {
        repositories: BTreeSet::from(["onixresearch/kiln".to_string()]),
        actors: enrolled(),
    }
}

struct MockGithub {
    pr_head: PortResult<PullRequestHead>,
    polled_comments: Vec<IssueCommentPollRecord>,
    polled_issues: Vec<IssueRoutingPollRecord>,
    posted_comments: Vec<(u64, String)>,
    next_comment_id: u64,
    fail_post_unknown: bool,
    fail_post_timed_out: bool,
    persist_on_ambiguous_post: bool,
    fail_find_marker: bool,
    fail_list_comments: bool,
    reconcile_found: Option<PostedIssueComment>,
}

impl MockGithub {
    fn same_repo() -> Self {
        Self {
            pr_head: Ok(PullRequestHead {
                repo: Some(PullRequestHeadRepo {
                    id: 42,
                    name: "kiln".to_string(),
                    full_name: Some("OnixResearch/kiln".to_string()),
                    owner_login: "OnixResearch".to_string(),
                    fork: false,
                }),
            }),
            polled_comments: Vec::new(),
            polled_issues: Vec::new(),
            posted_comments: Vec::new(),
            next_comment_id: 900,
            fail_post_unknown: false,
            fail_post_timed_out: false,
            persist_on_ambiguous_post: false,
            fail_find_marker: false,
            fail_list_comments: false,
            reconcile_found: None,
        }
    }
}

impl PullRequestOriginCheck for MockGithub {
    fn check_pull_request_head(
        &mut self,
        _owner: &str,
        _repository: &str,
        _pull_request_number: u64,
    ) -> PortResult<PullRequestHead> {
        self.pr_head.clone()
    }
}

impl GithubCommentPort for MockGithub {
    fn list_issue_comments(
        &mut self,
        _owner: &str,
        _repository: &str,
        _since_ms: u64,
        page: u32,
        _per_page: u8,
    ) -> PortResult<IssueCommentPollPage> {
        if self.fail_list_comments {
            return Err(infrastructure(
                "github_comment_poll_unexpected",
                "list_issue_comments should not be called",
            ));
        }
        Ok(IssueCommentPollPage {
            records: if page == 1 {
                self.polled_comments.clone()
            } else {
                Vec::new()
            },
            next_page: None,
        })
    }

    fn list_issues_for_routing(
        &mut self,
        _owner: &str,
        _repository: &str,
        _since_ms: u64,
        page: u32,
        _per_page: u8,
    ) -> PortResult<IssueRoutingPollPage> {
        Ok(IssueRoutingPollPage {
            records: if page == 1 {
                self.polled_issues.clone()
            } else {
                Vec::new()
            },
            next_page: None,
        })
    }

    fn post_issue_comment(
        &mut self,
        _owner: &str,
        _repository: &str,
        issue_number: u64,
        body: &str,
    ) -> PortResult<PostedIssueComment> {
        if self.fail_post_unknown {
            if self.persist_on_ambiguous_post {
                self.next_comment_id += 1;
                self.posted_comments.push((issue_number, body.to_string()));
            }
            return Err(PortFailure::Unknown(InfrastructureFailure {
                code: "github_comment_transport_unknown".to_string(),
                message: "ambiguous".to_string(),
            }));
        }
        if self.fail_post_timed_out {
            if self.persist_on_ambiguous_post {
                self.next_comment_id += 1;
                self.posted_comments.push((issue_number, body.to_string()));
            }
            return Err(PortFailure::TimedOut(InfrastructureFailure {
                code: "github_comment_timed_out".to_string(),
                message: "timed out".to_string(),
            }));
        }
        self.next_comment_id += 1;
        self.posted_comments.push((issue_number, body.to_string()));
        Ok(PostedIssueComment {
            comment_id: self.next_comment_id,
        })
    }

    fn find_issue_comment_by_marker(
        &mut self,
        _owner: &str,
        _repository: &str,
        _issue_number: u64,
        marker: &str,
    ) -> PortResult<Option<PostedIssueComment>> {
        if self.fail_find_marker {
            return Err(infrastructure("github_comment_http_status", "HTTP 500"));
        }
        if let Some(found) = &self.reconcile_found {
            return Ok(Some(found.clone()));
        }
        Ok(self
            .posted_comments
            .iter()
            .enumerate()
            .find(|(_, (_, body))| body.contains(marker))
            .map(|(idx, _)| PostedIssueComment {
                comment_id: 901 + idx as u64,
            }))
    }
}

#[derive(Default)]
struct MockDispatcher {
    dispatches: Vec<(String, RunbookDispatchPayload)>,
    fanouts: Vec<(String, RunbookFanoutPayload)>,
    force_grant_denied: bool,
}

impl RunbookDispatchPort for MockDispatcher {
    fn dispatch_runbook(
        &mut self,
        runbook_id: &str,
        payload: &RunbookDispatchPayload,
    ) -> PortResult<RunbookDispatchOutcome> {
        if self.force_grant_denied {
            return Err(domain(
                "runbook_grant_required",
                "grant",
                "mutating runbook grant required",
            ));
        }
        self.dispatches
            .push((runbook_id.to_string(), payload.clone()));
        Ok(RunbookDispatchOutcome {
            request_id: payload.request_id.clone(),
            replayed: false,
            runbook_id: runbook_id.to_string(),
            target: payload.target.clone(),
            source_revision: "1111111111111111111111111111111111111111".to_string(),
            run_id: format!("web-run-{}", self.dispatches.len()),
        })
    }

    fn dispatch_fanout(
        &mut self,
        runbook_id: &str,
        payload: &RunbookFanoutPayload,
    ) -> PortResult<RunbookFanoutOutcome> {
        self.fanouts.push((runbook_id.to_string(), payload.clone()));
        Ok(RunbookFanoutOutcome {
            request_id: payload.request_id.clone(),
            replayed: false,
            fanout_id: format!("rb-fanout-{}", self.fanouts.len()),
        })
    }
}

mod admission;
mod concurrency;
mod drain_poll;
mod reliability;
