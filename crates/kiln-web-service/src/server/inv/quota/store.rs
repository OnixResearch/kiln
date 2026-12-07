//! Read-only fair-admission SQLite reader and account/policy views.

pub(super) const MAX_ADMISSION_ACCOUNTS: usize = 512;
pub(super) const MAX_ADMISSION_METRICS: usize = 200;

fn empty_admission_ledger() -> kiln_ci_core::fair_admission::AdmissionLedger {
    kiln_ci_core::fair_admission::AdmissionLedger {
        policy: None,
        items: std::collections::BTreeMap::new(),
        accounts: std::collections::BTreeMap::new(),
        quotas: std::collections::BTreeMap::new(),
        reservations: std::collections::BTreeMap::new(),
        eligibility: std::collections::BTreeMap::new(),
        observations: std::collections::BTreeMap::new(),
        next_order: 0,
        serving: std::collections::BTreeMap::new(),
        revoked: std::collections::BTreeSet::new(),
        settlement_provenance: std::collections::BTreeMap::new(),
    }
}

pub(super) fn read_admission_ledger(
    database: &std::path::Path,
) -> Result<kiln_ci_core::fair_admission::AdmissionLedger, &'static str> {
    let connection = rusqlite::Connection::open_with_flags(
        database,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| "implementation_work_unavailable")?;
    connection
        .pragma_update(None, "query_only", true)
        .map_err(|_| "implementation_work_unavailable")?;
    connection
        .busy_timeout(std::time::Duration::from_millis(
            super::super::CAMPAIGN_BUSY_TIMEOUT_MS,
        ))
        .map_err(|_| "implementation_work_unavailable")?;
    if !super::super::table_exists(&connection, "implementation_state")? {
        return Ok(empty_admission_ledger());
    }
    let mut statement = connection
        .prepare(
            "SELECT length(bytes), CASE WHEN length(bytes) <= ?2 THEN bytes ELSE NULL END \
             FROM implementation_state WHERE kind = ?1",
        )
        .map_err(|_| "implementation_work_unavailable")?;
    let mut rows = statement
        .query(rusqlite::params![
            "fair-admission-v1",
            super::super::MAX_CAMPAIGN_ROW_BYTES
        ])
        .map_err(|_| "implementation_work_unavailable")?;
    let Some(row) = rows.next().map_err(|_| "implementation_work_unavailable")? else {
        return Ok(empty_admission_ledger());
    };
    let size: i64 = row.get(0).map_err(|_| "implementation_work_unavailable")?;
    let bytes: Option<Vec<u8>> = row.get(1).map_err(|_| "implementation_work_unavailable")?;
    if !(0..=super::super::MAX_CAMPAIGN_ROW_BYTES).contains(&size) {
        return Err("admission_ledger_malformed");
    }
    let bytes = bytes.ok_or("admission_ledger_malformed")?;
    serde_json::from_slice(&bytes).map_err(|_| "admission_ledger_malformed")
}

pub(super) fn add_amounts(
    target: &mut kiln_ci_core::fair_admission::Amounts,
    delta: &kiln_ci_core::fair_admission::Amounts,
) {
    for (dim, amount) in delta {
        if !target.contains_key(dim) && target.len() >= kiln_ci_core::fair_admission::MAX_RECORDS {
            break;
        }
        let entry = target.entry(dim.clone()).or_insert(0);
        *entry = entry.saturating_add(*amount);
    }
}

pub(super) fn account_depth_and_root(
    ledger: &kiln_ci_core::fair_admission::AdmissionLedger,
    account_id: &kiln_types::ContentId,
) -> (u32, kiln_types::ContentId) {
    let mut depth = 0_u32;
    let mut cursor = account_id.clone();
    for _ in 0..=ledger.accounts.len() {
        let Some(acc) = ledger.accounts.get(&cursor) else {
            break;
        };
        let Some(parent) = &acc.parent else {
            return (depth, cursor);
        };
        depth = depth.saturating_add(1);
        cursor = parent.clone();
    }
    (depth, cursor)
}

#[derive(serde::Serialize)]
pub(super) struct AdmissionPolicyView {
    pub(super) identity: String,
    pub(super) version: u16,
    pub(super) accounting_basis: String,
    pub(super) strategy: &'static str,
    pub(super) strategy_weights: Option<std::collections::BTreeMap<String, u64>>,
    pub(super) bounds: serde_json::Value,
    pub(super) shares: std::collections::BTreeMap<String, u64>,
    pub(super) group_limits: Vec<kiln_ci_core::fair_admission::QueueGroupLimit>,
    pub(super) serving: Option<kiln_ci_core::fair_admission::ServingAdmissionPolicy>,
}

#[derive(serde::Serialize)]
pub(super) struct AdmissionAccountView {
    pub(super) identity: kiln_types::ContentId,
    pub(super) parent: Option<kiln_types::ContentId>,
    pub(super) parent_attempt: Option<kiln_ci_core::fair_admission::ClaimRef>,
    pub(super) root: kiln_types::ContentId,
    pub(super) depth: u32,
    pub(super) tenant: String,
    pub(super) campaign: String,
    pub(super) deadline_ms: u64,
    #[serde(rename = "revoked")]
    pub(super) is_revoked: bool,
    pub(super) allocated: kiln_ci_core::fair_admission::Amounts,
    /// Quota transferred out to child accounts; strictly separate from `consumed`.
    pub(super) transferred_out: kiln_ci_core::fair_admission::Amounts,
    pub(super) available: kiln_ci_core::fair_admission::Amounts,
    pub(super) held: kiln_ci_core::fair_admission::Amounts,
    pub(super) tentative: kiln_ci_core::fair_admission::Amounts,
    pub(super) unknown: kiln_ci_core::fair_admission::Amounts,
    pub(super) consumed: kiln_ci_core::fair_admission::Amounts,
    pub(super) settled_measured: kiln_ci_core::fair_admission::Amounts,
    pub(super) settled_unknown: kiln_ci_core::fair_admission::Amounts,
    pub(super) children: u32,
}

#[derive(serde::Serialize)]
pub(super) struct AdmissionServingView {
    pub(super) provider: String,
    pub(super) scope: kiln_types::ContentId,
    pub(super) bounds: kiln_ci_core::fair_admission::ServingBounds,
    pub(super) readiness: kiln_ci_core::fair_admission::ServingReadiness,
    pub(super) origin: kiln_ci_core::fair_admission::ServingOrigin,
    pub(super) remaining_slots: Option<u32>,
    pub(super) queued: Option<u32>,
    pub(super) observed_at_ms: u64,
    pub(super) valid_until_ms: u64,
    pub(super) source_generation: u64,
    pub(super) sequence: u64,
    pub(super) deployment_generation: u64,
}
