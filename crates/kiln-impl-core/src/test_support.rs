//! Shared test fixtures for `kiln-impl-core` unit and contract suites.

use alloc::string::ToString;

pub(crate) fn content_id(character: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

pub(crate) fn sample_work(
    title: &str,
    issue: &str,
    permitted_path: &str,
    base: Option<crate::types::ExternalRef>,
) -> crate::ImplementationWork {
    crate::ImplementationWork {
        schema: crate::IMPLEMENTATION_WORK_SCHEMA.to_string(),
        revision: 1,
        actor: "operator".to_string(),
        repository: "onix/kiln".to_string(),
        project: "kiln".to_string(),
        base,
        title: title.to_string(),
        requested_outcome: "implement".to_string(),
        acceptance: alloc::vec![crate::AcceptanceObligation {
            id: "accepted".to_string(),
            statement: "verified".to_string(),
        }],
        dependencies: alloc::vec::Vec::new(),
        permitted_paths: alloc::vec![permitted_path.to_string()],
        permitted_effects: alloc::collections::BTreeSet::from(["write_source".to_string()]),
        verification_profile: content_id('9'),
        budget: crate::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: crate::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: alloc::vec![crate::SourceRef {
            kind: crate::WorkSourceKind::GitHubIssue,
            source: crate::types::ExternalRef::new("github", "issue", issue)
                .unwrap_or_else(|_| unreachable!()),
            native_id: issue.to_string(),
            version: content_id('1'),
        }],
    }
}
