//! Reservation and transfer balance aggregation across accounts and work versions.

pub(super) struct ReservationTotals {
    pub(super) transferred_by_parent:
        std::collections::BTreeMap<kiln_types::ContentId, kiln_ci_core::fair_admission::Amounts>,
    pub(super) held_by_acc:
        std::collections::BTreeMap<kiln_types::ContentId, kiln_ci_core::fair_admission::Amounts>,
    pub(super) tentative_by_acc:
        std::collections::BTreeMap<kiln_types::ContentId, kiln_ci_core::fair_admission::Amounts>,
    pub(super) unknown_by_acc:
        std::collections::BTreeMap<kiln_types::ContentId, kiln_ci_core::fair_admission::Amounts>,
    pub(super) settled_measured_by_acc:
        std::collections::BTreeMap<kiln_types::ContentId, kiln_ci_core::fair_admission::Amounts>,
    pub(super) settled_unknown_by_acc:
        std::collections::BTreeMap<kiln_types::ContentId, kiln_ci_core::fair_admission::Amounts>,
    pub(super) held_by_work:
        std::collections::BTreeMap<kiln_types::ContentId, kiln_ci_core::fair_admission::Amounts>,
    pub(super) settled_measured_by_work:
        std::collections::BTreeMap<kiln_types::ContentId, kiln_ci_core::fair_admission::Amounts>,
    pub(super) settled_unknown_by_work:
        std::collections::BTreeMap<kiln_types::ContentId, kiln_ci_core::fair_admission::Amounts>,
}

fn add_map_amounts(
    map: &mut std::collections::BTreeMap<
        kiln_types::ContentId,
        kiln_ci_core::fair_admission::Amounts,
    >,
    key: &kiln_types::ContentId,
    delta: &kiln_ci_core::fair_admission::Amounts,
) {
    if !map.contains_key(key) && map.len() >= kiln_ci_core::fair_admission::MAX_RECORDS {
        return;
    }
    match map.entry(key.clone()) {
        std::collections::btree_map::Entry::Occupied(mut occupied) => {
            super::store::add_amounts(occupied.get_mut(), delta);
        }
        std::collections::btree_map::Entry::Vacant(vacant) => {
            let mut amounts = kiln_ci_core::fair_admission::Amounts::new();
            super::store::add_amounts(&mut amounts, delta);
            vacant.insert(amounts);
        }
    }
}

fn record_settled_reservation(
    ledger: &kiln_ci_core::fair_admission::AdmissionLedger,
    res: &kiln_ci_core::fair_admission::OwnerReservation,
    totals: &mut ReservationTotals,
) {
    let provenance = ledger
        .settlement_provenance
        .get(&res.operation)
        .copied()
        .unwrap_or(kiln_ci_core::fair_admission::SettlementProvenance::Unknown);
    match provenance {
        kiln_ci_core::fair_admission::SettlementProvenance::HostMeasured => {
            add_map_amounts(
                &mut totals.settled_measured_by_acc,
                &res.account,
                &res.amounts,
            );
            add_map_amounts(
                &mut totals.settled_measured_by_work,
                &res.work_version,
                &res.amounts,
            );
        }
        kiln_ci_core::fair_admission::SettlementProvenance::Unknown => {
            add_map_amounts(
                &mut totals.settled_unknown_by_acc,
                &res.account,
                &res.amounts,
            );
            add_map_amounts(
                &mut totals.settled_unknown_by_work,
                &res.work_version,
                &res.amounts,
            );
        }
    }
}

pub(super) fn tally_reservations(
    ledger: &kiln_ci_core::fair_admission::AdmissionLedger,
) -> ReservationTotals {
    let mut totals = ReservationTotals {
        transferred_by_parent: std::collections::BTreeMap::new(),
        held_by_acc: std::collections::BTreeMap::new(),
        tentative_by_acc: std::collections::BTreeMap::new(),
        unknown_by_acc: std::collections::BTreeMap::new(),
        settled_measured_by_acc: std::collections::BTreeMap::new(),
        settled_unknown_by_acc: std::collections::BTreeMap::new(),
        held_by_work: std::collections::BTreeMap::new(),
        settled_measured_by_work: std::collections::BTreeMap::new(),
        settled_unknown_by_work: std::collections::BTreeMap::new(),
    };
    for (id, acc) in &ledger.accounts {
        if let Some(parent) = &acc.parent
            && let Some(amount) = ledger.quotas.get(id)
        {
            add_map_amounts(&mut totals.transferred_by_parent, parent, amount);
        }
    }
    for res in ledger.reservations.values() {
        match res.state {
            kiln_ci_core::fair_admission::ReservationState::Committed => {
                add_map_amounts(&mut totals.held_by_acc, &res.account, &res.amounts);
                add_map_amounts(&mut totals.held_by_work, &res.work_version, &res.amounts);
            }
            kiln_ci_core::fair_admission::ReservationState::Tentative => {
                add_map_amounts(&mut totals.tentative_by_acc, &res.account, &res.amounts);
            }
            kiln_ci_core::fair_admission::ReservationState::Unknown => {
                add_map_amounts(&mut totals.unknown_by_acc, &res.account, &res.amounts);
                add_map_amounts(&mut totals.held_by_work, &res.work_version, &res.amounts);
            }
            kiln_ci_core::fair_admission::ReservationState::Settled => {
                record_settled_reservation(ledger, res, &mut totals);
            }
            kiln_ci_core::fair_admission::ReservationState::Rejected
            | kiln_ci_core::fair_admission::ReservationState::Expired
            | kiln_ci_core::fair_admission::ReservationState::Released => {}
        }
    }
    totals
}

pub(super) fn clone_amounts_or_empty(
    map: &std::collections::BTreeMap<
        kiln_types::ContentId,
        kiln_ci_core::fair_admission::Amounts,
    >,
    key: &kiln_types::ContentId,
) -> kiln_ci_core::fair_admission::Amounts {
    map.get(key)
        .cloned()
        .unwrap_or_else(kiln_ci_core::fair_admission::Amounts::new)
}
