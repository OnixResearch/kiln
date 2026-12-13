//! Shared status outbox drain, failure classification, and durable SQLite
//! snapshot store used by forge adapters (`kiln-adapter-gitea`,
//! `kiln-adapter-github`, and peers).

use std::path::Path;
use std::time::Duration;

use kiln_ci_core::forge_projection::{
    BindingRefusal, CandidateBinding, CommitState, DeliveryRecord, DeliveryRequest, DeliveryResult,
    OutboxLimits, OutboxSnapshot, ProjectionError, StatusContext, StatusOutbox, StatusUpdate,
};
use kiln_provider_api::{PortFailure, PortResult};
use kiln_types::ContentId;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::service_runtime::{ForgeStatusPlan, StatusState};
use crate::{domain_err, infra_err};

/// Durable outbox database schema version.
pub const OUTBOX_DATABASE_VERSION: i64 = 1;
/// Largest admitted durable outbox snapshot, in bytes (`16 MiB`).
pub const MAX_OUTBOX_SNAPSHOT_BYTES: usize = 16_777_216;

/// Why a verified event did not bind to an admitted candidate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindError {
    /// The verified event could not be expressed as a bounded hint.
    Hint(ProjectionError),
    /// The hint did not select exactly one admitted candidate.
    Refused(BindingRefusal),
}

/// Convert a pure forge-projection error into a domain [`PortFailure`].
#[must_use]
pub fn projection_failure(error: ProjectionError) -> PortFailure {
    domain_err(
        error.code(),
        "forge_projection",
        "Forge projection input was rejected",
    )
}

/// Borrowed fields from a forge status plan being bridged into a [`StatusUpdate`].
#[derive(Clone, Copy, Debug)]
pub struct StatusPlanFields<'a> {
    pub revision: &'a str,
    pub context: &'a str,
    pub state: CommitState,
    pub description: &'a str,
    pub run_identity: &'a ContentId,
}

/// Convert a forge [`StatusState`] into a core projection [`CommitState`].
#[must_use]
pub const fn status_state_to_commit_state(state: StatusState) -> CommitState {
    match state {
        StatusState::Pending => CommitState::Pending,
        StatusState::Success => CommitState::Success,
        StatusState::Failure => CommitState::Failure,
        StatusState::Error => CommitState::Error,
    }
}

/// Convert a core projection [`CommitState`] into a forge [`StatusState`].
#[must_use]
pub const fn commit_state_to_status_state(state: CommitState) -> StatusState {
    match state {
        CommitState::Pending => StatusState::Pending,
        CommitState::Success => StatusState::Success,
        CommitState::Failure => StatusState::Failure,
        CommitState::Error => StatusState::Error,
    }
}

/// Bridge a [`ForgeStatusPlan`] and its canonical description into a
/// [`StatusUpdate`] for `binding`.
pub fn update_from_forge_status_plan<P: ForgeStatusPlan>(
    binding: &CandidateBinding,
    plan: &P,
    description: &str,
    sequence: u64,
    revision_error_code: &str,
) -> PortResult<StatusUpdate> {
    build_status_update(
        binding,
        &StatusPlanFields {
            revision: plan.revision(),
            context: plan.context(),
            state: status_state_to_commit_state(plan.status_state()),
            description,
            run_identity: plan.run_identity(),
        },
        sequence,
        revision_error_code,
    )
}

/// Bridge a status plan's validated fields into a [`StatusUpdate`] for `binding`.
pub fn build_status_update(
    binding: &CandidateBinding,
    plan: &StatusPlanFields<'_>,
    sequence: u64,
    revision_error_code: &str,
) -> PortResult<StatusUpdate> {
    if plan.revision != binding.revision.as_str() {
        return Err(domain_err(
            revision_error_code,
            "status.revision",
            "Status plan revision differs from the bound candidate",
        ));
    }
    let context = StatusContext::parse(plan.context).map_err(projection_failure)?;
    StatusUpdate::for_binding(
        binding,
        context,
        sequence,
        plan.state,
        plan.description,
        plan.run_identity.as_str(),
    )
    .map_err(projection_failure)
}

