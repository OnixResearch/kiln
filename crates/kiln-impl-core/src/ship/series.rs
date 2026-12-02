//! Opt-in publication of one verified attempt as an ordered stack (#89).
//!
//! A stack decomposes the attempt's one verified candidate along its ancestry:
//! the candidate is the top layer and every lower layer is an exact ancestor
//! with its own canonical CI verification under the same rules as #46. This
//! module resolves the publication route, admits the stack plan and its
//! retained provider identities, gates landing from the bottom up and admits
//! integration for an exact bottom prefix. It performs no effect: branches,
//! pull requests, the provider stack and merge observation are shell work.
// r[impl kiln.implementation.stack]

mod model;
mod order;
mod rules;
#[cfg(test)]
mod suite;

pub use self::model::{
    AdmittedStackIntegration, LAYER_VERIFICATION_SCHEMA, LayerGate, LayerState, LayerVerification,
    MAX_STACK_LAYERS, MAX_STATE_CODE_BYTES, MIN_STACK_LAYERS, OUT_OF_ORDER, PublicationRoute,
    STACK_INTEGRATION_SCHEMA, STACK_PUBLICATION_SCHEMA, STACK_SCHEMA, StackIntegration,
    StackLayerIntegration, StackLayerPlan, StackPlan, StackPlanInput, StackPublication,
};
pub use self::order::{admit_stack_integration, admit_stack_publication, stack_gate};
pub use self::rules::{
    admit_layer_verification, admit_stack_plan, layer_branch, layer_publication_plans,
    resolve_route, stack_identity,
};
