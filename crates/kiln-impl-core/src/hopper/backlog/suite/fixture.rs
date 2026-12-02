//! Shared fixtures and compile-time bound assertions for backlog tests.

use alloc::string::ToString;

pub(super) fn content(character: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn source(
    kind: super::super::WorkSourceKind,
    native_id: &str,
    version: char,
) -> super::super::SourceRef {
    let (namespace, native_kind, id) = match kind {
        super::super::WorkSourceKind::GitHubIssue => ("github", "issue", native_id),
        super::super::WorkSourceKind::LinearIssue => ("linear", "issue", native_id),
        super::super::WorkSourceKind::CairnTask => ("cairn", "task", native_id),
        super::super::WorkSourceKind::CairnArtifact => ("cairn", "artifact", native_id),
    };
    super::super::SourceRef {
        kind,
        source: crate::types::ExternalRef::new(namespace, native_kind, id)
            .unwrap_or_else(|_| unreachable!()),
        native_id: native_id.to_string(),
        version: content(version),
    }
}

pub(super) fn work(
    aliases: alloc::vec::Vec<super::super::SourceRef>,
) -> super::super::ImplementationWork {
    super::super::ImplementationWork {
        schema: super::super::IMPLEMENTATION_WORK_SCHEMA.to_string(),
        revision: 1,
        actor: "operator".to_string(),
        repository: "onix/kiln".to_string(),
        project: "kiln".to_string(),
        base: None,
        title: "Admit implementation work".to_string(),
        requested_outcome: "Implement the bounded work admission".to_string(),
        acceptance: alloc::vec![super::super::AcceptanceObligation {
            id: "accepted".to_string(),
            statement: "the exact admitted work is implemented".to_string(),
        }],
        dependencies: alloc::vec::Vec::new(),
        permitted_paths: alloc::vec!["crates/kiln-core".to_string()],
        permitted_effects: alloc::collections::BTreeSet::from(["write_source".to_string()]),
        verification_profile: content('9'),
        budget: super::super::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: super::super::TerminalPolicy::VerifiedPullRequest,
        priority: 10,
        aliases,
    }
}

pub(super) fn enrollment() -> super::super::Enrollment {
    super::super::Enrollment {
        repositories: alloc::collections::BTreeSet::from(["onix/kiln".to_string()]),
        actors: alloc::collections::BTreeSet::from(["operator".to_string()]),
    }
}

// Compile-time invariants for WorkLedger admission bounds.
const _: () = {
    assert!(!super::super::IMPLEMENTATION_WORK_SCHEMA.is_empty());
    assert!(super::super::MAX_TITLE_BYTES > 0);
    assert!(super::super::MAX_OUTCOME_BYTES >= super::super::MAX_TITLE_BYTES);
    assert!(super::super::MAX_OBLIGATION_BYTES > 0);
    assert!(super::super::MAX_ACCEPTANCE > 0);
    assert!(super::super::MAX_DEPENDENCIES > 0);
    assert!(super::super::MAX_PATHS > 0);
    assert!(super::super::MAX_EFFECTS > 0);
    assert!(super::super::MAX_ALIASES > 0);
    assert!(super::super::MAX_ACTOR_BYTES > 0);
    assert!(super::super::MAX_REPOSITORY_BYTES > 0);
    assert!(super::super::MAX_PATH_BYTES > 0);
    assert!(super::super::MAX_MINUTES_PER_ATTEMPT > 0);
    assert!(super::super::MAX_MINUTES_PER_ATTEMPT <= 1_440);
    assert!(super::super::MAX_ATTEMPTS_BOUND >= 1);
    assert!(super::super::MAX_ATTEMPTS_BOUND <= 10);
};
