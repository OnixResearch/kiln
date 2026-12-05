use alloc::string::ToString;

impl super::PaneLeaseRegistry {
    /// Record or refresh an observer heartbeat on `(machine, pane_id)` for
    /// [`super::OBSERVER_TTL_MS`].
    pub fn record_observer(
        &mut self,
        machine: &str,
        pane_id: &str,
        principal: &str,
        now_ms: u64,
    ) -> crate::wire_types::PaneControlStateDto {
        let key = (machine.to_string(), pane_id.to_string());
        let high_water_fence = self.pane_fence(&key);
        if !self.panes.contains_key(&key) && self.panes.len() >= super::MAX_TRACKED_PANES {
            self.sweep_expired(now_ms);
            if self.panes.len() >= super::MAX_TRACKED_PANES {
                return super::ledger::empty_pane_state_with_fence(
                    machine,
                    pane_id,
                    high_water_fence,
                );
            }
        }
        let slot = self.panes.entry(key).or_insert_with(|| {
            let mut empty = super::ledger::PaneSlot::empty();
            empty.last_fence = high_water_fence;
            empty
        });
        slot.prune_expired(now_ms);
        let expires_ms = now_ms.saturating_add(super::OBSERVER_TTL_MS);
        if slot.observers.contains_key(principal)
            || slot.observers.len() < super::MAX_OBSERVERS_PER_PANE
        {
            slot.observers.insert(principal.to_string(), expires_ms);
        } else if let Some((oldest_key, oldest_exp)) = slot
            .observers
            .iter()
            .min_by_key(|(_, exp)| **exp)
            .map(|(k, exp)| (k.clone(), *exp))
            && oldest_exp < expires_ms
        {
            slot.observers.remove(&oldest_key);
            slot.observers.insert(principal.to_string(), expires_ms);
        }
        slot.to_dto(machine, pane_id, now_ms)
    }

    /// Record or refresh an explicit multi-user presence heartbeat (`POST /v1/presence`)
    /// with TTL [`super::OBSERVER_TTL_MS`]. When both `machine` and `pane_id` are
    /// provided, also registers the caller as an observer of that pane.
    pub fn record_presence(
        &mut self,
        principal: &str,
        machine_of_caller: &str,
        request: &crate::wire_types::PresenceHeartbeatRequest,
        now_ms: u64,
    ) -> crate::wire_types::PresenceEntryDto {
        if let (Some(target_machine), Some(pane_id)) =
            (request.machine.as_deref(), request.pane_id.as_deref())
        {
            let _ = self.record_observer(target_machine, pane_id, principal, now_ms);
        }

        let entry = crate::wire_types::PresenceEntryDto {
            principal: principal.to_string(),
            machine_of_caller: machine_of_caller.to_string(),
            view: request.view.clone(),
            target_machine: request.machine.clone(),
            pane_id: request.pane_id.clone(),
            repository: request.repository.clone(),
            change_id: request.change_id.clone(),
            expires_ms: now_ms.saturating_add(super::OBSERVER_TTL_MS),
        };

        if !self.presence.contains_key(principal)
            && self.presence.len() >= super::MAX_PRESENCE_ENTRIES
        {
            self.sweep_expired(now_ms);
            if self.presence.len() >= super::MAX_PRESENCE_ENTRIES
                && let Some(oldest_key) = self
                    .presence
                    .iter()
                    .min_by_key(|(_, item)| item.expires_ms)
                    .map(|(k, _)| k.clone())
            {
                self.presence.remove(&oldest_key);
            }
        }
        self.presence.insert(principal.to_string(), entry.clone());
        entry
    }

    /// Read the current floor-control and observer state for `(machine, pane_id)`
    /// at `now_ms` without mutating the registry.
    #[must_use]
    pub fn state(
        &self,
        machine: &str,
        pane_id: &str,
        now_ms: u64,
    ) -> crate::wire_types::PaneControlStateDto {
        let key = (machine.to_string(), pane_id.to_string());
        match self.panes.get(&key) {
            Some(slot) => slot.to_dto(machine, pane_id, now_ms),
            None => super::ledger::empty_pane_state_with_fence(
                machine,
                pane_id,
                self.pane_fence(&key),
            ),
        }
    }

