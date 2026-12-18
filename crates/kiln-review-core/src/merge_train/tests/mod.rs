//! Merge train state-machine tests, grouped by topic.

mod admission;
mod bisect;
mod commutativity;
mod conflict_aware;
mod conflicts;
mod serde_invariants;

use crate::merge_train::*;
use alloc::format;
use alloc::string::ToString;

pub(super) fn test_state() -> MergeTrainState {
    let Ok(state) = MergeTrainState::with_base(
        "OnixResearch/kiln",
        "dev",
        "base-sha-000",
        MergeTrainPolicy::default(),
    ) else {
        unreachable!("valid default test state");
    };
    state
}

pub(super) fn enqueue_cmd(pr: u64, enqueued_at_ms: u64) -> MergeTrainCommand {
    MergeTrainCommand::Enqueue {
        pr_number: pr,
        repository: "OnixResearch/kiln".to_string(),
        target_branch: "dev".to_string(),
        head_sha: format!("head-sha-{pr}"),
        change_id: Some(format!("chg-{pr}")),
        author: format!("alice-{pr}"),
        reviewed: true,
        last_green_ms: Some(enqueued_at_ms.saturating_sub(1_000)),
        enqueued_at_ms,
    }
}

pub(super) fn must_ok<T>(res: Result<T, MergeTrainError>) -> T {
    match res {
        Ok(v) => v,
        Err(err) => unreachable!("unexpected error: {err}"),
    }
}

pub(super) fn must_some<T>(opt: Option<T>) -> T {
    match opt {
        Some(v) => v,
        None => unreachable!("expected Some value"),
    }
}

pub(super) fn set_paths_cmd(pr_number: u64, paths: &[&str]) -> MergeTrainCommand {
    MergeTrainCommand::SetTouchedPaths {
        pr_number,
        touched_paths: paths.iter().map(|p| (*p).to_string()).collect(),
    }
}
