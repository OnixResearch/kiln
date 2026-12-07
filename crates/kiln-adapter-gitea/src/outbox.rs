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
use std::time::Duration;

use kiln_ci_core::forge_projection::{
    BindingRefusal, CandidateBinding, CommitState, DeliveryChannel, DeliveryRecord,
    DeliveryRequest, DeliveryResult, ForgeKind, OutboxLimits, OutboxSnapshot, ProjectionError,
    RepositoryKey, SourceHint, StatusContext, StatusOutbox, StatusUpdate, bind_hint,
};
use kiln_types::ContentId;
use kiln_provider_api::{PortFailure, PortResult};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::events::{EventSelector, VerifiedEvent};
use crate::profile::DATABASE_BUSY_TIMEOUT_MS;
use crate::status::{StatusPlan, StatusPort, StatusState};
use crate::{domain, infrastructure};

/// The forge every entry produced here belongs to.
pub const FORGE: ForgeKind = ForgeKind::Gitea;
/// Durable outbox database schema identity.
pub const OUTBOX_DATABASE_SCHEMA: &str = "kiln.gitea-status-outbox.v1";
const OUTBOX_DATABASE_VERSION: i64 = 1;
/// Largest admitted durable outbox snapshot, in bytes.
pub const MAX_OUTBOX_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;

/// Why a verified event did not bind to an admitted candidate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindError {
    /// The verified event could not be expressed as a bounded hint.
    Hint(ProjectionError),
    /// The hint did not select exactly one admitted candidate.
    Refused(BindingRefusal),
}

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
    if plan.revision != binding.revision.as_str() {
        return Err(domain(
            "gitea_outbox_revision",
            "status.revision",
            "Status plan revision differs from the bound candidate",
        ));
    }
    let context = StatusContext::parse(&plan.context).map_err(projection_failure)?;
    let state = match plan.state {
        StatusState::Pending => CommitState::Pending,
        StatusState::Success => CommitState::Success,
        StatusState::Failure => CommitState::Failure,
        StatusState::Error => CommitState::Error,
    };
    StatusUpdate::for_binding(
        binding,
        context,
        sequence,
        state,
        &plan.description(),
        plan.run_identity.as_str(),
    )
    .map_err(projection_failure)
}

fn projection_failure(error: ProjectionError) -> PortFailure {
    domain(error.code(), "forge_projection", "Forge projection input was rejected")
}

/// Classify a port failure from a commit-status write.
#[must_use]
pub fn classify_failure(failure: &PortFailure) -> DeliveryResult {
    match failure {
        PortFailure::Retryable(detail) if detail.code.ends_with("rate_limit") => {
            DeliveryResult::RateLimited {
                retry_after_ms: None,
            }
        }
        PortFailure::Retryable(_)
        | PortFailure::TimedOut(_)
        | PortFailure::Unknown(_)
        | PortFailure::Infrastructure(_) => DeliveryResult::Transient,
        PortFailure::Domain(_) | PortFailure::Cancelled(_) => DeliveryResult::Refused,
    }
}

/// One delivery channel adapter for the outbox drain.
pub trait ForgeStatusSink {
    fn deliver(&mut self, request: &DeliveryRequest) -> PortResult<()>;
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

/// Counts from one drain pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DrainReport {
    pub attempted: usize,
    pub delivered: usize,
    pub retrying: usize,
    pub abandoned: usize,
    pub superseded: usize,
}

impl DrainReport {
    /// A pass that attempted nothing.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            attempted: 0,
            delivered: 0,
            retrying: 0,
            abandoned: 0,
            superseded: 0,
        }
    }
}

/// Deliver due entries once each and record every outcome in the outbox.
pub fn drain<S: ForgeStatusSink>(
    outbox: &mut StatusOutbox,
    sink: &mut S,
    now_ms: u64,
    max_batch: usize,
) -> DrainReport {
    let mut report = DrainReport::empty();
    for request in outbox.due(now_ms, max_batch) {
        // A 429 earlier in this pass pauses the rest of the forge's batch.
        if outbox.rate_limited_until(request.key.forge, now_ms).is_some() {
            break;
        }
        report.attempted = report.attempted.saturating_add(1);
        let result = match sink.deliver(&request) {
            Ok(()) => DeliveryResult::Delivered,
            Err(failure) => classify_failure(&failure),
        };
        match outbox.record_delivery(&request.key, request.version, result, now_ms) {
            DeliveryRecord::Delivered => report.delivered = report.delivered.saturating_add(1),
            DeliveryRecord::Retrying { .. } => report.retrying = report.retrying.saturating_add(1),
            DeliveryRecord::Abandoned => report.abandoned = report.abandoned.saturating_add(1),
            DeliveryRecord::Superseded | DeliveryRecord::Unknown => {
                report.superseded = report.superseded.saturating_add(1);
            }
        }
    }
    report
}

/// Durable SQLite snapshot store for the outbox, separate from replay state.
#[derive(Debug)]
pub struct SqliteOutboxStore {
    connection: Connection,
    maximum_snapshot_bytes: usize,
}

