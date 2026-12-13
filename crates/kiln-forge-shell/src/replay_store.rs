//! Parameterized durable SQLite replay store shared across forge adapters
//! (`kiln-adapter-gitea`, `kiln-adapter-github`, and peers).
//!
//! Every SQL statement and table name is baked in at compile time via
//! [`crate::replay_store_schema!`], guaranteeing zero dynamic SQL interpolation
//! and 100% compatibility with existing forge databases.

use std::marker::PhantomData;
use std::path::Path;
use std::time::Duration;

use kiln_ci_core::forge_adapter::{
    REPLAY_DATABASE_VERSION as DATABASE_VERSION,
    REPLAY_WAL_AUTOCHECKPOINT_PAGES as WAL_AUTOCHECKPOINT_PAGES, ReplayCodecError,
    ReplayReservation, ReplayStoreLimits, RunPhase, decode_bounded_json, encode_bounded_json,
    sqlite_bounded_count, validate_replay_store_limits,
};
use kiln_provider_api::{PortFailure, PortResult};
use kiln_types::ContentId;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{domain_err, infra_err};

/// Compile-time SQL queries and identity labels for one forge's durable SQLite
/// replay store. Construct via [`crate::replay_store_schema!`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReplayStoreSchema {
    pub prefix: &'static str,
    pub display_name: &'static str,
    pub database_schema: &'static str,
    pub busy_timeout_ms: u64,
    pub sql_init_batch: &'static str,
    pub sql_insert_meta: &'static str,
    pub sql_select_meta: &'static str,
    pub sql_select_delivery: &'static str,
    pub sql_count_deliveries: &'static str,
    pub sql_select_run_immutable: &'static str,
    pub sql_count_runs: &'static str,
    pub sql_insert_run: &'static str,
    pub sql_insert_delivery: &'static str,
    pub sql_select_run: &'static str,
    pub sql_select_next_work_after: &'static str,
    pub sql_select_next_work_first: &'static str,
    pub sql_count_active: &'static str,
    pub sql_update_run: &'static str,
    pub sql_select_read_only_run: &'static str,
}

/// Construct a compile-time [`ReplayStoreSchema`] with static SQL statements.
#[macro_export]
macro_rules! replay_store_schema {
    (
        prefix: $prefix:literal,
        display_name: $display:literal,
        database_schema: $schema:expr,
        busy_timeout_ms: $busy_ms:expr $(,)?
    ) => {
        $crate::replay_store::ReplayStoreSchema {
            prefix: $prefix,
            display_name: $display,
            database_schema: $schema,
            busy_timeout_ms: $busy_ms,
            sql_init_batch: concat!(
                "CREATE TABLE ", $prefix, "_meta (singleton INTEGER PRIMARY KEY CHECK(singleton=1), schema TEXT NOT NULL, profile_identity TEXT NOT NULL);\n",
                "CREATE TABLE ", $prefix, "_runs (run_identity TEXT PRIMARY KEY NOT NULL, immutable_identity TEXT NOT NULL, version INTEGER NOT NULL, phase TEXT NOT NULL, work INTEGER NOT NULL, record BLOB NOT NULL);\n",
                "CREATE INDEX ", $prefix, "_work ON ", $prefix, "_runs(work, run_identity);\n",
                "CREATE TABLE ", $prefix, "_deliveries (delivery_id TEXT PRIMARY KEY NOT NULL, body_identity TEXT NOT NULL, run_identity TEXT NOT NULL REFERENCES ", $prefix, "_runs(run_identity));\n",
                "PRAGMA user_version=1;"
            ),
            sql_insert_meta: concat!("INSERT INTO ", $prefix, "_meta VALUES (1, ?1, ?2)"),
            sql_select_meta: concat!("SELECT schema, profile_identity FROM ", $prefix, "_meta WHERE singleton=1"),
            sql_select_delivery: concat!("SELECT body_identity, run_identity FROM ", $prefix, "_deliveries WHERE delivery_id=?1"),
            sql_count_deliveries: concat!("SELECT COUNT(*) FROM ", $prefix, "_deliveries"),
            sql_select_run_immutable: concat!("SELECT immutable_identity FROM ", $prefix, "_runs WHERE run_identity=?1"),
            sql_count_runs: concat!("SELECT COUNT(*) FROM ", $prefix, "_runs"),
            sql_insert_run: concat!("INSERT INTO ", $prefix, "_runs (run_identity, immutable_identity, version, phase, work, record) VALUES (?1,?2,0,?3,?4,?5)"),
            sql_insert_delivery: concat!("INSERT INTO ", $prefix, "_deliveries (delivery_id,body_identity,run_identity) VALUES (?1,?2,?3)"),
            sql_select_run: concat!("SELECT version, record FROM ", $prefix, "_runs WHERE run_identity=?1"),
            sql_select_next_work_after: concat!("SELECT version,record FROM ", $prefix, "_runs WHERE work=1 AND run_identity>?1 ORDER BY run_identity LIMIT 1"),
            sql_select_next_work_first: concat!("SELECT version,record FROM ", $prefix, "_runs WHERE work=1 ORDER BY run_identity LIMIT 1"),
            sql_count_active: concat!("SELECT COUNT(*) FROM ", $prefix, "_runs WHERE phase NOT IN ('queued','terminal')"),
            sql_update_run: concat!("UPDATE ", $prefix, "_runs SET version=?1, phase=?2, work=?3, record=?4 WHERE run_identity=?5 AND immutable_identity=?6 AND version=?7"),
            sql_select_read_only_run: concat!("SELECT version, CASE WHEN length(record)<=?2 THEN record ELSE NULL END, immutable_identity, phase, work FROM ", $prefix, "_runs WHERE run_identity=?1"),
        }
    };
}