    /// Prune all expired pane leases, observers, and presence heartbeats at `now_ms`.
    pub fn sweep_expired(&mut self, now_ms: u64) {
        for slot in self.panes.values_mut() {
            slot.prune_expired(now_ms);
        }
        self.panes.retain(|_, slot| !slot.is_empty());
        self.presence.retain(|_, entry| entry.expires_ms > now_ms);
    }

    /// Return a deterministically ordered snapshot of all active multi-user
    /// presence entries at `now_ms`, combining explicit presence heartbeats with
    /// active pane controllers and observers.
    #[must_use]
    pub fn all_presence(
        &self,
        now_ms: u64,
    ) -> alloc::vec::Vec<crate::wire_types::PresenceEntryDto> {
        let max_entries = self.presence.len().saturating_add(
            self.panes
                .len()
                .saturating_mul(super::MAX_OBSERVERS_PER_PANE.saturating_add(1)),
        );
        let mut entries = alloc::vec::Vec::with_capacity(max_entries);
        let mut covered: alloc::collections::BTreeSet<(
            alloc::string::String,
            alloc::string::String,
            alloc::string::String,
        )> = alloc::collections::BTreeSet::new();

        for entry in self.presence.values() {
            if entry.expires_ms <= now_ms {
                continue;
            }
            if let (Some(target_machine), Some(pane_id)) =
                (entry.target_machine.as_ref(), entry.pane_id.as_ref())
            {
                covered.insert((
                    entry.principal.clone(),
                    target_machine.clone(),
                    pane_id.clone(),
                ));
            }
            entries.push(entry.clone());
        }

        self.append_pane_presence(now_ms, &mut covered, &mut entries);

        entries.sort_by(|a, b| {
            a.principal
                .cmp(&b.principal)
                .then_with(|| a.target_machine.cmp(&b.target_machine))
                .then_with(|| a.pane_id.cmp(&b.pane_id))
                .then_with(|| a.view.cmp(&b.view))
        });
        entries
    }

    fn append_pane_presence(
        &self,
        now_ms: u64,
        covered: &mut alloc::collections::BTreeSet<(
            alloc::string::String,
            alloc::string::String,
            alloc::string::String,
        )>,
        entries: &mut impl core::iter::Extend<crate::wire_types::PresenceEntryDto>,
    ) {
        for ((machine, pane_id), slot) in &self.panes {
            if let Some(lease) = slot.controller.as_ref().filter(|l| l.expires_ms > now_ms) {
                let key = (lease.holder.clone(), machine.clone(), pane_id.clone());
                if covered.insert(key) {
                    entries.extend(core::iter::once(crate::wire_types::PresenceEntryDto {
                        principal: lease.holder.clone(),
                        machine_of_caller: lease.machine_of_holder.clone(),
                        view: "pane_control".to_string(),
                        target_machine: Some(machine.clone()),
                        pane_id: Some(pane_id.clone()),
                        repository: None,
                        change_id: None,
                        expires_ms: lease.expires_ms,
                    }));
                }
            }
            for (observer, &exp) in &slot.observers {
                if exp <= now_ms {
                    continue;
                }
                let key = (observer.clone(), machine.clone(), pane_id.clone());
                if covered.insert(key) {
                    entries.extend(core::iter::once(crate::wire_types::PresenceEntryDto {
                        principal: observer.clone(),
                        machine_of_caller: alloc::string::String::new(),
                        view: "pane_observe".to_string(),
                        target_machine: Some(machine.clone()),
                        pane_id: Some(pane_id.clone()),
                        repository: None,
                        change_id: None,
                        expires_ms: exp,
                    }));
                }
            }
        }
    }
}
