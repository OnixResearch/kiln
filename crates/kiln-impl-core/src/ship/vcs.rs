//! Versioned, non-PR native Git publication and integration contract.
//!
//! This is intentionally separate from the v1 PR publication wire format. The
//! core admits exact lineage; the Git shell supplies observations, never Kiln
//! authority.

mod model;
mod rules;
#[cfg(test)]
mod suite;

pub use self::model::{
    NATIVE_GIT_RECEIPT_SCHEMA, NATIVE_GIT_SCHEMA, NativeGitCurrentness, NativeGitObservation,
    NativeGitPhase, NativeGitPlan, NativeGitReceipt, NativeGitReceiptInput,
};
pub use self::rules::{
    admit_native_git_plan, admit_native_git_receipt, native_branch_operation_id,
    native_integration_operation_id,
};