/// Define a forge-specific `replay` module surface (`Reservation`,
/// `StoreLimits`, `REPLAY_SCHEMA`, `SqliteStore`) backed by
/// [`crate::replay_store::ForgeReplayStore`].
#[macro_export]
macro_rules! define_forge_replay_store {
    (
        prefix: $prefix:literal,
        display_name: $display:literal,
        database_schema: $schema:literal,
        busy_timeout_ms: $busy_ms:expr,
        verified_event: $event:ty,
        run_record: $run_record:ty $(,)?
    ) => {
        pub use kiln_ci_core::forge_adapter::{
            ReplayReservation as Reservation, ReplayStoreLimits as StoreLimits,
        };

        pub(crate) const REPLAY_SCHEMA: $crate::replay_store::ReplayStoreSchema =
            $crate::replay_store_schema!(
                prefix: $prefix,
                display_name: $display,
                database_schema: $schema,
                busy_timeout_ms: $busy_ms,
            );

        #[derive(Debug)]
        pub struct SqliteStore($crate::replay_store::ForgeReplayStore<$run_record>);

        impl SqliteStore {
            pub(crate) fn into_inner(
                self,
            ) -> $crate::replay_store::ForgeReplayStore<$run_record> {
                self.0
            }

            pub fn open(
                path: &std::path::Path,
                profile_identity: kiln_types::ContentId,
                limits: StoreLimits,
            ) -> kiln_provider_api::PortResult<Self> {
                $crate::replay_store::ForgeReplayStore::open(
                    REPLAY_SCHEMA,
                    path,
                    profile_identity,
                    limits,
                )
                .map(Self)
            }

            pub fn reserve(
                &mut self,
                event: &$event,
                record: $run_record,
            ) -> kiln_provider_api::PortResult<Reservation> {
                self.0
                    .reserve(event.delivery_id(), event.body_identity(), record)
            }

            pub fn load(
                &self,
                run: &kiln_types::ContentId,
            ) -> kiln_provider_api::PortResult<Option<$run_record>> {
                self.0.load(run)
            }

            pub fn next_work(
                &self,
                after: Option<&str>,
            ) -> kiln_provider_api::PortResult<Option<$run_record>> {
                self.0.next_work(after)
            }

            pub fn active_count(&self) -> kiln_provider_api::PortResult<usize> {
                self.0.active_count()
            }

            pub fn save(
                &mut self,
                record: &mut $run_record,
            ) -> kiln_provider_api::PortResult<()> {
                self.0.save(record)
            }
        }
    };
}

