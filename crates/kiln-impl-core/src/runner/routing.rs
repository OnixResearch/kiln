//! Admission of one bounded implementation-dispatch plan.
//!
//! A plan binds the exact work/version, attempt/fence, repository/base,
//! workspace isolation, provider profile, permitted edits and effects,
//! cancellation-only controls, deadline, token/invocation budgets and expected
//! output contract. Admission produces the deterministic plan identity that the
//! attempt ledger reserves before transport.

mod check;
mod hash;
mod model;
#[cfg(test)]
mod tests;

pub use check::admit_dispatch_plan;
pub use model::{
    DISPATCH_PLAN_SCHEMA, DISPATCH_REQUEST_BINDING_SCHEMA, DispatchControls,
    DispatchExecutionBindings, DispatchRequestBinding, DispatchWorkspace, INTERACTIVE_AGENT_EFFECT,
    INTERACTIVE_PROVIDER_PROFILE, ImplementationDispatchPlan, MAX_DISPATCH_EFFECTS,
    MAX_DISPATCH_INVOCATIONS, MAX_DISPATCH_PATHS, MAX_DISPATCH_TOKENS, WorkspaceIsolation,
};
