//! Transactional ledger access helpers and low-level row (de)serialization.

use rusqlite::OptionalExtension as _;

use super::*;

impl Implementer {
    pub(crate) fn with_attempt_ledger<T>(
        &mut self,
        apply: impl FnOnce(&mut AttemptLedger) -> Result<T, kiln_types::Diagnostic>,
    ) -> Result<T, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut attempts, attempt_version) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let result =
            apply(&mut attempts).map_err(|error| format!("{}: {}", error.code, error.message))?;
        save(&transaction, ATTEMPT_KIND, attempt_version, &attempts)?;
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    pub(crate) fn with_attempt_ledger_read<T>(
        &mut self,
        apply: impl FnOnce(&AttemptLedger) -> Result<T, kiln_types::Diagnostic>,
    ) -> Result<T, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(text)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let result =
            apply(&attempts).map_err(|error| format!("{}: {}", error.code, error.message))?;
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    pub(crate) fn with_work_ledger<T>(
        &mut self,
        apply: impl FnOnce(&mut WorkLedger) -> Result<T, kiln_types::Diagnostic>,
    ) -> Result<T, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut work, work_version) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let result =
            apply(&mut work).map_err(|error| format!("{}: {}", error.code, error.message))?;
        save(&transaction, WORK_KIND, work_version, &work)?;
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    pub(crate) fn with_work_ledger_read<T>(
        &mut self,
        apply: impl FnOnce(&WorkLedger) -> Result<T, kiln_types::Diagnostic>,
    ) -> Result<T, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(text)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let result = apply(&work).map_err(|error| format!("{}: {}", error.code, error.message))?;
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    pub(crate) fn with_ledgers_read<T>(
        &mut self,
        apply: impl FnOnce(&WorkLedger, &AttemptLedger) -> Result<T, kiln_types::Diagnostic>,
    ) -> Result<T, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(text)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let result = apply(&work, &attempts)
            .map_err(|error| format!("{}: {}", error.code, error.message))?;
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    /// Read-only work ledger plus mutable attempt ledger, whether a host-owner
    /// admission policy governs every claim, and the selected authority that
    /// admits the claim before it commits. Never serializes or saves `work`,
    /// and saves `attempts` only when the closure reports a mutation.
    pub(crate) fn with_claim_ledgers<T>(
        &mut self,
        apply: impl FnOnce(
            &WorkLedger,
            &mut AttemptLedger,
            bool,
            &mut Option<Box<dyn ProtectedAuthority>>,
            &AuthoritySelection,
        ) -> Result<(T, bool), kiln_types::Diagnostic>,
    ) -> Result<T, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (mut attempts, attempt_version) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (admission, _) = load::<kiln_ci_core::fair_admission::AdmissionLedger>(
            &transaction,
            admission::ADMISSION_KIND,
        )?;
        let governed = kiln_impl_core::host_owner::host_owner_governed(&admission)
            .map_err(|error| format!("{}: {}", error.code, error.message))?;
        let (result, attempts_mutated) = apply(
            &work,
            &mut attempts,
            governed,
            &mut self.authority,
            &self.authority_profile,
        )
        .map_err(|error| format!("{}: {}", error.code, error.message))?;
        if attempts_mutated {
            save(&transaction, ATTEMPT_KIND, attempt_version, &attempts)?;
        }
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    /// Read-only work ledger plus mutable attempt ledger and a
    /// [`authority_bridge::DispatchGate`] over the selected authority and the
    /// recorded launches, read in the same transaction. `persist` saves
    /// `attempts` after `apply` succeeds (never `work`, which is read-only);
    /// an error from `apply`, including an authority denial, saves nothing.
    /// Without `persist` the transaction is read-only and its ledger copies
    /// are discarded.
    pub(crate) fn with_dispatch_ledgers<T>(
        &mut self,
        now_ms: u64,
        persist: bool,
        apply: impl FnOnce(
            &WorkLedger,
            &mut AttemptLedger,
            &mut authority_bridge::DispatchGate<'_>,
        ) -> Result<T, String>,
    ) -> Result<T, String> {
        let behavior = if persist {
            TransactionBehavior::Immediate
        } else {
            TransactionBehavior::Deferred
        };
        let transaction = self
            .connection
            .transaction_with_behavior(behavior)
            .map_err(text)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (mut attempts, attempt_version) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (launches, _) =
            load::<kiln_impl_core::TransportLaunches>(&transaction, TRANSPORT_LAUNCH_KIND)?;
        let mut gate = authority_bridge::DispatchGate {
            authority: &mut self.authority,
            profile: &self.authority_profile,
            last: &mut self.authority_last,
            launches: &launches,
            now_ms,
        };
        let result = apply(&work, &mut attempts, &mut gate)?;
        if persist {
            save(&transaction, ATTEMPT_KIND, attempt_version, &attempts)?;
        }
        transaction.commit().map_err(text)?;
        Ok(result)
    }

    /// Apply one transition to the attempt ledger, the launch records and the
    /// records of the requests those launches sent, in a single transaction.
    /// Only these transitions touch launch and request records; every other
    /// save of `attempts` leaves them as they are.
    pub(crate) fn with_launches<T>(
        &mut self,
        apply: impl FnOnce(
            &mut AttemptLedger,
            &mut kiln_impl_core::TransportLaunches,
            &mut kiln_impl_core::TransportRequests,
        ) -> Result<T, kiln_types::Diagnostic>,
    ) -> Result<T, String> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let (mut attempts, attempt_version) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (mut launches, launch_version) =
            load::<kiln_impl_core::TransportLaunches>(&transaction, TRANSPORT_LAUNCH_KIND)?;
        let (mut requests, request_version) =
            load::<kiln_impl_core::TransportRequests>(&transaction, TRANSPORT_REQUEST_KIND)?;
        let result = apply(&mut attempts, &mut launches, &mut requests)
            .map_err(|error| format!("{}: {}", error.code, error.message))?;
        save(&transaction, ATTEMPT_KIND, attempt_version, &attempts)?;
        save(
            &transaction,
            TRANSPORT_LAUNCH_KIND,
            launch_version,
            &launches,
        )?;
        save(
            &transaction,
            TRANSPORT_REQUEST_KIND,
            request_version,
            &requests,
        )?;
        transaction.commit().map_err(text)?;
        Ok(result)
    }
}