/// Operations required on a durable forge run record persisted by
/// [`ForgeReplayStore`].
pub trait ReplayRunRecord: Serialize + DeserializeOwned {
    fn run_identity(&self) -> &ContentId;
    fn immutable_identity(&self) -> &ContentId;
    fn profile_identity(&self) -> &ContentId;
    fn phase(&self) -> RunPhase;
    fn has_work(&self) -> bool;
    fn version(&self) -> u64;
    fn set_version(&mut self, version: u64);
    fn restore_state(&mut self) -> PortResult<()>;
}

/// Durable SQLite replay store parameterized by a forge's [`ReplayStoreSchema`]
/// and concrete [`ReplayRunRecord`] type.
#[derive(Debug)]
pub struct ForgeReplayStore<R> {
    connection: Connection,
    profile_identity: ContentId,
    limits: ReplayStoreLimits,
    schema: ReplayStoreSchema,
    _marker: PhantomData<fn() -> R>,
}

impl<R: ReplayRunRecord> ForgeReplayStore<R> {
    /// Open or initialize a durable replay database bound to `profile_identity`.
    pub fn open(
        schema: ReplayStoreSchema,
        path: &Path,
        profile_identity: ContentId,
        limits: ReplayStoreLimits,
    ) -> PortResult<Self> {
        let p = schema.prefix;
        let d = schema.display_name;
        validate_replay_store_limits(
            path.is_absolute(),
            limits,
            &format!("{p}_store_profile"),
            &format!("{p}_store_bound"),
            &format!("{p}.store"),
            &format!("{d} storage requires an absolute path and positive bounded retention"),
            &format!("{d} storage bound exceeds SQLite count semantics"),
        )?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|_| storage_err(&schema, "store_parent"))?;
        }
        let mut connection =
            Connection::open(path).map_err(|_| storage_err(&schema, "store_open"))?;
        connection
            .busy_timeout(Duration::from_millis(schema.busy_timeout_ms))
            .map_err(|_| storage_err(&schema, "store_timeout"))?;
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|_| storage_err(&schema, "store_version"))?;
        if version == 0 {
            let tables: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|_| storage_err(&schema, "store_schema"))?;
            if tables != 0 {
                return Err(store_domain(
                    &schema,
                    "store_unversioned",
                    "store",
                    &format!("Existing unversioned database cannot be adopted as {d} replay state"),
                ));
            }
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|_| storage_err(&schema, "store_transaction"))?;
            transaction
                .execute_batch(schema.sql_init_batch)
                .map_err(|_| storage_err(&schema, "store_schema"))?;
            transaction
                .execute(
                    schema.sql_insert_meta,
                    params![schema.database_schema, profile_identity.as_str()],
                )
                .map_err(|_| storage_err(&schema, "store_metadata"))?;
            transaction
                .commit()
                .map_err(|_| storage_err(&schema, "store_commit"))?;
        } else if version != DATABASE_VERSION {
            return Err(store_domain(
                &schema,
                "store_version",
                "store",
                &format!("{d} replay database version is unsupported"),
            ));
        }
        let metadata = connection
            .query_row(schema.sql_select_meta, [], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|_| storage_err(&schema, "store_metadata"))?;
        if metadata.0 != schema.database_schema || metadata.1 != profile_identity.as_str() {
            return Err(store_domain(
                &schema,
                "store_profile_conflict",
                "store",
                &format!("{d} replay state belongs to a different schema or exact service profile"),
            ));
        }
        connection
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(|_| storage_err(&schema, "store_journal"))?;
        connection
            .pragma_update(None, "synchronous", "FULL")
            .map_err(|_| storage_err(&schema, "store_sync"))?;
        connection
            .pragma_update(None, "foreign_keys", "ON")
            .map_err(|_| storage_err(&schema, "store_foreign_keys"))?;
        connection
            .pragma_update(None, "wal_autocheckpoint", WAL_AUTOCHECKPOINT_PAGES)
            .map_err(|_| storage_err(&schema, "store_checkpoint"))?;
        Ok(Self {
            connection,
            profile_identity,
            limits,
            schema,
            _marker: PhantomData,
        })
    }

    /// Idempotently reserve one verified webhook delivery and its planned run.
    pub fn reserve(
        &mut self,
        delivery_id: &str,
        body_identity: &ContentId,
        mut record: R,
    ) -> PortResult<ReplayReservation> {
        let d = self.schema.display_name;
        record.restore_state()?;
        if record.profile_identity() != &self.profile_identity {
            return Err(store_domain(
                &self.schema,
                "store_profile_conflict",
                "store",
                &format!("{d} run profile differs from durable storage"),
            ));
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| storage_err(&self.schema, "store_transaction"))?;
        let delivery = transaction
            .query_row(
                self.schema.sql_select_delivery,
                params![delivery_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|_| storage_err(&self.schema, "delivery_read"))?;
        if let Some((body, run)) = delivery {
            if body != body_identity.as_str() || run != record.run_identity().as_str() {
                return Err(store_domain(
                    &self.schema,
                    "delivery_conflict",
                    "delivery",
                    &format!("{d} delivery identity conflicts with its durable body or candidate"),
                ));
            }
            transaction
                .commit()
                .map_err(|_| storage_err(&self.schema, "store_commit"))?;
            return Ok(ReplayReservation {
                run_identity: record.run_identity().clone(),
                inserted: false,
            });
        }
        let delivery_count: i64 = transaction
            .query_row(self.schema.sql_count_deliveries, [], |row| row.get(0))
            .map_err(|_| storage_err(&self.schema, "delivery_count"))?;
        if delivery_count >= sqlite_count(&self.schema, self.limits.maximum_deliveries)? {
            return Err(retention_error(&self.schema));
        }
        let existing = transaction
            .query_row(
                self.schema.sql_select_run_immutable,
                params![record.run_identity().as_str()],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| storage_err(&self.schema, "run_read"))?;
        let inserted = match existing {
            Some(identity) => {
                if identity != record.immutable_identity().as_str() {
                    return Err(store_domain(
                        &self.schema,
                        "candidate_conflict",
                        "run",
                        &format!(
                            "{d} candidate identity conflicts with the exact durable pipeline"
                        ),
                    ));
                }
                false
            }
            None => {
                let count: i64 = transaction
                    .query_row(self.schema.sql_count_runs, [], |row| row.get(0))
                    .map_err(|_| storage_err(&self.schema, "run_count"))?;
                if count >= sqlite_count(&self.schema, self.limits.maximum_runs)? {
                    return Err(retention_error(&self.schema));
                }
                let bytes = encode(&self.schema, &record, self.limits.maximum_record_bytes)?;
                transaction
                    .execute(
                        self.schema.sql_insert_run,
                        params![
                            record.run_identity().as_str(),
                            record.immutable_identity().as_str(),
                            record.phase().as_str(),
                            record.has_work(),
                            bytes
                        ],
                    )
                    .map_err(|_| storage_err(&self.schema, "run_insert"))?;
                true
            }
        };
        transaction
            .execute(
                self.schema.sql_insert_delivery,
                params![
                    delivery_id,
                    body_identity.as_str(),
                    record.run_identity().as_str()
                ],
            )
            .map_err(|_| storage_err(&self.schema, "delivery_insert"))?;
        transaction
            .commit()
            .map_err(|_| storage_err(&self.schema, "store_commit"))?;
        Ok(ReplayReservation {
            run_identity: record.run_identity().clone(),
            inserted,
        })
    }

    /// Load one durable run record by `run` identity.
    pub fn load(&self, run: &ContentId) -> PortResult<Option<R>> {
        let row = self
            .connection
            .query_row(
                self.schema.sql_select_run,
                params![run.as_str()],
                stored_row,
            )
            .optional()
            .map_err(|_| storage_err(&self.schema, "run_read"))?;
        row.map(|(version, bytes)| {
            decode(
                &self.schema,
                version,
                &bytes,
                &self.profile_identity,
                self.limits.maximum_record_bytes,
            )
        })
        .transpose()
    }

    /// Fetch the next run record with pending work in round-robin order after `after`.
    pub fn next_work(&self, after: Option<&str>) -> PortResult<Option<R>> {
        let mut row = self
            .connection
            .query_row(
                self.schema.sql_select_next_work_after,
                params![after.unwrap_or("")],
                stored_row,
            )
            .optional()
            .map_err(|_| storage_err(&self.schema, "work_read"))?;
        if row.is_none() && after.is_some() {
            row = self
                .connection
                .query_row(self.schema.sql_select_next_work_first, [], stored_row)
                .optional()
                .map_err(|_| storage_err(&self.schema, "work_read"))?;
        }
        row.map(|(version, bytes)| {
            decode(
                &self.schema,
                version,
                &bytes,
                &self.profile_identity,
                self.limits.maximum_record_bytes,
            )
        })
        .transpose()
    }

    /// Count durable runs currently in non-queued, non-terminal phases.
    pub fn active_count(&self) -> PortResult<usize> {
        let count: i64 = self
            .connection
            .query_row(self.schema.sql_count_active, [], |row| row.get(0))
            .map_err(|_| storage_err(&self.schema, "active_count"))?;
        usize::try_from(count).map_err(|_| storage_err(&self.schema, "active_count"))
    }

    /// Optimistically update one run record using compare-and-swap on `version`.
    pub fn save(&mut self, record: &mut R) -> PortResult<()> {
        let d = self.schema.display_name;
        record.restore_state()?;
        if record.profile_identity() != &self.profile_identity {
            return Err(store_domain(
                &self.schema,
                "store_profile_conflict",
                "store",
                &format!("{d} run profile differs from durable storage"),
            ));
        }
        let version = i64::try_from(record.version())
            .map_err(|_| storage_err(&self.schema, "run_revision"))?;
        let next_version = version
            .checked_add(1)
            .ok_or_else(|| storage_err(&self.schema, "run_revision"))?;
        let bytes = encode(&self.schema, record, self.limits.maximum_record_bytes)?;
        let updated = self
            .connection
            .execute(
                self.schema.sql_update_run,
                params![
                    next_version,
                    record.phase().as_str(),
                    record.has_work(),
                    bytes,
                    record.run_identity().as_str(),
                    record.immutable_identity().as_str(),
                    version
                ],
            )
            .map_err(|_| storage_err(&self.schema, "run_update"))?;
        if updated != 1 {
            return Err(store_domain(
                &self.schema,
                "run_stale",
                "run",
                &format!("{d} run changed before its reserved transition"),
            ));
        }
        let next_u64 =
            u64::try_from(next_version).map_err(|_| storage_err(&self.schema, "run_revision"))?;
        record.set_version(next_u64);
        Ok(())
    }
}

