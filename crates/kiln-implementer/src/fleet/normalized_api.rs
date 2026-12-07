//! Normalized-table dual-write mode, backfill and parity verification entry points.

use super::normalized_delta::reconcile_normalized_fleet_tables;
use super::normalized_meta::{
    ensure_normalized_tables_exist, read_fleet_meta, read_meta_u64, upsert_fleet_meta,
};
use super::normalized_parity::compute_normalized_parity;
use super::txn::{begin, load_fleet};
use super::watch_log::insert_watch_log_row_if_missing;
use super::{
    Access, DualWriteMode, META_KEY_BACKFILLED_AT_MS, META_KEY_MIGRATED_FROM_BLOB,
    META_KEY_NORMALIZATION_VERSION, META_KEY_STATE_VERSION, NORMALIZATION_VERSION_V2,
    NormalizedBackfillReport, NormalizedParityReport,
};
use crate::{Implementer, text};

impl Implementer {
    /// Configure whether fleet mutations mirror state into both the legacy
    /// `implementation_state` `"fleet"` blob and the normalized SQLite tables
    /// (`DualWriteMode::Enabled`), or write only to the normalized tables
    /// (`DualWriteMode::NormalizedOnly`).
    // r[impl kiln.storage.dual_write]
    pub fn set_dual_write_mode(&mut self, mode: DualWriteMode) {
        self.dual_write_mode = mode;
    }

    /// Currently active [`DualWriteMode`] for fleet state persistence.
    #[must_use]
    pub const fn dual_write_mode(&self) -> DualWriteMode {
        self.dual_write_mode
    }

    /// Idempotently backfill all normalized fleet tables (`fleet_claims`,
    /// `fleet_sessions`, `fleet_session_placing`, `fleet_decisions`,
    /// `fleet_swarms`, `fleet_swarm_members`, `fleet_swarm_posts`,
    /// `fleet_machine_specs`, `fleet_machine_statuses`, `fleet_pauses`,
    /// `fleet_taints`, `fleet_disruption_budgets`, `fleet_finalizers`,
    /// `fleet_meta`) and any unmirrored watch ring entries from the legacy
    /// `implementation_state` (`kind = 'fleet'`) blob in a single `IMMEDIATE`
    /// SQLite transaction.
    ///
    /// # Errors
    /// Returns a store or schema diagnostic if the legacy blob is unsupported,
    /// normalized tables are missing, or row counts exceed bounds.
    // r[impl kiln.storage.migration] r[impl kiln.storage.normalized_tables]
    // r[impl kiln.storage.fleet_full_normalization] r[impl kiln.storage.fleet_row_delta]
    pub fn backfill_normalized_fleet_tables(&mut self) -> Result<NormalizedBackfillReport, String> {
        let now_ms = self.now_ms();
        let transaction = begin(&mut self.connection, Access::Write)?;
        ensure_normalized_tables_exist(&transaction)?;
        let (fleet, legacy_version) = load_fleet(&transaction)?;
        let already_migrated =
            read_fleet_meta(&transaction, META_KEY_MIGRATED_FROM_BLOB)?.as_deref() == Some("1");
        let counts = reconcile_normalized_fleet_tables(&transaction, &fleet)?;
        let mut watch_events: usize = 0;
        for event in &fleet.watch.events {
            let inserted = insert_watch_log_row_if_missing(&transaction, event)?;
            if inserted {
                watch_events = watch_events.saturating_add(1);
            }
        }
        if read_meta_u64(&transaction, META_KEY_STATE_VERSION)?.is_none() {
            upsert_fleet_meta(
                &transaction,
                META_KEY_STATE_VERSION,
                &legacy_version.to_string(),
            )?;
        }
        upsert_fleet_meta(&transaction, META_KEY_BACKFILLED_AT_MS, &now_ms.to_string())?;
        upsert_fleet_meta(&transaction, META_KEY_MIGRATED_FROM_BLOB, "1")?;
        upsert_fleet_meta(
            &transaction,
            META_KEY_NORMALIZATION_VERSION,
            NORMALIZATION_VERSION_V2,
        )?;
        transaction.commit().map_err(text)?;
        Ok(NormalizedBackfillReport {
            schema: fleet.schema,
            head_rv: fleet.watch.head_rv(),
            backfilled_at_ms: now_ms,
            claims: counts.claims,
            sessions: counts.sessions,
            decisions: counts.decisions,
            swarms: counts.swarms,
            disruption_budgets: counts.disruption_budgets,
            machine_specs: counts.machine_specs,
            machine_statuses: counts.machine_statuses,
            pauses: counts.pauses,
            taints: counts.taints,
            finalizers: counts.finalizers,
            watch_events,
            already_migrated,
        })
    }

    /// Verify exact parity between the legacy `implementation_state` `"fleet"`
    /// blob and all normalized fleet tables inside one consistent read
    /// transaction.
    ///
    /// Checks claims (and `next_fence`), sessions, placing, decisions, swarms
    /// (runs, members, posts), disruption budgets, machine specs, machine
    /// statuses, pauses, taints, finalizers, indexed columns against
    /// `payload_json`, and `head_rv`.
    ///
    /// # Errors
    /// Returns a store or schema diagnostic when normalized tables are missing
    /// or SQLite cannot read the snapshot.
    // r[impl kiln.storage.dual_write] r[impl kiln.storage.normalized_tables]
    pub fn verify_normalized_fleet_parity(&self) -> Result<NormalizedParityReport, String> {
        let transaction = self.connection.unchecked_transaction().map_err(text)?;
        ensure_normalized_tables_exist(&transaction)?;
        let (legacy, _) = load_fleet(&transaction)?;
        let report = compute_normalized_parity(&transaction, &legacy)?;
        transaction.commit().map_err(text)?;
        Ok(report)
    }
}