/// Classify a port failure from a status or check-run write.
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
        if outbox
            .rate_limited_until(request.key.forge, now_ms)
            .is_some()
        {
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

/// Compile-time SQL queries and identity labels for one forge's durable SQLite
/// outbox snapshot store. Construct via [`crate::outbox_store_schema!`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OutboxStoreSchema {
    pub prefix: &'static str,
    pub display_name: &'static str,
    pub database_schema: &'static str,
    pub busy_timeout_ms: u64,
    pub sql_init_batch: &'static str,
    pub sql_select_snapshot: &'static str,
    pub sql_upsert_snapshot: &'static str,
}

/// Construct a compile-time [`OutboxStoreSchema`] with static SQL statements.
#[macro_export]
macro_rules! outbox_store_schema {
    (
        prefix: $prefix:literal,
        display_name: $display:literal,
        database_schema: $schema:expr,
        busy_timeout_ms: $busy_ms:expr $(,)?
    ) => {
        $crate::outbox_store::OutboxStoreSchema {
            prefix: $prefix,
            display_name: $display,
            database_schema: $schema,
            busy_timeout_ms: $busy_ms,
            sql_init_batch: concat!(
                "CREATE TABLE ",
                $prefix,
                "_status_outbox (singleton INTEGER PRIMARY KEY CHECK(singleton=1), schema TEXT NOT NULL, snapshot BLOB NOT NULL);\n",
                "PRAGMA user_version=1;"
            ),
            sql_select_snapshot: concat!(
                "SELECT schema, snapshot FROM ",
                $prefix,
                "_status_outbox WHERE singleton=1"
            ),
            sql_upsert_snapshot: concat!(
                "INSERT INTO ",
                $prefix,
                "_status_outbox (singleton, schema, snapshot) VALUES (1, ?1, ?2)\n",
                "ON CONFLICT(singleton) DO UPDATE SET schema=excluded.schema, snapshot=excluded.snapshot"
            ),
        }
    };
}

/// Durable SQLite snapshot store for [`StatusOutbox`], parameterized by a
/// forge's [`OutboxStoreSchema`].
#[derive(Debug)]
pub struct ForgeSqliteOutboxStore {
    connection: Connection,
    maximum_snapshot_bytes: usize,
    schema: OutboxStoreSchema,
}