/// Open a replay database read-only and load one bounded, verified run record.
pub fn load_read_only<R: ReplayRunRecord>(
    schema: &ReplayStoreSchema,
    path: &Path,
    profile: &ContentId,
    run: &ContentId,
    maximum_record_bytes: usize,
) -> PortResult<R> {
    let d = schema.display_name;
    let maximum = sqlite_count(schema, maximum_record_bytes)?;
    let mut connection =
        Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| storage_err(schema, "store_open"))?;
    connection
        .busy_timeout(Duration::from_millis(schema.busy_timeout_ms))
        .map_err(|_| storage_err(schema, "store_timeout"))?;
    let transaction = connection
        .transaction()
        .map_err(|_| storage_err(schema, "store_transaction"))?;
    let version: i64 = transaction
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|_| storage_err(schema, "store_version"))?;
    if version != DATABASE_VERSION {
        return Err(store_domain(
            schema,
            "store_version",
            "store",
            &format!("{d} replay database version is unsupported"),
        ));
    }
    let metadata = transaction
        .query_row(schema.sql_select_meta, [], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|_| storage_err(schema, "store_metadata"))?;
    if metadata.0 != schema.database_schema || metadata.1 != profile.as_str() {
        return Err(store_domain(
            schema,
            "store_profile_conflict",
            "store",
            &format!("{d} replay state belongs to a different schema or exact service profile"),
        ));
    }
    // Bound the BLOB in SQLite before rusqlite allocates its bytes.
    let row = transaction
        .query_row(
            schema.sql_select_read_only_run,
            params![run.as_str(), maximum],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<Vec<u8>>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, bool>(4)?,
                ))
            },
        )
        .optional()
        .map_err(|_| storage_err(schema, "run_read"))?
        .ok_or_else(|| {
            store_domain(
                schema,
                "run_missing",
                "run",
                &format!("{d} run does not exist"),
            )
        })?;
    let bytes = row.1.ok_or_else(|| {
        store_domain(
            schema,
            "run_bound",
            "run",
            &format!("{d} stored run exceeds its durable byte bound"),
        )
    })?;
    let record: R = decode(schema, row.0, &bytes, profile, maximum_record_bytes)?;
    if record.run_identity() != run
        || record.immutable_identity().as_str() != row.2
        || record.phase().as_str() != row.3
        || record.has_work() != row.4
    {
        return Err(store_domain(
            schema,
            "run_record",
            "run",
            &format!("{d} stored row disagrees with its validated run"),
        ));
    }
    Ok(record)
}

