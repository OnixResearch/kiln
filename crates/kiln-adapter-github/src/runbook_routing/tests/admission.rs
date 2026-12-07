//! Grammar, policy validation, and admission/security refusal tests.

use super::*;

#[test]
fn parse_runbook_comment_command_enforces_exact_grammar() {
    assert_eq!(
        parse_runbook_comment_command("/runbook flake-update"),
        Some("flake-update")
    );
    assert_eq!(
        parse_runbook_comment_command("  \n/runbook\tflake-update \r\n"),
        Some("flake-update")
    );
    for rejected in [
        "",
        "/runbook",
        "/runbook   ",
        "/runbook\nflake-update",
        "/runbook flake-update --target evil@main",
        "/runbook flake-update please",
        "Please run\n/runbook flake-update",
        "/runbook flake-update\nnext line",
        "/runbook-extra flake-update",
        "/runbook Bad_Id",
        "/runbook 123abc",
    ] {
        assert_eq!(parse_runbook_comment_command(rejected), None, "{rejected}");
    }
}

#[test]
fn policy_validation_rejects_invalid_runbook_routing_configs() {
    let mut bad = routing_policy();
    bad.runbook_routing
        .as_mut()
        .unwrap_or_else(|| unreachable!())
        .require_push_association = false;
    assert!(bad.validate().is_err());

    let mut bad = routing_policy();
    bad.runbook_routing
        .as_mut()
        .unwrap_or_else(|| unreachable!())
        .allowed_actors = vec!["*".to_string()];
    assert!(bad.validate().is_err());

    let mut bad = routing_policy();
    bad.runbook_routing
        .as_mut()
        .unwrap_or_else(|| unreachable!())
        .allowed_actors = vec!["dependabot[bot]".to_string()];
    assert!(bad.validate().is_err());

    let mut bad = routing_policy();
    bad.runbook_routing
        .as_mut()
        .unwrap_or_else(|| unreachable!())
        .allowed_actors = vec!["dependabot[BOT]".to_string()];
    assert!(bad.validate().is_err());

    let mut bad = routing_policy();
    bad.runbook_routing
        .as_mut()
        .unwrap_or_else(|| unreachable!())
        .console_base_url = Some("http://kiln.example.invalid".to_string());
    assert!(bad.validate().is_err());

    let mut bad = routing_policy();
    bad.runbook_routing
        .as_mut()
        .unwrap_or_else(|| unreachable!())
        .console_base_url = Some("https://kiln.example.invalid/?q=1".to_string());
    assert!(bad.validate().is_err());

    let mut bad = routing_policy();
    bad.runbook_routing
        .as_mut()
        .unwrap_or_else(|| unreachable!())
        .console_base_url = Some("https://kiln.example.invalid/a//b".to_string());
    assert!(bad.validate().is_err());
}

