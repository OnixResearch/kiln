//! The closed review command vocabulary.
use super::*;

/// `expected_revision` always names the current Kiln revision ID, not a moving ref.
/// IDs are unique shell-generated BLAKE3 identities. Source/anchor facts are trusted
/// shell input, never fields accepted directly from an HTTP client.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    Create {
        id: String,
        project: String,
        repository: String,
        target_ref: String,
        title: String,
        description: String,
        wip: bool,
        revision: Revision,
    },
    Upload {
        change: String,
        expected_revision: String,
        revision: Revision,
    },
    Edit {
        change: String,
        expected_revision: String,
        title: String,
        description: String,
    },
    SetWip {
        change: String,
        expected_revision: String,
        wip: bool,
    },
    Abandon {
        change: String,
        expected_revision: String,
    },
    Restore {
        change: String,
        expected_revision: String,
    },
    SetReviewer {
        change: String,
        expected_revision: String,
        principal: String,
        role: Option<ReviewerRole>,
    },
    Vote {
        change: String,
        expected_revision: String,
        value: VoteValue,
    },
    StartThread {
        change: String,
        expected_revision: String,
        id: String,
        comment_id: String,
        anchor: Anchor,
        body: String,
        blocking: bool,
    },
    Reply {
        change: String,
        expected_revision: String,
        thread: String,
        comment_id: String,
        body: String,
    },
    Resolve {
        change: String,
        expected_revision: String,
        thread: String,
        resolved: bool,
    },
    SaveDraft {
        change: String,
        expected_revision: String,
        draft: Draft,
    },
    DeleteDraft {
        id: String,
    },
    Publish {
        change: String,
        expected_revision: String,
        draft_ids: Vec<String>,
        vote: Option<VoteValue>,
    },
    MarkReviewed {
        change: String,
        expected_revision: String,
        file: String,
        reviewed: bool,
    },
    /// Toggle one normalized hunk; the digest must be a current shell fact.
    MarkHunk {
        change: String,
        expected_revision: String,
        file: String,
        hunk_digest: String,
        reviewed: bool,
    },
    SetAttention {
        change: String,
        expected_revision: String,
        principal: String,
        attention: bool,
    },
    SetDependencies {
        change: String,
        expected_revision: String,
        dependencies: Vec<Dependency>,
    },
    SaveQuery {
        query: SavedQuery,
    },
    DeleteQuery {
        id: String,
    },
    ReadNotification {
        id: String,
        read: bool,
    },
    PrepareSubmit {
        change: String,
        expected_revision: String,
        candidate_id: String,
    },
    RecordSubmit {
        change: String,
        expected_revision: String,
        candidate_id: String,
        expected_target: String,
        result_commit: String,
    },
    RecordMaintenance {
        change: String,
        expected_revision: String,
        outcome: MaintenanceOutcome,
    },
    /// Non-binding approval of the exact current revision; never a vote.
    AdvisoryApprove {
        change: String,
        expected_revision: String,
    },
    /// Withdraw the actor's advisory approval of the exact current revision.
    AdvisoryWithdraw {
        change: String,
        expected_revision: String,
    },
}