fn stored_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, Vec<u8>)> {
    Ok((row.get(0)?, row.get(1)?))
}

fn encode<R: Serialize>(
    schema: &ReplayStoreSchema,
    record: &R,
    maximum: usize,
) -> PortResult<Vec<u8>> {
    encode_bounded_json(record, maximum).map_err(|error| match error {
        ReplayCodecError::CodecFailed => storage_err(schema, "run_encoding"),
        ReplayCodecError::ExceedsBound => store_domain(
            schema,
            "run_bound",
            "run",
            &format!("{} run exceeds its durable byte bound", schema.display_name),
        ),
    })
}

fn decode<R: ReplayRunRecord>(
    schema: &ReplayStoreSchema,
    version: i64,
    bytes: &[u8],
    profile: &ContentId,
    maximum: usize,
) -> PortResult<R> {
    let d = schema.display_name;
    let mut record: R = decode_bounded_json(bytes, maximum).map_err(|error| match error {
        ReplayCodecError::CodecFailed => storage_err(schema, "run_decoding"),
        ReplayCodecError::ExceedsBound => store_domain(
            schema,
            "run_bound",
            "run",
            &format!("{d} stored run exceeds its durable byte bound"),
        ),
    })?;
    let parsed_version = u64::try_from(version).map_err(|_| storage_err(schema, "run_revision"))?;
    record.set_version(parsed_version);
    if record.profile_identity() != profile {
        return Err(store_domain(
            schema,
            "store_profile_conflict",
            "store",
            &format!("{d} run profile differs from durable storage"),
        ));
    }
    record.restore_state()?;
    Ok(record)
}

