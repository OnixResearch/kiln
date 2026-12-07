//! Behavioral tests for review semantics.
mod approvals_threads;
mod authorship;
mod evidence_classes;
mod interface_lifecycle;
mod ownership_integration;
mod queries_maintenance;
mod typed_checks;

use super::*;
use alloc::format;
use alloc::vec;
use evidence_classes::evidence_item;
use ownership_integration::integration_facts;

trait Required<T> {
    fn required(self) -> ReviewResult<T>;
}
impl<T> Required<T> for Option<T> {
    fn required(self) -> ReviewResult<T> {
        self.ok_or_else(|| ReviewError {
            code: "missing_fixture".into(),
            message: "expected test fixture value".into(),
        })
    }
}
impl<T> Required<T> for ReviewResult<T> {
    fn required(self) -> ReviewResult<T> {
        self
    }
}

fn facts() -> Facts {
    Facts {
        now_ms: 0,
        event_id: String::new(),
        policy: Some(Policy {
            id: "policy-1".into(),
            eligible_reviewers: ["bob".into(), "carol".into()].into_iter().collect(),
            submitters: ["alice".into()].into_iter().collect(),
            minimum_approvals: 1,
            require_ci: true,
            ownership: OwnershipPolicy::default(),
            optional_ci: Vec::new(),
            agent_votes: AgentVotes::Advisory,

            required_checks: Vec::new(),
        }),
        source: Some(SourceFact {
            project: "project".into(),
            repository: "source-repository".into(),
            target_ref: "refs/heads/main".into(),
            commit: "commit-c".into(),
            base: "base".into(),
            current_target: "base".into(),
            immutable: true,
            target_contains_commit: false,
            target_is_ancestor: true,
            target_ancestors: BTreeSet::new(),
            changed_files: None,
        }),
        ci: vec![CiFact {
            project: "project".into(),
            repository: "source-repository".into(),
            revision: "commit-c".into(),
            run_id: "run-1".into(),
            ordinal: 1,
            success: true,
            full_run: true,
            clean: true,
            scope_identity: None,
            terminal: true,
            untrusted: None,

            checks: Vec::new(),
        }],
        anchors: vec![Anchor {
            revision: "c-r1".into(),
            base_commit: "base".into(),
            file: "src/lib.rs".into(),
            side: Side::Revision,
            start_line: 2,
            end_line: 3,
        }],
        integration: None,
        ci_required: None,
        hunks: None,
        agents: BTreeSet::new(),
        agent_identities: BTreeMap::new(),
    }
}
fn send(
    state: &mut ReviewState,
    facts: &mut Facts,
    actor: &str,
    mut command: Command,
) -> ReviewResult<()> {
    facts.now_ms += 1;
    facts.event_id = format!("event-{}", facts.now_ms);
    match &mut command {
        Command::Create { revision, .. } | Command::Upload { revision, .. } => {
            revision.created_ms = facts.now_ms
        }
        Command::RecordMaintenance { outcome, .. } => outcome.created_ms = facts.now_ms,
        _ => {}
    }
    apply(state, actor, command, facts)
}
fn revision(id: &str, number: u32, commit: &str) -> Revision {
    Revision {
        id: id.into(),
        number,
        commit: commit.into(),
        base: "base".into(),
        files: vec!["src/lib.rs".into()],
        author: "alice".into(),
        created_ms: 0,
        authorship: Authorship::Undeclared,
        submitted_by: None,
        session_traces: None,
    }
}
// r[verify kiln.review.session_traces.scenario.authority]
#[test]
fn session_traces_admit_only_exact_binding_and_do_not_change_checklist() -> ReviewResult<()> {
    let (mut state, mut facts) = setup()?;
    facts.source.as_mut().required()?.commit = "next-commit".into();
    let digest = crate::types::ContentId::from_blake3_hex("a".repeat(64))
        .unwrap_or_else(|error| unreachable!("fixture: {error:?}"));
    let pointer = SessionTraceIdentity::new("next-commit", &digest, "session-1".into(), None)?;
    let observation = RevisionSessionTraces {
        commit: "next-commit".into(),
        note_digest: Some(digest),
        observation: SessionTraceStatus::Attached {
            traces: vec![pointer],
        },
    };
    let mut next = revision("c-r2", 2, "next-commit");
    next.session_traces = Some(observation.clone());
    let mut plain_state = state.clone();
    let mut plain_facts = facts.clone();
    let mut plain = next.clone();
    plain.session_traces = None;
    send(
        &mut plain_state,
        &mut plain_facts,
        "alice",
        Command::Upload {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            revision: plain,
        },
    )?;
    let before = state.clone();
    let mut invalid = next.clone();
    invalid.session_traces.as_mut().required()?.commit = "other-commit".into();
    assert!(
        send(
            &mut state,
            &mut facts,
            "alice",
            Command::Upload {
                change: "c".into(),
                expected_revision: "c-r1".into(),
                revision: invalid,
            }
        )
        .is_err()
    );
    assert_eq!(state, before);
    send(
        &mut state,
        &mut facts,
        "alice",
        Command::Upload {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            revision: next,
        },
    )?;
    assert_eq!(
        checklist(&state, "c", &facts)?,
        checklist(&plain_state, "c", &plain_facts)?
    );
    Ok(())
}

