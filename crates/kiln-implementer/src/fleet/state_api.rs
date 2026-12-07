//! Fleet state, version, snapshot and watch read APIs.

use kiln_fleet_core::watch::{WatchError, WatchEvent};
use kiln_impl_core::{AttemptLedger, WorkLedger};

use super::helpers::{attempt_views, ready_work};
use super::normalized_meta::{read_fleet_meta, read_meta_u64};
use super::txn::{begin, load_fleet, load_fleet_version, load_fleet_with_mode};
use super::watch_log::{query_watch_log_since, watch_log_bounds};
use super::{
    Access, DualWriteMode, FleetSnapshot, FleetState, META_KEY_HEAD_RV,
    META_KEY_NORMALIZATION_VERSION, META_KEY_OLDEST_RETAINED_RV, NORMALIZATION_VERSION_V2,
    WATCH_LOG_QUERY_LIMIT,
};
use crate::{ATTEMPT_KIND, Implementer, WORK_KIND, load, load_version, text};

impl Implementer {
    /// The persisted fleet state; empty before the first fleet write.
    ///
    /// # Errors
    /// Returns the store diagnostic, or `fleet_state_schema` for a row written
    /// under another schema.
    pub fn fleet_state(&mut self) -> Result<FleetState, String> {
        self.with_fleet(Access::Read, |fleet| Ok(fleet.clone()))
    }

