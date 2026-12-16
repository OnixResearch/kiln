#![forbid(unsafe_code)]

pub mod early_cutoff;

pub use early_cutoff::{
    CLOSURE_CHANGED_REASON, EARLY_CUTOFF_NOOP_REASON, EARLY_CUTOFF_ROLLOUT_PLAN_SCHEMA,
    EarlyCutoffError, EarlyCutoffRolloutPlan, HostClosureComparison, HostClosureDescriptor,
    HostRolloutAction, compute_host_closure_digest, plan_early_cutoff_from_rebase_plan,
    plan_early_cutoff_rollout,
};
