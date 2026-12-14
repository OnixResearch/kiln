//! Gitea webhook event admission.
//!
//! `VerifiedEvent` is a construction proof: only this module's admission
//! functions build one, every field is private, and the type is neither
//! serializable nor deserializable.

// r[impl kiln.untrusted.policy]
use kiln_forge_shell::events_runtime::EventSchema;
pub use kiln_forge_shell::events_runtime::{
    DeliveryHeaders, EventPolicy, EventSelector, MAX_LABEL_NAME_BYTES, MAX_PULL_REQUEST_LABELS,
    NativeRepository, PullRequestLabelAction, PullRequestLabelEvent,
};

const EVENT_SCHEMA: EventSchema = EventSchema {
    prefix: "gitea",
    display_name: "Gitea",
    candidate_domain: b"kiln.gitea.candidate.v1",
    require_sha256_prefix: false,
    max_owner_bytes: 100,
    allow_owner_dot_underscore: true,
    require_push_deleted_field: false,
    allow_gitea_pr_sync_and_labels: true,
};

// r[impl kiln.gitea.authentication]
// r[verify kiln.gitea.authentication]
// r[impl kiln.gitea.events]
// r[impl kiln.triggers.evaluate]
// r[impl kiln.untrusted.classification]
// r[impl kiln.gitea.replay]
kiln_forge_shell::define_forge_events_module!(
    schema: EVENT_SCHEMA,
    /// An admitted webhook event: signature, selection and identity checks passed.
    ///
    /// Only [`admit_event`] and [`admit_event_with`] construct one. Every field is
    /// private, and the type implements neither `Serialize` nor `Deserialize`, so
    /// another crate cannot fabricate authentication with a struct literal or JSON.
    ///
    /// ```
    /// # use kiln_adapter_gitea::events::VerifiedEvent;
    /// let read: fn(&VerifiedEvent) -> &str = VerifiedEvent::delivery_id;
    /// # let _ = read;
    /// ```
    ///
    /// A struct literal fails because the fields are private:
    ///
    /// ```compile_fail
    /// # use kiln_adapter_gitea::events::{EventSelector, NativeRepository, VerifiedEvent};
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
    /// # use kiln_adapter_gitea::events::VerifiedEvent;
    /// let _ = serde_json::from_str::<VerifiedEvent>("{}");
    /// ```
    verified_ty: VerifiedEvent,
    admission_extra_fields: {
        /// Admit Gitea PR label events (`pull_request_label` with `label_updated` /
        /// `label_cleared`, and `pull_request` with `labeled` / `unlabeled`).
        pub pull_request_labels: bool,
    },
    pull_request_labels_expr: |admission| admission.pull_request_labels,
    auth_vis: pub(crate),
);

impl VerifiedEvent {
    /// The pull request label action; present only when admitted via
    /// [`EventAdmission::pull_request_labels`].
    #[must_use]
    pub fn pull_request_label_action(&self) -> Option<PullRequestLabelAction> {
        self.0.pull_request_label_action()
    }

    /// Current validated pull request labels carried by the webhook payload.
    #[must_use]
    pub fn pull_request_labels(&self) -> &[String] {
        self.0.pull_request_labels()
    }

    /// Structured label-event view when this verified event is a PR label event.
    #[must_use]
    pub fn pull_request_label_event(&self) -> Option<PullRequestLabelEvent<'_>> {
        self.0.pull_request_label_event()
    }
}

pub(crate) fn valid_label_name(value: &str) -> bool {
    kiln_forge_shell::events_runtime::valid_label_name(value)
}

#[cfg(test)]
mod tests;