pub(crate) fn load_version(transaction: &Transaction<'_>, kind: &str) -> Result<u64, String> {
    let row = transaction.query_row(
        "SELECT version FROM implementation_state WHERE kind = ?1",
        params![kind],
        |row| row.get::<_, i64>(0),
    );
    match row {
        Ok(version) => u64::try_from(version).map_err(text),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(0),
        Err(error) => Err(text(error)),
    }
}

pub(crate) fn load<T: serde::de::DeserializeOwned + Default>(
    transaction: &Transaction<'_>,
    kind: &str,
) -> Result<(T, u64), String> {
    let row = transaction.query_row(
        "SELECT version, bytes FROM implementation_state WHERE kind = ?1",
        params![kind],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)),
    );
    match row {
        Ok((version, bytes)) => Ok((
            serde_json::from_slice(&bytes).map_err(text)?,
            u64::try_from(version).map_err(text)?,
        )),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok((T::default(), 0)),
        Err(error) => Err(text(error)),
    }
}

pub(crate) fn save<T: serde::Serialize>(
    transaction: &Transaction<'_>,
    kind: &str,
    version: u64,
    value: &T,
) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(text)?;
    if version > 0 {
        let existing: Option<Vec<u8>> = transaction
            .query_row(
                "SELECT bytes FROM implementation_state WHERE kind = ?1",
                params![kind],
                |row| row.get(0),
            )
            .ok();
        if existing.as_deref() == Some(bytes.as_slice()) {
            return Ok(());
        }
    }
    let version = version
        .checked_add(1)
        .ok_or("implementation state version exhausted")?;
    let version = i64::try_from(version).map_err(text)?;
    transaction
        .execute(
            "INSERT INTO implementation_state (kind, version, bytes) VALUES (?1, ?2, ?3)
             ON CONFLICT(kind) DO UPDATE SET version = excluded.version, bytes = excluded.bytes",
            params![kind, version, bytes],
        )
        .map_err(text)?;
    Ok(())
}

pub(crate) fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

pub(crate) fn diagnostic(error: kiln_types::Diagnostic) -> String {
    format!("{}: {}", error.code, error.message)
}

pub(crate) fn u64_to_i64(value: u64) -> Result<i64, String> {
    i64::try_from(value).map_err(text)
}

pub(crate) fn i64_to_u64(value: i64) -> Result<u64, String> {
    u64::try_from(value).map_err(text)
}

pub(crate) fn encode_enum_tag<T: serde::Serialize>(
    value: T,
    label: &str,
) -> Result<String, String> {
    match serde_json::to_value(value).map_err(text)? {
        serde_json::Value::String(tag) => Ok(tag),
        other => Err(format!("unexpected serialized {label}: {other}")),
    }
}

pub(crate) fn decode_enum_tag<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, String> {
    serde_json::from_value(serde_json::Value::String(raw.to_owned())).map_err(text)
}

pub(crate) fn open_sqlite_with_schema(
    path: &std::path::Path,
    busy_timeout_ms: u64,
    schema: &str,
) -> Result<rusqlite::Connection, String> {
    let connection = rusqlite::Connection::open(path).map_err(text)?;
    connection
        .busy_timeout(std::time::Duration::from_millis(busy_timeout_ms))
        .map_err(text)?;
    connection.execute_batch(schema).map_err(text)?;
    Ok(connection)
}

pub(crate) fn open_bounded_sqlite(
    path: &std::path::Path,
    bound: usize,
    max_bound: usize,
    bound_error: &str,
    busy_timeout_ms: u64,
    schema: &str,
) -> Result<rusqlite::Connection, String> {
    if bound == 0 || bound > max_bound {
        return Err(bound_error.to_owned());
    }
    open_sqlite_with_schema(path, busy_timeout_ms, schema)
}

pub(crate) fn query_versioned_blob(
    tx: &rusqlite::Transaction<'_>,
    sql: &str,
    key: &str,
    negative_version_error: Option<&str>,
) -> Result<Option<(u64, Vec<u8>)>, String> {
    let row: Option<(i64, Vec<u8>)> = tx
        .query_row(sql, rusqlite::params![key], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(text)?;
    row.map(|(version, bytes)| {
        let version = match negative_version_error {
            Some(msg) => u64::try_from(version).map_err(|_| msg.to_owned())?,
            None => u64::try_from(version).map_err(text)?,
        };
        Ok((version, bytes))
    })
    .transpose()
}

#[cfg(test)]
pub(crate) fn open_test_implementer(
    path: &std::path::Path,
    enrollment: kiln_impl_core::Enrollment,
    clock_ms: u64,
) -> Implementer {
    let mut implementer = Implementer::open_with_local_operator(path, enrollment, "test-operator")
        .unwrap_or_else(|error| unreachable!("{error}"));
    implementer.set_clock_ms(clock_ms);
    implementer
}

#[cfg(test)]
pub(crate) fn repeat_content_id(byte: char) -> Result<kiln_types::ContentId, String> {
    kiln_types::ContentId::from_blake3_hex(byte.to_string().repeat(64))
        .map_err(|error| format!("{error:?}"))
}