fn create(state: &mut ReviewState, facts: &mut Facts, id: &str) -> ReviewResult<()> {
    facts.source.as_mut().required()?.commit = format!("commit-{id}");
    send(
        state,
        facts,
        "alice",
        Command::Create {
            id: id.into(),
            project: "project".into(),
            repository: "source-repository".into(),
            target_ref: "refs/heads/main".into(),
            title: format!("Review {id}"),
            description: "Fix behavior".into(),
            wip: false,
            revision: revision(&format!("{id}-r1"), 1, &format!("commit-{id}")),
        },
    )
    .required()?;
    Ok(())
}
fn setup() -> ReviewResult<(ReviewState, Facts)> {
    let mut state = ReviewState::default();
    let mut facts = facts();
    create(&mut state, &mut facts, "c")?;
    for principal in ["bob", "carol"] {
        send(
            &mut state,
            &mut facts,
            "alice",
            Command::SetReviewer {
                change: "c".into(),
                expected_revision: "c-r1".into(),
                principal: principal.into(),
                role: Some(ReviewerRole::Reviewer),
            },
        )
        .required()?;
    }
    Ok((state, facts))
}
fn vote(
    state: &mut ReviewState,
    facts: &mut Facts,
    actor: &str,
    value: VoteValue,
) -> ReviewResult<()> {
    send(
        state,
        facts,
        actor,
        Command::Vote {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            value,
        },
    )
}
fn prepare(state: &mut ReviewState, facts: &mut Facts, id: &str) -> ReviewResult<()> {
    send(
        state,
        facts,
        "alice",
        Command::PrepareSubmit {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            candidate_id: id.into(),
        },
    )
}
fn record(
    state: &mut ReviewState,
    facts: &mut Facts,
    candidate: &str,
    target: &str,
) -> ReviewResult<()> {
    send(
        state,
        facts,
        "alice",
        Command::RecordSubmit {
            change: "c".into(),
            expected_revision: "c-r1".into(),
            candidate_id: candidate.into(),
            expected_target: target.into(),
            result_commit: "commit-c".into(),
        },
    )
}
fn draft(id: &str) -> ReviewResult<Draft> {
    Ok(Draft {
        id: id.into(),
        change: "c".into(),
        author: "bob".into(),
        anchor: facts().anchors.into_iter().next().required()?,
        thread: None,
        body: "This needs explanation".into(),
        blocking: true,
    })
}

fn owned_facts() -> ReviewResult<Facts> {
    let mut facts = facts();
    let policy = facts.policy.as_mut().required()?;
    policy
        .ownership
        .teams
        .insert("maintainers".into(), ["bob".into()].into_iter().collect());
    policy.ownership.rules.push(OwnershipRule {
        id: "core".into(),
        paths: vec!["src/**".into()],
        owners: BTreeSet::new(),
        teams: ["maintainers".into()].into_iter().collect(),
        target_refs: ["refs/heads/main".into()].into_iter().collect(),
        required_evidence: Vec::new(),
        approval: BTreeMap::new(),
        project: None,
        interface: Vec::new(),
    });
    facts.source.as_mut().required()?.changed_files = Some(ChangedFiles {
        complete: true,
        files: vec![ChangedFile {
            path: "src/lib.rs".into(),
            old_path: None,
        }],
    });
    Ok(facts)
}