impl SqliteOutboxStore {
    /// Open or create the outbox database.
    ///
    /// # Errors
    /// Rejects relative paths, zero or excessive bounds, foreign schemas and
    /// storage failures.
    pub fn open(path: &Path, maximum_snapshot_bytes: usize) -> PortResult<Self> {
        if !path.is_absolute()
            || maximum_snapshot_bytes == 0
            || maximum_snapshot_bytes > MAX_OUTBOX_SNAPSHOT_BYTES
        {
            return Err(domain(
                "gitea_outbox_store_profile",
                "gitea.outbox",
                "Gitea outbox storage requires an absolute path and a bounded snapshot",
            ));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|_| storage("gitea_outbox_parent"))?;
        }
        let mut connection = Connection::open(path).map_err(|_| storage("gitea_outbox_open"))?;
        connection
            .busy_timeout(Duration::from_millis(DATABASE_BUSY_TIMEOUT_MS))
            .map_err(|_| storage("gitea_outbox_timeout"))?;
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|_| storage("gitea_outbox_version"))?;
        if version == 0 {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|_| storage("gitea_outbox_transaction"))?;
            let tables: i64 = transaction
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|_| storage("gitea_outbox_schema"))?;
            if tables != 0 {
                return Err(domain(
                    "gitea_outbox_unversioned",
                    "gitea.outbox",
                    "Existing unversioned database cannot be adopted as Gitea outbox state",
                ));
            }
            transaction
                .execute_batch(
                    "CREATE TABLE gitea_status_outbox (singleton INTEGER PRIMARY KEY CHECK(singleton=1), schema TEXT NOT NULL, snapshot BLOB NOT NULL);
                     PRAGMA user_version=1;",
                )
                .map_err(|_| storage("gitea_outbox_schema"))?;
            transaction
                .commit()
                .map_err(|_| storage("gitea_outbox_commit"))?;
        } else if version != OUTBOX_DATABASE_VERSION {
            return Err(domain(
                "gitea_outbox_version",
                "gitea.outbox",
                "Gitea outbox database version is unsupported",
            ));
        }
        for (pragma, value) in [("journal_mode", "WAL"), ("synchronous", "FULL")] {
            connection
                .pragma_update(None, pragma, value)
                .map_err(|_| storage("gitea_outbox_pragma"))?;
        }
        Ok(Self {
            connection,
            maximum_snapshot_bytes,
        })
    }

    /// Load the durable outbox, or an empty one when nothing was saved.
    ///
    /// # Errors
    /// Rejects foreign schemas, oversized or malformed snapshots.
    pub fn load(&self, limits: OutboxLimits) -> PortResult<StatusOutbox> {
        let row = self
            .connection
            .query_row(
                "SELECT schema, snapshot FROM gitea_status_outbox WHERE singleton=1",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)),
            )
            .optional()
            .map_err(|_| storage("gitea_outbox_read"))?;
        let Some((schema, bytes)) = row else {
            return StatusOutbox::new(limits).map_err(projection_failure);
        };
        if schema != OUTBOX_DATABASE_SCHEMA || bytes.len() > self.maximum_snapshot_bytes {
            return Err(domain(
                "gitea_outbox_snapshot",
                "gitea.outbox",
                "Gitea outbox snapshot has a foreign schema or exceeds its bound",
            ));
        }
        let snapshot: OutboxSnapshot = serde_json::from_slice(&bytes).map_err(|_| {
            domain(
                "gitea_outbox_snapshot",
                "gitea.outbox",
                "Gitea outbox snapshot is malformed",
            )
        })?;
        StatusOutbox::restore(snapshot, limits).map_err(projection_failure)
    }

    /// Atomically replace the durable snapshot.
    ///
    /// # Errors
    /// Rejects oversized snapshots and storage failures.
    pub fn save(&mut self, outbox: &StatusOutbox) -> PortResult<()> {
        let bytes = serde_json::to_vec(&outbox.snapshot())
            .map_err(|_| infrastructure("gitea_outbox_encode", "Outbox snapshot encoding failed"))?;
        if bytes.len() > self.maximum_snapshot_bytes {
            return Err(domain(
                "gitea_outbox_snapshot",
                "gitea.outbox",
                "Gitea outbox snapshot exceeds its bound",
            ));
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| storage("gitea_outbox_transaction"))?;
        transaction
            .execute(
                "INSERT INTO gitea_status_outbox (singleton, schema, snapshot) VALUES (1, ?1, ?2)
                 ON CONFLICT(singleton) DO UPDATE SET schema=excluded.schema, snapshot=excluded.snapshot",
                params![OUTBOX_DATABASE_SCHEMA, bytes],
            )
            .map_err(|_| storage("gitea_outbox_write"))?;
        transaction
            .commit()
            .map_err(|_| storage("gitea_outbox_commit"))
    }
}

fn storage(code: &str) -> PortFailure {
    infrastructure(code, "Gitea outbox storage failed")
}