fn sqlite_count(schema: &ReplayStoreSchema, value: usize) -> PortResult<i64> {
    let p = schema.prefix;
    let d = schema.display_name;
    sqlite_bounded_count(
        value,
        &format!("{p}_store_bound"),
        &format!("{p}.store"),
        &format!("{d} storage bound exceeds SQLite count semantics"),
    )
    .map_err(Into::into)
}

fn store_domain(
    schema: &ReplayStoreSchema,
    code_suffix: &str,
    field_suffix: &str,
    message: &str,
) -> PortFailure {
    domain_err(
        &format!("{}_{code_suffix}", schema.prefix),
        &format!("{}.{field_suffix}", schema.prefix),
        message,
    )
}

fn storage_err(schema: &ReplayStoreSchema, code_suffix: &str) -> PortFailure {
    infra_err(
        &format!("{}_{code_suffix}", schema.prefix),
        &format!("{} durable storage operation failed", schema.display_name),
    )
}

fn retention_error(schema: &ReplayStoreSchema) -> PortFailure {
    store_domain(
        schema,
        "replay_capacity",
        "store",
        &format!(
            "{} replay retention is full; no replay records were evicted",
            schema.display_name
        ),
    )
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};
    use tempfile::TempDir;

    use super::*;

    const TEST_SCHEMA: ReplayStoreSchema = crate::replay_store_schema!(
        prefix: "demo",
        display_name: "Demo",
        database_schema: "kiln.demo-replay.v1",
        busy_timeout_ms: 500,
    );

    #[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
    struct TestRun {
        run_identity: ContentId,
        immutable_identity: ContentId,
        profile_identity: ContentId,
        phase: RunPhase,
        work: bool,
        #[serde(skip)]
        version: u64,
    }

    impl ReplayRunRecord for TestRun {
        fn run_identity(&self) -> &ContentId {
            &self.run_identity
        }
        fn immutable_identity(&self) -> &ContentId {
            &self.immutable_identity
        }
        fn profile_identity(&self) -> &ContentId {
            &self.profile_identity
        }
        fn phase(&self) -> RunPhase {
            self.phase
        }
        fn has_work(&self) -> bool {
            self.work
        }
        fn version(&self) -> u64 {
            self.version
        }
        fn set_version(&mut self, version: u64) {
            self.version = version;
        }
        fn restore_state(&mut self) -> PortResult<()> {
            Ok(())
        }
    }

    fn cid(ch: char) -> ContentId {
        let hex: String = std::iter::repeat_n(ch, 64).collect();
        ContentId::from_blake3_hex(hex).unwrap_or_else(|_| unreachable!())
    }

    #[test]
    fn replay_store_round_trip_cas_and_read_only() {
        let dir = TempDir::new().unwrap_or_else(|_| unreachable!());
        let db = dir.path().join("demo.sqlite");
        let profile = cid('a');
        let limits = ReplayStoreLimits {
            maximum_runs: 4,
            maximum_deliveries: 8,
            maximum_record_bytes: 8_192,
        };
        let mut store =
            ForgeReplayStore::<TestRun>::open(TEST_SCHEMA, &db, profile.clone(), limits)
                .unwrap_or_else(|_| unreachable!());
        let run = TestRun {
            run_identity: cid('b'),
            immutable_identity: cid('c'),
            profile_identity: profile.clone(),
            phase: RunPhase::Queued,
            work: true,
            version: 0,
        };
        let res = store
            .reserve("delivery-1", &cid('d'), run.clone())
            .unwrap_or_else(|_| unreachable!());
        assert!(res.inserted);
        let dup = store
            .reserve("delivery-1", &cid('d'), run.clone())
            .unwrap_or_else(|_| unreachable!());
        assert!(!dup.inserted);
        assert!(store.reserve("delivery-1", &cid('e'), run).is_err());
        assert_eq!(store.active_count().unwrap_or_else(|_| unreachable!()), 0);

        let mut loaded = store
            .next_work(None)
            .unwrap_or_else(|_| unreachable!())
            .unwrap_or_else(|| unreachable!());
        loaded.phase = RunPhase::Active;
        store.save(&mut loaded).unwrap_or_else(|_| unreachable!());
        assert_eq!(loaded.version, 1);
        assert_eq!(store.active_count().unwrap_or_else(|_| unreachable!()), 1);

        let ro: TestRun = load_read_only(
            &TEST_SCHEMA,
            &db,
            &profile,
            &cid('b'),
            limits.maximum_record_bytes,
        )
        .unwrap_or_else(|_| unreachable!());
        assert_eq!(ro.phase, RunPhase::Active);
        assert_eq!(ro.version, 1);
    }
}
