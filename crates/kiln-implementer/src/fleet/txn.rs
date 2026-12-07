//! Fleet transaction plumbing: `with_fleet*` wrappers and state load/save.

use kiln_impl_core::{AttemptLedger, TransportLaunches, WorkLedger};
use kiln_types::Diagnostic;
use rusqlite::{Transaction, TransactionBehavior};

use super::normalized_delta::{
    reconcile_normalized_fleet_tables, sync_normalized_fleet_tables_delta,
};
use super::normalized_load::{apply_normalized_domain_rows, load_normalized_domain_rows};
use super::normalized_meta::{
    all_normalized_tables_exist, read_fleet_meta, read_meta_u64, upsert_fleet_meta,
};
use super::normalized_parity::overlay_normalized_fleet_tables;
use super::watch_log::insert_watch_log_row_if_missing;
use super::{
    Access, DualWriteMode, FLEET_STATE_KIND, FLEET_STATE_SCHEMA, FleetState, Ledgers,
    META_KEY_MIGRATED_FROM_BLOB, META_KEY_NORMALIZATION_VERSION, META_KEY_SCHEMA,
    META_KEY_STATE_VERSION, NORMALIZATION_VERSION_V2,
};
use crate::authority_bridge::DispatchGate;
use crate::{
    ATTEMPT_KIND, Implementer, TRANSPORT_LAUNCH_KIND, WORK_KIND, diagnostic, load, load_version,
    save, text,
};

impl Implementer {
    pub(super) fn with_fleet<T>(
        &mut self,
        access: Access,
        apply: impl FnOnce(&mut FleetState) -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_fleet_tx(access, |_, state| apply(state))
    }

    pub(super) fn with_fleet_tx<T>(
        &mut self,
        access: Access,
        apply: impl FnOnce(&Transaction<'_>, &mut FleetState) -> Result<T, String>,
    ) -> Result<T, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, access)?;
        let (mut state, version) = load_fleet_with_mode(&transaction, mode)?;
        let before = (access == Access::Write).then(|| state.clone());
        let result = apply(&transaction, &mut state)?;
        finish(transaction, access, version, before.as_ref(), &state, mode)?;
        Ok(result)
    }

    pub(super) fn with_fleet_ledgers<T>(
        &mut self,
        access: Access,
        apply: impl FnOnce(&Ledgers, &mut FleetState) -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_fleet_ledgers_tx(access, |_, ledgers, state| apply(ledgers, state))
    }

    pub(super) fn with_fleet_ledgers_tx<T>(
        &mut self,
        access: Access,
        apply: impl FnOnce(&Transaction<'_>, &Ledgers, &mut FleetState) -> Result<T, String>,
    ) -> Result<T, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, access)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (mut state, version) = load_fleet_with_mode(&transaction, mode)?;
        let before = (access == Access::Write).then(|| state.clone());
        let result = apply(&transaction, &Ledgers { work, attempts }, &mut state)?;
        finish(transaction, access, version, before.as_ref(), &state, mode)?;
        Ok(result)
    }

    /// `with_fleet_ledgers` plus a [`DispatchGate`] over the selected
    /// authority and the attempts' recorded launches, read in the same
    /// transaction. An error from `apply`, including an authority denial,
    /// saves nothing.
    pub(super) fn with_fleet_dispatch<T>(
        &mut self,
        access: Access,
        now_ms: u64,
        apply: impl FnOnce(
            &Transaction<'_>,
            &Ledgers,
            &mut FleetState,
            &mut DispatchGate<'_>,
        ) -> Result<T, String>,
    ) -> Result<T, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, access)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (launches, _) = load::<TransportLaunches>(&transaction, TRANSPORT_LAUNCH_KIND)?;
        let (mut state, version) = load_fleet_with_mode(&transaction, mode)?;
        let before = (access == Access::Write).then(|| state.clone());
        let mut gate = DispatchGate {
            authority: &mut self.authority,
            profile: &self.authority_profile,
            last: &mut self.authority_last,
            launches: &launches,
            now_ms,
        };
        let result = apply(
            &transaction,
            &Ledgers { work, attempts },
            &mut state,
            &mut gate,
        )?;
        finish(transaction, access, version, before.as_ref(), &state, mode)?;
        Ok(result)
    }
}

pub(super) fn begin(
    connection: &mut rusqlite::Connection,
    access: Access,
) -> Result<Transaction<'_>, String> {
    let behavior = match access {
        Access::Read => TransactionBehavior::Deferred,
        Access::Write => TransactionBehavior::Immediate,
    };
    connection.transaction_with_behavior(behavior).map_err(text)
}

pub(super) fn finish(
    transaction: Transaction<'_>,
    access: Access,
    version: u64,
    before: Option<&FleetState>,
    state: &FleetState,
    mode: DualWriteMode,
) -> Result<(), String> {
    if access == Access::Write
        && let Some(before) = before
    {
        save_fleet_with_mode(&transaction, version, before, state, mode)?;
    }
    transaction.commit().map_err(text)
}

