//! Implementation work, attempt, and campaign attention item collectors.

mod boards;
mod drafts;
mod retries;

pub(super) fn append_impl_items(
    snapshot: &kiln_implementer::observation::CanonicalSnapshot,
    now_ms: u64,
    known_repositories: &mut std::collections::BTreeSet<String>,
    sink: &mut super::data::AttentionSink,
) {
    let mut work_by_id = std::collections::BTreeMap::new();
    if let Some(ledger) = &snapshot.work {
        for work in ledger.current().chain(ledger.superseded().iter()) {
            if known_repositories.len() < super::data::MAX_KNOWN_REPOSITORIES {
                known_repositories.insert(work.repository.clone());
            }
            if work_by_id.len() < super::data::MAX_ATTENTION_SCAN
                && let Ok(id) = work.identity()
            {
                work_by_id.insert(id.as_str().to_owned(), work);
            }
        }
        self::drafts::append_plan_gate_items(ledger, snapshot, sink);
    }
    if let Some(ledger) = &snapshot.attempts {
        self::retries::append_attempt_items(ledger, &work_by_id, &snapshot.campaigns, now_ms, sink);
    }
    self::boards::append_campaign_items(&snapshot.campaigns, now_ms, known_repositories, sink);
}
