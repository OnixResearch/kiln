#![no_std]
#![cfg_attr(
    not(test),
    deny(
        clippy::wildcard_enum_match_arm,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )
)]

extern crate alloc;

pub mod ecosystem_engines;

pub use kiln_ci_core::{
    build, ci_scheduler, convergence, discovery, domain, failure_triage, forge_projection, gating,
    interchange, inventory, mneme_recall, monorepo, nix_ci, operations, parity_cutover, paths,
    preview, provider, remote, repository_catalog, source, source_graph, speculative_train,
    task_ops, trigger, trigger_filter, untrusted, workflow,
};
pub use kiln_review_core::{change_review, cob, hosting, projection, review, semantic_merge};

pub mod fleet {
    pub use kiln_fleet_core::*;
}

pub mod implementation {
    pub use kiln_impl_core::*;
}

pub mod types {
    pub use kiln_types::*;
}

pub mod fair_admission {
    pub use kiln_ci_core::fair_admission::*;
    pub use kiln_impl_core::host_owner::{
        HostOwnerDecision, HostOwnerLimits, HostOwnerProfile, HostOwnerRegistration,
        HostOwnerRepository, HostOwnerWorkClass, HostReleasePlan, HostReservationPlan,
        MAX_HOST_OWNER_PROJECT_BYTES, MAX_HOST_OWNER_REPOSITORY_BYTES, host_owner_account_identity,
        host_owner_governed, is_host_owner_account,
    };
}

pub use kiln_types::{
    Alias, AttemptId, CandidateId, CommandId, ContentId, Diagnostic, EffectId, EvaluationId,
    ExternalRef, PipelineRevisionId, ProjectId, ProviderProfileId, RunId, StreamId, TaskId,
};