pub(crate) fn save_fleet_with_mode(
    transaction: &Transaction<'_>,
    version: u64,
    before: &FleetState,
    state: &FleetState,
    mode: DualWriteMode,
) -> Result<(), String> {
    if all_normalized_tables_exist(transaction)? {
        let _ = sync_normalized_fleet_tables_delta(transaction, before, state)?;
    }
    if mode == DualWriteMode::Enabled {
        save(transaction, FLEET_STATE_KIND, version, state)?;
    }
    Ok(())
}

pub(crate) fn load_fleet_with_mode(
    transaction: &Transaction<'_>,
    mode: DualWriteMode,
) -> Result<(FleetState, u64), String> {
    if mode == DualWriteMode::NormalizedOnly
        && all_normalized_tables_exist(transaction)?
        && read_fleet_meta(transaction, META_KEY_NORMALIZATION_VERSION)?.as_deref()
            == Some(NORMALIZATION_VERSION_V2)
    {
        let normalized = load_normalized_domain_rows(transaction)?;
        let version = load_fleet_version(transaction, mode)?;
        let mut state = FleetState::default();
        if let Some(schema) = read_fleet_meta(transaction, META_KEY_SCHEMA)? {
            if schema != FLEET_STATE_SCHEMA {
                return Err(diagnostic(Diagnostic::new(
                    "fleet_state_schema",
                    "fleet.schema",
                    "fleet state schema is unsupported",
                )));
            }
            state.schema = schema;
        }
        apply_normalized_domain_rows(&mut state, normalized);
        return Ok((state, version));
    }

    let (mut state, legacy_version) = load_fleet(transaction)?;
    if mode == DualWriteMode::NormalizedOnly && all_normalized_tables_exist(transaction)? {
        overlay_normalized_fleet_tables(transaction, &mut state)?;
    }
    let version = if mode == DualWriteMode::NormalizedOnly {
        read_meta_u64(transaction, META_KEY_STATE_VERSION)?.unwrap_or(legacy_version)
    } else {
        legacy_version
    };
    Ok((state, version))
}

pub(super) fn load_fleet_version(
    transaction: &Transaction<'_>,
    mode: DualWriteMode,
) -> Result<u64, String> {
    if mode == DualWriteMode::NormalizedOnly
        && let Some(version) = read_meta_u64(transaction, META_KEY_STATE_VERSION)?
    {
        return Ok(version);
    }
    let legacy_version = load_version(transaction, FLEET_STATE_KIND)?;
    if legacy_version > 0 {
        return Ok(legacy_version);
    }
    Ok(read_meta_u64(transaction, META_KEY_STATE_VERSION)?.unwrap_or(0))
}

pub(crate) fn auto_migrate_legacy_fleet_if_needed(
    connection: &mut rusqlite::Connection,
) -> Result<(), String> {
    {
        let transaction = begin(connection, Access::Read)?;
        if !all_normalized_tables_exist(&transaction)? {
            transaction.commit().map_err(text)?;
            return Ok(());
        }
        if read_fleet_meta(&transaction, META_KEY_NORMALIZATION_VERSION)?.as_deref()
            == Some(NORMALIZATION_VERSION_V2)
        {
            transaction.commit().map_err(text)?;
            return Ok(());
        }
        let legacy_version = load_version(&transaction, FLEET_STATE_KIND)?;
        transaction.commit().map_err(text)?;
        if legacy_version == 0 {
            return Ok(());
        }
    }

    let transaction = begin(connection, Access::Write)?;
    if !all_normalized_tables_exist(&transaction)?
        || read_fleet_meta(&transaction, META_KEY_NORMALIZATION_VERSION)?.as_deref()
            == Some(NORMALIZATION_VERSION_V2)
    {
        transaction.commit().map_err(text)?;
        return Ok(());
    }
    let (mut target, legacy_version) = load_fleet(&transaction)?;
    if legacy_version == 0 {
        transaction.commit().map_err(text)?;
        return Ok(());
    }

    if read_fleet_meta(&transaction, META_KEY_SCHEMA)?.is_some() {
        overlay_normalized_fleet_tables(&transaction, &mut target)?;
    }

    let _ = reconcile_normalized_fleet_tables(&transaction, &target)?;
    for event in &target.watch.events {
        let _ = insert_watch_log_row_if_missing(&transaction, event)?;
    }
    if read_meta_u64(&transaction, META_KEY_STATE_VERSION)?.is_none() {
        upsert_fleet_meta(
            &transaction,
            META_KEY_STATE_VERSION,
            &legacy_version.max(1).to_string(),
        )?;
    }
    upsert_fleet_meta(&transaction, META_KEY_MIGRATED_FROM_BLOB, "1")?;
    upsert_fleet_meta(
        &transaction,
        META_KEY_NORMALIZATION_VERSION,
        NORMALIZATION_VERSION_V2,
    )?;
    transaction.commit().map_err(text)?;
    Ok(())
}

pub(super) fn load_fleet(transaction: &Transaction<'_>) -> Result<(FleetState, u64), String> {
    let (state, version) = load::<FleetState>(transaction, FLEET_STATE_KIND)?;
    if state.schema != FLEET_STATE_SCHEMA {
        return Err(diagnostic(Diagnostic::new(
            "fleet_state_schema",
            "fleet.schema",
            "fleet state schema is unsupported",
        )));
    }
    Ok((state, version))
}
