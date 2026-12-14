//! GitHub webhook event admission.
//!
//! `VerifiedEvent` is a construction proof: only this module's admission
//! functions build one, every field is private, and the type is neither
//! serializable nor deserializable.
//!
//! ## Admitted proof-type audit
//!
//! The other `Admitted*` types were audited with this change:
//! `AdmittedGithubConfig`, `AdmittedRadicleConfig`,
//! `AdmittedAspenRuntimeProfile` and `AdmittedJournal` are each sealed by their
//! dedicated change. `AdmittedResult` is a plain record embedded in persisted
//! semantic-merge state, not the output of a check, so it keeps its fields and
//! deserialization.

// r[impl kiln.github.event_proof.audit]
// r[verify kiln.github.event_proof.audit.scenario.names]
// r[impl kiln.untrusted.policy]
use kiln_forge_shell::events_runtime::EventSchema;
pub use kiln_forge_shell::events_runtime::{
    DeliveryHeaders, EventPolicy, EventSelector, NativeRepository,
};
use kiln_forge_shell::webhook;

const EVENT_SCHEMA: EventSchema = EventSchema {
    prefix: "github",
    display_name: "GitHub",
    candidate_domain: b"kiln.github.candidate.v1",
    require_sha256_prefix: true,
    max_owner_bytes: 39,
    allow_owner_dot_underscore: false,
    require_push_deleted_field: true,
    allow_gitea_pr_sync_and_labels: false,
};

// r[impl kiln.github.event_proof]
// r[verify kiln.github.event_proof.scenario.forgery]
// r[impl kiln.github.events]
// r[impl kiln.github.authentication]
// r[impl kiln.triggers.evaluate]
// r[impl kiln.untrusted.classification]
// r[impl kiln.github.replay]
kiln_forge_shell::define_forge_events_module!(
    schema: EVENT_SCHEMA,
    /// An admitted webhook event: signature, selection and identity checks passed.
    ///
    /// Only [`admit_event`] and [`admit_event_with`] construct one. Every field is
    /// private, and the type implements neither `Serialize` nor `Deserialize`, so
    /// another crate cannot fabricate authentication with a struct literal or JSON.
    ///
    /// ```
    /// # use kiln_adapter_github::events::VerifiedEvent;
    /// let read: fn(&VerifiedEvent) -> &str = VerifiedEvent::delivery_id;
    /// # let _ = read;
    /// ```
    ///
    /// A struct literal fails because the fields are private:
    ///
    /// ```compile_fail
    /// # use kiln_adapter_github::events::{EventSelector, NativeRepository, VerifiedEvent};
    /// let _ = VerifiedEvent {
    ///     delivery_id: String::new(),
    ///     body_identity: unreachable!(),
    ///     candidate_identity: unreachable!(),
    ///     repository: String::new(),
    ///     repository_id: 0,
    ///     revision: String::new(),
    ///     native_repository: NativeRepository { owner: String::new(), name: String::new(), id: 0 },
    ///     selector: EventSelector::Push { reference: String::new() },
    ///     untrusted: None,
    ///     pull_request_action: None,
    /// };
    /// ```
    ///
    /// Deserialization fails because the type is not `Deserialize`:
    ///
    /// ```compile_fail
    /// # use kiln_adapter_github::events::VerifiedEvent;
    /// let _ = serde_json::from_str::<VerifiedEvent>("{}");
    /// ```
    verified_ty: VerifiedEvent,
    admission_extra_fields: {},
    pull_request_labels_expr: |_admission| false,
    auth_vis: pub(crate),
);

pub(crate) fn valid_delivery(value: &str) -> bool {
    webhook::valid_delivery_uuid(value)
}

pub(crate) fn valid_event_name(value: &str) -> bool {
    webhook::valid_event_name(value)
}

#[cfg(test)]
mod tests;
