//! Durable, rate-limited Gitea status outbox delivery.
//!
//! Gitea is qualified on its own terms rather than assumed to match GitHub:
//!
//! * **Separate authenticated ingress.** Only [`crate::events::admit_event`]
//!   builds a [`VerifiedEvent`], after verifying the Gitea HMAC-SHA256
//!   signature (`X-Gitea-Signature`, bare hex or `sha256=`; `sha1=` refused).
//! * **Untrusted hints.** A verified event becomes a [`SourceHint`]
//!   ([`source_hint`]) that only selects among candidates Kiln already
//!   admitted ([`bind_event`]); the hinted branch is never proof of trust.
//! * **Exact SHA-to-candidate binding** keys every outbox entry by
//!   `(forge, repository, revision_sha, context)`.
//! * **Durable rate-limited delivery.** Gitea has no check-run API, so every
//!   context, including the `kiln/ci` aggregate, is a commit status
//!   ([`ForgeKind::channel_for`]). The pure core [`StatusOutbox`] coalesces,
//!   guards lane generations and backs off on 429/5xx; [`SqliteOutboxStore`]
//!   persists snapshots separately from replay state.
// r[impl kiln.ci.forge.outbox]

use std::path::Path;

use kiln_ci_core::forge_projection::{
    CandidateBinding, CommitState, DeliveryChannel, DeliveryRequest, ForgeKind, OutboxLimits,
    ProjectionError, RepositoryKey, SourceHint, StatusOutbox, StatusUpdate, bind_hint,
};
pub use kiln_forge_shell::outbox_store::{
    BindError, DrainReport, ForgeStatusSink, MAX_OUTBOX_SNAPSHOT_BYTES, classify_failure, drain,
};
use kiln_forge_shell::outbox_store::{
    ForgeSqliteOutboxStore, OutboxStoreSchema, StatusPlanFields, build_status_update,
    projection_failure,
};
use kiln_provider_api::{PortFailure, PortResult};
use kiln_types::ContentId;

use crate::domain;
use crate::events::{EventSelector, VerifiedEvent};
use crate::profile::DATABASE_BUSY_TIMEOUT_MS;
use crate::status::{StatusPlan, StatusPort, StatusState};

/// The forge every entry produced here belongs to.
pub const FORGE: ForgeKind = ForgeKind::Gitea;
/// Durable outbox database schema identity.
pub const OUTBOX_DATABASE_SCHEMA: &str = "kiln.gitea-status-outbox.v1";

pub(crate) const OUTBOX_SCHEMA: OutboxStoreSchema = kiln_forge_shell::outbox_store_schema!(
    prefix: "gitea",
    display_name: "Gitea",
    database_schema: OUTBOX_DATABASE_SCHEMA,
    busy_timeout_ms: DATABASE_BUSY_TIMEOUT_MS,
);

/// Express an authenticated event as an untrusted hint.
///
/// # Errors
/// Rejects events whose identities exceed the core's bounds.
pub fn source_hint(event: &VerifiedEvent) -> Result<SourceHint, ProjectionError> {
    let (reference, pull_request) = match event.selector() {
        EventSelector::Push { reference } => (reference.as_str(), None),
        EventSelector::PullRequest {
            number,
            head_reference,
            ..
        } => (head_reference.as_str(), Some(*number)),
    };
    SourceHint::new(
        FORGE,
        event.repository(),
        event.revision(),
        Some(reference),
        pull_request,
        event.delivery_id(),
    )
}

/// Bind an authenticated event to exactly one admitted candidate.
///
/// # Errors
/// See [`BindError`].
pub fn bind_event(
    event: &VerifiedEvent,
    admitted: &[kiln_ci_core::forge_projection::AdmittedCandidate],
) -> Result<CandidateBinding, BindError> {
    let hint = source_hint(event).map_err(BindError::Hint)?;
    bind_hint(&hint, admitted).map_err(BindError::Refused)
}

