//! Durable, rate-limited GitHub status outbox delivery.
//!
//! GitHub remains a declared projection over canonical Kiln state:
//!
//! * **Separate authenticated ingress.** Only [`crate::events::admit_event`]
//!   builds a [`VerifiedEvent`], after verifying `X-Hub-Signature-256` with a
//!   mandatory `sha256=` prefix. This module never authenticates on its own.
//! * **Untrusted hints.** A verified event becomes a
//!   [`SourceHint`] ([`source_hint`]) that only selects among candidates Kiln
//!   already admitted ([`bind_event`]). The hinted branch or pull request is
//!   never proof of trust; the bound kind is always the admitted kind.
//! * **Exact SHA-to-candidate binding.** Every outbox entry is keyed by
//!   `(forge, repository, revision_sha, context)` from the binding.
//! * **Durable rate-limited delivery.** The pure core
//!   [`StatusOutbox`] coalesces superseded versions, guards lane generations
//!   against force-pushed heads and backs off forge-wide on 429. Attribute rows
//!   are published as check runs, the `kiln/ci` aggregate as a commit status
//!   ([`ForgeKind::channel_for`]). [`SqliteOutboxStore`] persists snapshots.
//!
//! No merge, branch-update or issue-close mutation exists in this module.
// r[impl kiln.ci.forge.outbox]

use std::path::Path;

use kiln_ci_core::forge_projection::{
    CandidateBinding, CommitState, DeliveryChannel, DeliveryRequest, ForgeKind, OutboxLimits,
    ProjectionError, SourceHint, StatusContext, StatusOutbox, StatusUpdate, bind_hint,
};
use kiln_ci_core::parity_cutover::ShadowIsolationPolicy;
pub use kiln_forge_shell::outbox_store::{
    BindError, DrainReport, ForgeStatusSink, MAX_OUTBOX_SNAPSHOT_BYTES, classify_failure, drain,
};
use kiln_forge_shell::outbox_store::{
    ForgeSqliteOutboxStore, OutboxStoreSchema, StatusPlanFields, build_status_update,
    projection_failure,
};
use kiln_provider_api::{PortFailure, PortResult};
use kiln_types::ContentId;
use serde::{Deserialize, Serialize};

use crate::domain;
use crate::events::{EventSelector, VerifiedEvent};
use crate::profile::DATABASE_BUSY_TIMEOUT_MS;
use crate::status::{StatusPlan, StatusPort, StatusState};

/// The forge every entry produced here belongs to.
pub const FORGE: ForgeKind = ForgeKind::GitHub;
/// Durable outbox database schema identity.
pub const OUTBOX_DATABASE_SCHEMA: &str = "kiln.github-status-outbox.v1";
/// Largest admitted check-run summary, in characters.
const MAX_CHECK_RUN_SUMMARY_CHARS: usize = 1_024;

pub(crate) const OUTBOX_SCHEMA: OutboxStoreSchema = kiln_forge_shell::outbox_store_schema!(
    prefix: "github",
    display_name: "GitHub",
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
        "github_outbox_revision",
    )
}

/// GitHub check-run status.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckRunStatus {
    InProgress,
    Completed,
}

/// GitHub check-run conclusion. `neutral` is never produced because GitHub
/// treats it as passing for required checks.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckRunConclusion {
    Success,
    Failure,
    Cancelled,
}

/// Check-run output block.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CheckRunOutput {
    pub title: String,
    pub summary: String,
}

/// Exact `POST /repos/{owner}/{repo}/check-runs` body.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CheckRunRequest {
    pub name: String,
    pub head_sha: String,
    /// Stable external idempotency key of the outbox slot.
    pub external_id: String,
    pub status: CheckRunStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<CheckRunConclusion>,
    pub output: CheckRunOutput,
}

/// Project an outbox delivery onto a check-run request.
///
/// # Errors
/// Rejects requests routed to the commit-status channel.
pub fn check_run_request(request: &DeliveryRequest) -> PortResult<CheckRunRequest> {
    if request.channel != DeliveryChannel::CheckRun {
        return Err(domain(
            "github_check_run_channel",
            "outbox.channel",
            "Only attribute contexts are published as check runs",
        ));
    }
    let (status, conclusion) = match request.state {
        CommitState::Pending => (CheckRunStatus::InProgress, None),
        CommitState::Success => (CheckRunStatus::Completed, Some(CheckRunConclusion::Success)),
        CommitState::Failure => (CheckRunStatus::Completed, Some(CheckRunConclusion::Failure)),
        CommitState::Error => (
            CheckRunStatus::Completed,
            Some(CheckRunConclusion::Cancelled),
        ),
    };
    Ok(CheckRunRequest {
        name: request.key.context.as_str().to_owned(),
        head_sha: request.key.revision_sha.as_str().to_owned(),
        external_id: request.key.identity(),
        status,
        conclusion,
        output: CheckRunOutput {
            title: request.key.context.as_str().to_owned(),
            summary: request
                .description
                .chars()
                .take(MAX_CHECK_RUN_SUMMARY_CHARS)
                .collect(),
        },
    })
}

