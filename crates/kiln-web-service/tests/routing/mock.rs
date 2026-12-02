use hmac::Mac as _;

const MAX_POSTED_COMMENTS: usize = 64;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sign(
    body: &[u8],
    event: &str,
    delivery: &str,
) -> super::TestResult<kiln_adapter_github::events::DeliveryHeaders> {
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(super::WEBHOOK_SECRET)?;
    mac.update(body);
    Ok(kiln_adapter_github::events::DeliveryHeaders {
        delivery: delivery.to_string(),
        event: event.to_string(),
        signature: format!("sha256={}", hex(&mac.finalize().into_bytes())),
    })
}

pub struct LoopbackGithub {
    pub pr_heads:
        std::collections::BTreeMap<u64, kiln_adapter_github::runbook_routing::PullRequestHead>,
    pub posted_comments: Vec<(u64, String)>,
    pub polled_comments: Vec<kiln_adapter_github::comments::IssueCommentPollRecord>,
    pub next_id: u64,
}

pub fn default_stub() -> LoopbackGithub {
    LoopbackGithub {
        pr_heads: std::collections::BTreeMap::from([
            (
                13,
                kiln_adapter_github::runbook_routing::PullRequestHead {
                    repo: Some(kiln_adapter_github::runbook_routing::PullRequestHeadRepo {
                        id: 42,
                        name: "kiln".into(),
                        full_name: Some("OnixResearch/kiln".into()),
                        owner_login: "OnixResearch".into(),
                        fork: false,
                    }),
                },
            ),
            (
                14,
                kiln_adapter_github::runbook_routing::PullRequestHead {
                    repo: Some(kiln_adapter_github::runbook_routing::PullRequestHeadRepo {
                        id: 999,
                        name: "kiln".into(),
                        full_name: Some("stranger/kiln".into()),
                        owner_login: "stranger".into(),
                        fork: true,
                    }),
                },
            ),
        ]),
        posted_comments: Vec::new(),
        polled_comments: vec![kiln_adapter_github::comments::IssueCommentPollRecord {
            comment_id: 3001,
            issue_number: 12,
            body: "/runbook granted-mutating".into(),
            actor: "maintainer".into(),
            actor_type: Some("User".into()),
            author_association: Some("COLLABORATOR".into()),
            created_at_ms: 3,
            updated_at_ms: 3,
            is_pull_request: false,
        }],
        next_id: 0,
    }
}

impl kiln_adapter_github::runbook_routing::PullRequestOriginCheck for LoopbackGithub {
    fn check_pull_request_head(
        &mut self,
        _owner: &str,
        _repository: &str,
        pull_request_number: u64,
    ) -> kiln_provider_api::PortResult<kiln_adapter_github::runbook_routing::PullRequestHead> {
        Ok(self
            .pr_heads
            .get(&pull_request_number)
            .cloned()
            .unwrap_or(kiln_adapter_github::runbook_routing::PullRequestHead { repo: None }))
    }
}

impl kiln_adapter_github::comments::GithubCommentPort for LoopbackGithub {
    fn list_issue_comments(
        &mut self,
        _owner: &str,
        _repository: &str,
        _since_ms: u64,
        page: u32,
        _per_page: u8,
    ) -> kiln_provider_api::PortResult<kiln_adapter_github::comments::IssueCommentPollPage> {
        Ok(kiln_adapter_github::comments::IssueCommentPollPage {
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
        _page: u32,
        _per_page: u8,
    ) -> kiln_provider_api::PortResult<kiln_adapter_github::comments::IssueRoutingPollPage> {
        Ok(kiln_adapter_github::comments::IssueRoutingPollPage {
            records: Vec::new(),
            next_page: None,
        })
    }

    fn post_issue_comment(
        &mut self,
        _owner: &str,
        _repository: &str,
        issue_number: u64,
        body: &str,
    ) -> kiln_provider_api::PortResult<kiln_adapter_github::comments::PostedIssueComment> {
        self.next_id = self.next_id.saturating_add(1);
        if self.posted_comments.len() < MAX_POSTED_COMMENTS {
            self.posted_comments.push((issue_number, body.to_string()));
        }
        Ok(kiln_adapter_github::comments::PostedIssueComment {
            comment_id: self.next_id,
        })
    }

    fn find_issue_comment_by_marker(
        &mut self,
        _owner: &str,
        _repository: &str,
        issue_number: u64,
        marker: &str,
    ) -> kiln_provider_api::PortResult<Option<kiln_adapter_github::comments::PostedIssueComment>>
    {
        Ok(self
            .posted_comments
            .iter()
            .enumerate()
            .find(|(_, (num, body))| *num == issue_number && body.contains(marker))
            .map(
                |(idx, _)| kiln_adapter_github::comments::PostedIssueComment {
                    comment_id: u64::try_from(idx).map_or(1, |n| n.saturating_add(1)),
                },
            ))
    }
}