#[test]
fn label_and_comment_routing_admit_and_ignore_expected_events() {
    let policy = routing_policy();
    let actors = enrolled();
    let mut gh = MockGithub::same_repo();

    // 1. Open issue + mapped dispatch label -> Matched
    let label_body = serde_json::to_vec(&serde_json::json!({
        "action": "labeled",
        "repository": {"id": 42, "name": "kiln", "full_name": "OnixResearch/kiln", "owner": {"login": "OnixResearch"}},
        "sender": {"login": "maintainer", "type": "User"},
        "label": {"name": "runbook:flake-update"},
        "issue": {
            "number": 10,
            "state": "open",
            "updated_at": "2026-11-11T10:00:00Z",
            "author_association": "MEMBER"
        }
    }))
    .unwrap_or_else(|_| unreachable!());
    let outcome = admit_runbook_routing_event(
        &policy,
        &actors,
        &sign(
            &label_body,
            "issues",
            "00000000-0000-0000-0000-000000000001",
        ),
        &label_body,
        SECRET,
        &mut gh,
        100,
    )
    .unwrap_or_else(|_| unreachable!());
    let RoutingOutcome::Matched(matched) = outcome else {
        unreachable!("expected Matched, got {outcome:?}");
    };
    assert_eq!(matched.runbook_id, "flake-update");
    assert_eq!(matched.mode, RunbookRoutingMode::Dispatch);
    assert_eq!(
        matched.target.as_deref(),
        Some("OnixResearch/kiln@refs/heads/main")
    );
    assert!(matched.request_id.starts_with("gh-rb-"));
    assert_eq!(matched.request_id.len(), 70);

    // 2. Non-fork PR comment `/runbook flake-update` -> Matched
    let pr_comment = serde_json::to_vec(&serde_json::json!({
        "action": "created",
        "repository": {"id": 42, "name": "kiln", "full_name": "OnixResearch/kiln", "owner": {"login": "OnixResearch"}},
        "sender": {"login": "maintainer", "type": "User"},
        "issue": {
            "number": 11,
            "state": "open",
            "updated_at": "2026-11-11T10:01:00Z",
            "pull_request": {"url": "https://api.github.com/repos/OnixResearch/kiln/pulls/11"}
        },
        "comment": {
            "id": 777,
            "body": "  /runbook flake-update  ",
            "user": {"login": "maintainer", "type": "User"},
            "author_association": "OWNER"
        }
    }))
    .unwrap_or_else(|_| unreachable!());
    let outcome = admit_runbook_routing_event(
        &policy,
        &actors,
        &sign(
            &pr_comment,
            "issue_comment",
            "00000000-0000-0000-0000-000000000002",
        ),
        &pr_comment,
        SECRET,
        &mut gh,
        101,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(matches!(outcome, RoutingOutcome::Matched(_)));

    // 3. Ignored cases: unmapped label, edited comment, prose around command, closed issue
    let ignored_bodies = [
        (
            "issues",
            serde_json::json!({
                "action": "labeled",
                "repository": {"id": 42, "name": "kiln", "owner": {"login": "OnixResearch"}},
                "sender": {"login": "maintainer"},
                "label": {"name": "triage"},
                "issue": {"number": 10, "state": "open", "updated_at": "2026-11-11T10:00:00Z", "author_association": "OWNER"}
            }),
        ),
        (
            "issues",
            serde_json::json!({
                "action": "labeled",
                "repository": {"id": 42, "name": "kiln", "owner": {"login": "OnixResearch"}},
                "sender": {"login": "maintainer"},
                "label": {"name": "runbook:flake-update"},
                "issue": {"number": 10, "state": "closed", "updated_at": "2026-11-11T10:00:00Z", "author_association": "OWNER"}
            }),
        ),
        (
            "issue_comment",
            serde_json::json!({
                "action": "edited",
                "repository": {"id": 42, "name": "kiln", "owner": {"login": "OnixResearch"}},
                "sender": {"login": "maintainer"},
                "issue": {"number": 10, "state": "open", "updated_at": "2026-11-11T10:00:00Z"},
                "comment": {"id": 888, "body": "/runbook flake-update", "user": {"login": "maintainer"}, "author_association": "OWNER"}
            }),
        ),
        (
            "issue_comment",
            serde_json::json!({
                "action": "created",
                "repository": {"id": 42, "name": "kiln", "owner": {"login": "OnixResearch"}},
                "sender": {"login": "stranger"},
                "issue": {"number": 10, "state": "open", "updated_at": "2026-11-11T10:00:00Z"},
                "comment": {"id": 889, "body": "please /runbook flake-update --flag", "user": {"login": "stranger"}, "author_association": "NONE"}
            }),
        ),
        (
            "issue_comment",
            serde_json::json!({
                "action": "created",
                "repository": {"id": 42, "name": "kiln", "owner": {"login": "OnixResearch"}},
                "sender": {"login": "maintainer"},
                "issue": {"number": 10, "state": "open", "updated_at": "2026-11-11T10:00:00Z"},
                "comment": {"id": 890, "body": "/runbook unknown-id", "user": {"login": "maintainer"}, "author_association": "OWNER"}
            }),
        ),
    ];
    for (idx, (event, json_val)) in ignored_bodies.into_iter().enumerate() {
        let bytes = serde_json::to_vec(&json_val).unwrap_or_else(|_| unreachable!());
        let delivery = format!("00000000-0000-0000-0000-00000000001{idx}");
        let outcome = admit_runbook_routing_event(
            &policy,
            &actors,
            &sign(&bytes, event, &delivery),
            &bytes,
            SECRET,
            &mut gh,
            102,
        )
        .unwrap_or_else(|_| unreachable!());
        assert!(
            matches!(outcome, RoutingOutcome::Ignored { .. }),
            "case {idx} should be Ignored, got {outcome:?}"
        );
    }
}

#[test]
fn security_refusals_cover_repo_actor_outside_contributor_and_forks() {
    let policy = routing_policy();
    let actors = enrolled();
    let mut gh = MockGithub::same_repo();

    let comment_payload = |repo_id: u64,
                           sender: &str,
                           user: &str,
                           assoc: Option<&str>,
                           is_pr: bool| {
        serde_json::to_vec(&serde_json::json!({
            "action": "created",
            "repository": {"id": repo_id, "name": "kiln", "full_name": "OnixResearch/kiln", "owner": {"login": "OnixResearch"}},
            "sender": {"login": sender, "type": "User"},
            "issue": {
                "number": 15,
                "state": "open",
                "updated_at": "2026-11-11T10:00:00Z",
                "pull_request": if is_pr { serde_json::json!({}) } else { serde_json::Value::Null }
            },
            "comment": {
                "id": 999,
                "body": "/runbook flake-update",
                "user": {"login": user, "type": "User"},
                "author_association": assoc
            }
        }))
        .unwrap_or_else(|_| unreachable!())
    };

    // Wrong repository
    let body = comment_payload(999, "maintainer", "maintainer", Some("OWNER"), false);
    let outcome = admit_runbook_routing_event(
        &policy,
        &actors,
        &sign(
            &body,
            "issue_comment",
            "00000000-0000-0000-0000-000000000021",
        ),
        &body,
        SECRET,
        &mut gh,
        200,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(
        matches!(outcome, RoutingOutcome::Refused(r) if r.code == "github_repository_mismatch")
    );

    // Non-allowlisted actor
    let body = comment_payload(42, "outsider", "outsider", Some("COLLABORATOR"), false);
    let outcome = admit_runbook_routing_event(
        &policy,
        &actors,
        &sign(
            &body,
            "issue_comment",
            "00000000-0000-0000-0000-000000000022",
        ),
        &body,
        SECRET,
        &mut gh,
        201,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(matches!(outcome, RoutingOutcome::Refused(r) if r.code == "github_actor_denied"));

    // Sender != comment.user
    let body = comment_payload(42, "maintainer", "outsider", Some("OWNER"), false);
    let outcome = admit_runbook_routing_event(
        &policy,
        &actors,
        &sign(
            &body,
            "issue_comment",
            "00000000-0000-0000-0000-000000000023",
        ),
        &body,
        SECRET,
        &mut gh,
        202,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(matches!(outcome, RoutingOutcome::Refused(r) if r.code == "github_actor_denied"));

    // Outside contributor (NONE / CONTRIBUTOR / None)
    for assoc in [
        Some("NONE"),
        Some("CONTRIBUTOR"),
        Some("FIRST_TIME_CONTRIBUTOR"),
        None,
    ] {
        let body = comment_payload(42, "maintainer", "maintainer", assoc, false);
        let outcome = admit_runbook_routing_event(
            &policy,
            &actors,
            &sign(
                &body,
                "issue_comment",
                "00000000-0000-0000-0000-000000000024",
            ),
            &body,
            SECRET,
            &mut gh,
            203,
        )
        .unwrap_or_else(|_| unreachable!());
        assert!(
            matches!(outcome, RoutingOutcome::Refused(ref r) if r.code == "github_outside_contributor_denied"),
            "assoc {assoc:?} got {outcome:?}"
        );
    }

    // Fork PR refused
    gh.pr_head = Ok(PullRequestHead {
        repo: Some(PullRequestHeadRepo {
            id: 9999,
            name: "kiln".to_string(),
            full_name: Some("stranger/kiln".to_string()),
            owner_login: "stranger".to_string(),
            fork: true,
        }),
    });
    let body = comment_payload(42, "maintainer", "maintainer", Some("OWNER"), true);
    let outcome = admit_runbook_routing_event(
        &policy,
        &actors,
        &sign(
            &body,
            "issue_comment",
            "00000000-0000-0000-0000-000000000025",
        ),
        &body,
        SECRET,
        &mut gh,
        204,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(matches!(outcome, RoutingOutcome::Refused(r) if r.code == "github_fork_denied"));

    // PR origin lookup failure fails closed
    gh.pr_head = Err(infrastructure("github_comment_transport", "lookup failed"));
    let outcome = admit_runbook_routing_event(
        &policy,
        &actors,
        &sign(
            &body,
            "issue_comment",
            "00000000-0000-0000-0000-000000000026",
        ),
        &body,
        SECRET,
        &mut gh,
        205,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(
        matches!(outcome, RoutingOutcome::Refused(r) if r.code == "github_pr_origin_unverified")
    );
}