    /// Monotonic version of the persisted fleet state row. Readers use it to
    /// observe changes without copying or deserializing the registry blob.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_version(&mut self) -> Result<u64, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, Access::Read)?;
        let version = load_fleet_version(&transaction, mode)?;
        transaction.commit().map_err(text)?;
        Ok(version)
    }

    /// BLAKE3 identity of the fleet, work and attempt row versions. A change in
    /// any projection the console reads changes this value, even when the
    /// fleet claim registry itself is untouched. Reads only the integer version
    /// columns without deserializing any ledger blobs.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_observation_version(&mut self) -> Result<String, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, Access::Read)?;
        let fleet = load_fleet_version(&transaction, mode)?;
        let work = load_version(&transaction, WORK_KIND)?;
        let attempts = load_version(&transaction, ATTEMPT_KIND)?;
        transaction.commit().map_err(text)?;
        Ok(
            blake3::hash(format!("{fleet}:{work}:{attempts}").as_bytes())
                .to_hex()
                .to_string(),
        )
    }

    /// Single-transaction consistent snapshot of fleet, work, and attempt ledgers
    /// plus derived observation version, ready count, and attempt views.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_snapshot(&mut self, now_ms: u64) -> Result<FleetSnapshot, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, Access::Read)?;
        let (fleet, fleet_ver) = load_fleet_with_mode(&transaction, mode)?;
        let (work, work_ver) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, attempts_ver) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        transaction.commit().map_err(text)?;
        let observation_version =
            blake3::hash(format!("{fleet_ver}:{work_ver}:{attempts_ver}").as_bytes())
                .to_hex()
                .to_string();
        let ready = ready_work(&work, &attempts, now_ms);
        let views = attempt_views(&attempts, &fleet.sessions, now_ms);
        let head_rv = fleet.watch.head_rv();
        Ok(FleetSnapshot {
            observation_version,
            head_rv,
            fleet,
            work,
            attempts,
            ready_work: ready,
            attempt_views: views,
        })
    }

    /// Current monotonic `resourceVersion` head of the fleet watch ring.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_head_rv(&mut self) -> Result<u64, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, Access::Read)?;
        if let Some((_, head_rv)) = watch_log_bounds(&transaction)? {
            transaction.commit().map_err(text)?;
            return Ok(head_rv);
        }
        if let Some(meta_oldest) = read_meta_u64(&transaction, META_KEY_OLDEST_RETAINED_RV)?
            && meta_oldest > 1
            && let Some(meta_head) = read_meta_u64(&transaction, META_KEY_HEAD_RV)?
        {
            transaction.commit().map_err(text)?;
            return Ok(meta_head);
        }
        if mode == DualWriteMode::NormalizedOnly
            && read_fleet_meta(&transaction, META_KEY_NORMALIZATION_VERSION)?.as_deref()
                == Some(NORMALIZATION_VERSION_V2)
        {
            let head_rv = read_meta_u64(&transaction, META_KEY_HEAD_RV)?.unwrap_or(0);
            transaction.commit().map_err(text)?;
            return Ok(head_rv);
        }
        let (fleet, _) = load_fleet(&transaction)?;
        transaction.commit().map_err(text)?;
        Ok(fleet.watch.head_rv())
    }

    /// Return all watch events strictly after `cursor_rv`, or a [`WatchError`]
    /// if the cursor has been evicted (`TooOld`) or is ahead of `head_rv`.
    ///
    /// # Errors
    /// Returns the store diagnostic on SQLite/decoding failure.
    // r[impl kiln.storage.watch_log] r[impl kiln.storage.watch_log.too_old]
    pub fn fleet_watch_since(
        &mut self,
        cursor_rv: u64,
    ) -> Result<Result<(u64, Vec<WatchEvent>), WatchError>, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, Access::Read)?;
        let Some((log_oldest_rv, log_head_rv)) = watch_log_bounds(&transaction)? else {
            if let Some(meta_oldest) = read_meta_u64(&transaction, META_KEY_OLDEST_RETAINED_RV)?
                && meta_oldest > 1
            {
                let head_rv = match read_meta_u64(&transaction, META_KEY_HEAD_RV)? {
                    Some(head) => head,
                    None => load_fleet(&transaction)?.0.watch.head_rv(),
                };
                transaction.commit().map_err(text)?;
                if cursor_rv > head_rv {
                    return Ok(Err(WatchError::CursorAhead {
                        cursor_rv,
                        current_head_rv: head_rv,
                    }));
                }
                if cursor_rv > 0 && cursor_rv.saturating_add(1) < meta_oldest {
                    return Ok(Err(WatchError::TooOld {
                        cursor_rv,
                        oldest_rv: meta_oldest,
                        current_head_rv: head_rv,
                    }));
                }
                return Ok(Ok((head_rv, Vec::new())));
            }
            if mode == DualWriteMode::NormalizedOnly
                && read_fleet_meta(&transaction, META_KEY_NORMALIZATION_VERSION)?.as_deref()
                    == Some(NORMALIZATION_VERSION_V2)
            {
                let head_rv = read_meta_u64(&transaction, META_KEY_HEAD_RV)?.unwrap_or(0);
                transaction.commit().map_err(text)?;
                if cursor_rv > head_rv {
                    return Ok(Err(WatchError::CursorAhead {
                        cursor_rv,
                        current_head_rv: head_rv,
                    }));
                }
                return Ok(Ok((head_rv, Vec::new())));
            }
            let (fleet, _) = load_fleet(&transaction)?;
            transaction.commit().map_err(text)?;
            let head_rv = fleet.watch.head_rv();
            return Ok(fleet
                .watch
                .watch_since(cursor_rv)
                .map(|events| (head_rv, events)));
        };

        let meta_oldest = read_meta_u64(&transaction, META_KEY_OLDEST_RETAINED_RV)?;
        let oldest_rv = meta_oldest.map_or(log_oldest_rv, |meta| log_oldest_rv.max(meta));
        let head_rv = log_head_rv;

        if cursor_rv > head_rv {
            transaction.commit().map_err(text)?;
            return Ok(Err(WatchError::CursorAhead {
                cursor_rv,
                current_head_rv: head_rv,
            }));
        }
        if cursor_rv > 0 && cursor_rv.saturating_add(1) < oldest_rv {
            transaction.commit().map_err(text)?;
            return Ok(Err(WatchError::TooOld {
                cursor_rv,
                oldest_rv,
                current_head_rv: head_rv,
            }));
        }
        if cursor_rv == head_rv {
            transaction.commit().map_err(text)?;
            return Ok(Ok((head_rv, Vec::new())));
        }

        let events = query_watch_log_since(&transaction, cursor_rv, WATCH_LOG_QUERY_LIMIT)?;
        transaction.commit().map_err(text)?;
        Ok(Ok((head_rv, events)))
    }
}