/// Bridge an existing run status plan into an outbox update for a binding.
///
/// # Errors
/// Rejects plans whose revision differs from the binding or whose identities
/// exceed the core's bounds.
pub fn update_from_status_plan(
    binding: &CandidateBinding,
    plan: &StatusPlan,
    sequence: u64,
) -> PortResult<StatusUpdate> {
    let state = match plan.state {
        StatusState::Pending => CommitState::Pending,
        StatusState::Success => CommitState::Success,
        StatusState::Failure => CommitState::Failure,
        StatusState::Error => CommitState::Error,
    };
    let description = plan.description();
    build_status_update(
        binding,
        &StatusPlanFields {
            revision: &plan.revision,
            context: &plan.context,
            state,
            description: &description,
            run_identity: &plan.run_identity,
        },
        sequence,
        "gitea_outbox_revision",
    )
}

/// Delivers outbox entries as commit statuses through one admitted Gitea
/// repository binding.
#[derive(Debug)]
pub struct GiteaOutboxSink<P> {
    port: P,
    repository: RepositoryKey,
    api_base: String,
    owner: String,
    name: String,
}

impl<P> GiteaOutboxSink<P> {
    /// Bind a sink to one repository on one reviewed API origin.
    ///
    /// # Errors
    /// Rejects malformed owner or repository names.
    pub fn new(port: P, api_base: &str, owner: &str, name: &str) -> PortResult<Self> {
        let repository = RepositoryKey::from_parts(owner, name).map_err(projection_failure)?;
        Ok(Self {
            port,
            repository,
            api_base: api_base.to_owned(),
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }

    pub fn port(&self) -> &P {
        &self.port
    }

    pub fn port_mut(&mut self) -> &mut P {
        &mut self.port
    }
}

impl<P: StatusPort> ForgeStatusSink for GiteaOutboxSink<P> {
    fn deliver(&mut self, request: &DeliveryRequest) -> PortResult<()> {
        if request.key.forge != FORGE || request.key.repository != self.repository {
            return Err(domain(
                "gitea_outbox_binding",
                "outbox.key",
                "Outbox entry does not belong to this Gitea repository binding",
            ));
        }
        match request.channel {
            DeliveryChannel::CheckRun => Err(domain(
                "gitea_check_run_unsupported",
                "outbox.channel",
                "Gitea has no check-run API; contexts are commit statuses",
            )),
            DeliveryChannel::CommitStatus => {
                let state = match request.state {
                    CommitState::Pending => StatusState::Pending,
                    CommitState::Success => StatusState::Success,
                    CommitState::Failure => StatusState::Failure,
                    CommitState::Error => StatusState::Error,
                };
                let plan = StatusPlan {
                    api_base: self.api_base.clone(),
                    owner: self.owner.clone(),
                    repository: self.name.clone(),
                    context: request.key.context.as_str().to_owned(),
                    revision: request.key.revision_sha.as_str().to_owned(),
                    run_identity: ContentId::from_blake3_hex(request.external_id.clone())
                        .map_err(PortFailure::Domain)?,
                    state,
                };
                self.port.publish(&plan).map(|_| ())
            }
        }
    }
}

/// Durable SQLite snapshot store for the outbox, separate from replay state.
#[derive(Debug)]
pub struct SqliteOutboxStore(ForgeSqliteOutboxStore);

impl SqliteOutboxStore {
    pub(crate) fn into_inner(self) -> ForgeSqliteOutboxStore {
        self.0
    }

    /// Open or create the outbox database.
    ///
    /// # Errors
    /// Rejects relative paths, zero or excessive bounds, foreign schemas and
    /// storage failures.
    pub fn open(path: &Path, maximum_snapshot_bytes: usize) -> PortResult<Self> {
        ForgeSqliteOutboxStore::open(OUTBOX_SCHEMA, path, maximum_snapshot_bytes).map(Self)
    }

    /// Load the durable outbox, or an empty one when nothing was saved.
    ///
    /// # Errors
    /// Rejects foreign schemas, oversized or malformed snapshots.
    pub fn load(&self, limits: OutboxLimits) -> PortResult<StatusOutbox> {
        self.0.load(limits)
    }

    /// Atomically replace the durable snapshot.
    ///
    /// # Errors
    /// Rejects oversized snapshots and storage failures.
    pub fn save(&mut self, outbox: &StatusOutbox) -> PortResult<()> {
        self.0.save(outbox)
    }
}