impl ForgeSqliteOutboxStore {
    /// Open or create the outbox database.
    pub fn open(
        schema: OutboxStoreSchema,
        path: &Path,
        maximum_snapshot_bytes: usize,
    ) -> PortResult<Self> {
        let d = schema.display_name;
        if !path.is_absolute()
            || maximum_snapshot_bytes == 0
            || maximum_snapshot_bytes > MAX_OUTBOX_SNAPSHOT_BYTES
        {
            return Err(outbox_domain(
                &schema,
                "store_profile",
                &format!("{d} outbox storage requires an absolute path and a bounded snapshot"),
            ));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|_| storage(&schema, "parent"))?;
        }
        let mut connection = Connection::open(path).map_err(|_| storage(&schema, "open"))?;
        connection
            .busy_timeout(Duration::from_millis(schema.busy_timeout_ms))
            .map_err(|_| storage(&schema, "timeout"))?;
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|_| storage(&schema, "version"))?;
        if version == 0 {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|_| storage(&schema, "transaction"))?;
            let tables: i64 = transaction
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|_| storage(&schema, "schema"))?;
            if tables != 0 {
                return Err(outbox_domain(
                    &schema,
                    "unversioned",
                    &format!("Existing unversioned database cannot be adopted as {d} outbox state"),
                ));
            }
            transaction
                .execute_batch(schema.sql_init_batch)
                .map_err(|_| storage(&schema, "schema"))?;
            transaction
                .commit()
                .map_err(|_| storage(&schema, "commit"))?;
        } else if version != OUTBOX_DATABASE_VERSION {
            return Err(outbox_domain(
                &schema,
                "version",
                &format!("{d} outbox database version is unsupported"),
            ));
        }
        for (pragma, value) in [("journal_mode", "WAL"), ("synchronous", "FULL")] {
            connection
                .pragma_update(None, pragma, value)
                .map_err(|_| storage(&schema, "pragma"))?;
        }
        Ok(Self {
            connection,
            maximum_snapshot_bytes,
            schema,
        })
    }

    /// Load the durable outbox, or an empty one when nothing was saved.
    pub fn load(&self, limits: OutboxLimits) -> PortResult<StatusOutbox> {
        let d = self.schema.display_name;
        let row = self
            .connection
            .query_row(self.schema.sql_select_snapshot, [], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
            })
            .optional()
            .map_err(|_| storage(&self.schema, "read"))?;
        let Some((schema, bytes)) = row else {
            return StatusOutbox::new(limits).map_err(projection_failure);
        };
        if schema != self.schema.database_schema || bytes.len() > self.maximum_snapshot_bytes {
            return Err(outbox_domain(
                &self.schema,
                "snapshot",
                &format!("{d} outbox snapshot has a foreign schema or exceeds its bound"),
            ));
        }
        let snapshot: OutboxSnapshot = serde_json::from_slice(&bytes).map_err(|_| {
            outbox_domain(
                &self.schema,
                "snapshot",
                &format!("{d} outbox snapshot is malformed"),
            )
        })?;
        StatusOutbox::restore(snapshot, limits).map_err(projection_failure)
    }

    /// Atomically replace the durable snapshot.
    pub fn save(&mut self, outbox: &StatusOutbox) -> PortResult<()> {
        let bytes = serde_json::to_vec(&outbox.snapshot()).map_err(|_| {
            infra_err(
                &format!("{}_outbox_encode", self.schema.prefix),
                "Outbox snapshot encoding failed",
            )
        })?;
        if bytes.len() > self.maximum_snapshot_bytes {
            return Err(outbox_domain(
                &self.schema,
                "snapshot",
                &format!(
                    "{} outbox snapshot exceeds its bound",
                    self.schema.display_name
                ),
            ));
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| storage(&self.schema, "transaction"))?;
        transaction
            .execute(
                self.schema.sql_upsert_snapshot,
                params![self.schema.database_schema, bytes],
            )
            .map_err(|_| storage(&self.schema, "write"))?;
        transaction
            .commit()
            .map_err(|_| storage(&self.schema, "commit"))
    }
}

fn outbox_domain(schema: &OutboxStoreSchema, code_suffix: &str, message: &str) -> PortFailure {
    domain_err(
        &format!("{}_outbox_{code_suffix}", schema.prefix),
        &format!("{}.outbox", schema.prefix),
        message,
    )
}

fn storage(schema: &OutboxStoreSchema, code_suffix: &str) -> PortFailure {
    infra_err(
        &format!("{}_outbox_{code_suffix}", schema.prefix),
        &format!("{} outbox storage failed", schema.display_name),
    )
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    const TEST_OUTBOX_SCHEMA: OutboxStoreSchema = crate::outbox_store_schema!(
        prefix: "demo",
        display_name: "Demo",
        database_schema: "kiln.demo-status-outbox.v1",
        busy_timeout_ms: 500,
    );

    #[test]
    fn outbox_store_round_trip_and_bounds() {
        let dir = TempDir::new().unwrap_or_else(|_| unreachable!());
        let db = dir.path().join("outbox.sqlite");
        assert!(
            ForgeSqliteOutboxStore::open(TEST_OUTBOX_SCHEMA, Path::new("rel.sqlite"), 1024)
                .is_err()
        );
        assert!(ForgeSqliteOutboxStore::open(TEST_OUTBOX_SCHEMA, &db, 0).is_err());

        let mut store = ForgeSqliteOutboxStore::open(TEST_OUTBOX_SCHEMA, &db, 1 << 20)
            .unwrap_or_else(|_| unreachable!());
        let outbox = store
            .load(OutboxLimits::reviewed())
            .unwrap_or_else(|_| unreachable!());
        store.save(&outbox).unwrap_or_else(|_| unreachable!());

        let reopened = ForgeSqliteOutboxStore::open(TEST_OUTBOX_SCHEMA, &db, 1 << 20)
            .unwrap_or_else(|_| unreachable!());
        let loaded = reopened
            .load(OutboxLimits::reviewed())
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(loaded.snapshot(), outbox.snapshot());
    }
}