/// Publishes check runs. GitHub requires an App installation token.
pub trait CheckRunPort {
    fn publish_check_run(&mut self, request: &CheckRunRequest) -> PortResult<u64>;
}

/// Delivers outbox entries through one admitted GitHub repository binding:
/// commit statuses through [`StatusPort`], check runs through [`CheckRunPort`].
#[derive(Debug)]
pub struct GithubOutboxSink<P> {
    port: P,
    repository: kiln_ci_core::forge_projection::RepositoryKey,
    owner: String,
    name: String,
    /// `Some` pins this sink to the isolated shadow aggregate context.
    shadow_context: Option<StatusContext>,
}

impl<P> GithubOutboxSink<P> {
    /// Bind a production sink to one repository. It publishes `kiln/ci` and
    /// attribute rows, and refuses the shadow context (no isolation proof).
    ///
    /// # Errors
    /// Rejects malformed owner or repository names.
    pub fn new(port: P, owner: &str, name: &str) -> PortResult<Self> {
        let repository = kiln_ci_core::forge_projection::RepositoryKey::from_parts(owner, name)
            .map_err(projection_failure)?;
        Ok(Self {
            port,
            repository,
            owner: owner.to_owned(),
            name: name.to_owned(),
            shadow_context: None,
        })
    }

    /// Bind a shadow sink to one repository under a validated
    /// [`ShadowIsolationPolicy`]. It publishes only the isolated
    /// `kiln/ci-shadow` commit status: never `kiln/ci`, never an attribute
    /// check run, so shadow runs hold no production write authority.
    ///
    /// # Errors
    /// Rejects malformed owner or repository names and any invalid,
    /// empty or unisolated shadow policy.
    pub fn new_shadow(
        port: P,
        owner: &str,
        name: &str,
        policy: &ShadowIsolationPolicy,
    ) -> PortResult<Self> {
        let context = StatusContext::shadow_aggregate(policy).map_err(projection_failure)?;
        let mut sink = Self::new(port, owner, name)?;
        sink.shadow_context = Some(context);
        Ok(sink)
    }

    fn admit_isolation(&self, request: &DeliveryRequest) -> PortResult<()> {
        match &self.shadow_context {
            Some(shadow) => {
                if &request.key.context != shadow
                    || request.channel != DeliveryChannel::CommitStatus
                {
                    return Err(domain(
                        "github_outbox_shadow_isolation",
                        "outbox.context",
                        "A shadow sink publishes only the isolated shadow commit status",
                    ));
                }
            }
            None => {
                if request.key.context.is_shadow() {
                    return Err(domain(
                        "github_outbox_shadow_unisolated",
                        "outbox.context",
                        "The shadow context requires a sink pinned by a shadow isolation policy",
                    ));
                }
            }
        }
        Ok(())
    }

    /// The isolated shadow context this sink is pinned to, if any.
    pub fn shadow_context(&self) -> Option<&StatusContext> {
        self.shadow_context.as_ref()
    }

    pub fn port(&self) -> &P {
        &self.port
    }

    pub fn port_mut(&mut self) -> &mut P {
        &mut self.port
    }
}

impl<P: StatusPort + CheckRunPort> ForgeStatusSink for GithubOutboxSink<P> {
    fn deliver(&mut self, request: &DeliveryRequest) -> PortResult<()> {
        self.admit_isolation(request)?;
        if request.key.forge != FORGE || request.key.repository != self.repository {
            return Err(domain(
                "github_outbox_binding",
                "outbox.key",
                "Outbox entry does not belong to this GitHub repository binding",
            ));
        }
        match request.channel {
            DeliveryChannel::CheckRun => self
                .port
                .publish_check_run(&check_run_request(request)?)
                .map(|_| ()),
            DeliveryChannel::CommitStatus => {
                let state = match request.state {
                    CommitState::Pending => StatusState::Pending,
                    CommitState::Success => StatusState::Success,
                    CommitState::Failure => StatusState::Failure,
                    CommitState::Error => StatusState::Error,
                };
                let plan = StatusPlan {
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
