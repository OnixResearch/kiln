//! Pending mutation lock and pinned batch receipt ledger.

/// In-flight single mutation lock (no optimistic auto-advance; single `request_id`).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PendingMutation {
    pub request_id: alloc::string::String,
    pub verb: super::Verb,
    pub target_id: alloc::string::String,
    pub expected_fence: Option<u64>,
}

/// Per-item execution status inside a whitelisted batch receipt ledger.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReceiptStatus {
    Succeeded,
    RejectedStaleFence { detail: alloc::string::String },
    UnknownTimeout { detail: alloc::string::String },
}

/// One exact item's recorded outcome from a sequential fenced batch operation.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BatchReceipt {
    pub target_id: alloc::string::String,
    pub fence: Option<u64>,
    pub status: ReceiptStatus,
}

/// Pinned receipt ledger retaining non-2xx outcomes so nothing is silently retried or swallowed.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BatchReceiptLedger {
    pub verb: Option<super::Verb>,
    pub entries: alloc::vec::Vec<BatchReceipt>,
}

impl BatchReceiptLedger {
    /// Start a fresh receipt ledger for a batch verb.
    pub fn reset(&mut self, verb: super::Verb) {
        self.verb = Some(verb);
        self.entries.clear();
    }

    /// Record one item's settled receipt within the `MAX_BATCH_RECEIPTS` bound.
    pub fn record(&mut self, receipt: BatchReceipt) {
        if self.entries.len() < super::MAX_BATCH_RECEIPTS {
            self.entries.push(receipt);
        }
    }

    /// Count of confirmed HTTP 2xx items.
    #[must_use]
    pub fn succeeded_count(&self) -> u32 {
        let mut count = 0u32;
        for entry in &self.entries {
            if matches!(entry.status, ReceiptStatus::Succeeded) {
                count = count.saturating_add(1);
            }
        }
        count
    }

    /// Count of items that failed (`409` stale fence or timeout `Unknown`) and stay selected.
    #[must_use]
    pub fn failed_or_unknown_count(&self) -> u32 {
        let mut count = 0u32;
        for entry in &self.entries {
            if !matches!(entry.status, ReceiptStatus::Succeeded) {
                count = count.saturating_add(1);
            }
        }
        count
    }
}
