use alloc::string::ToString;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PaneSlot {
    pub(super) controller: Option<super::PaneLease>,
    pub(super) last_fence: u64,
    pub(super) observers: alloc::collections::BTreeMap<alloc::string::String, u64>,
}

impl PaneSlot {
    pub(super) fn empty() -> Self {
        Self {
            controller: None,
            last_fence: 0,
            observers: crate::support::map(),
        }
    }

    pub(super) fn prune_expired(&mut self, now_ms: u64) {
        if self
            .controller
            .as_ref()
            .is_some_and(|lease| lease.expires_ms <= now_ms)
        {
            self.controller = None;
        }
        self.observers.retain(|_, expires_ms| *expires_ms > now_ms);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.controller.is_none() && self.observers.is_empty()
    }

    pub(super) fn to_dto(
        &self,
        machine: &str,
        pane_id: &str,
        now_ms: u64,
    ) -> crate::wire_types::PaneControlStateDto {
        let active_lease = self
            .controller
            .as_ref()
            .filter(|lease| lease.expires_ms > now_ms);
        let observers: alloc::vec::Vec<alloc::string::String> = self
            .observers
            .iter()
            .filter(|(_, exp)| **exp > now_ms)
            .map(|(principal, _)| principal.clone())
            .collect();
        let observer_count = observers.len();
        crate::wire_types::PaneControlStateDto {
            machine: machine.to_string(),
            pane_id: pane_id.to_string(),
            controller: active_lease.map(|lease| lease.holder.clone()),
            controller_machine: active_lease.map(|lease| lease.machine_of_holder.clone()),
            fence: active_lease.map_or(self.last_fence, |lease| lease.fence),
            expires_ms: active_lease.map(|lease| lease.expires_ms),
            observers,
            observer_count,
        }
    }
}

/// Bounded maximum number of per-pane monotonic fence high-water marks retained
/// after idle panes are swept from `panes`.
const MAX_RETAINED_PANE_FENCES: usize = super::MAX_TRACKED_PANES * 4;

/// Pure bounded state machine governing terminal pane floor control, observers,
/// and multi-user presence heartbeats.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PaneLeaseRegistry {
    pub(super) panes:
        alloc::collections::BTreeMap<(alloc::string::String, alloc::string::String), PaneSlot>,
    pub(super) pane_fences:
        alloc::collections::BTreeMap<(alloc::string::String, alloc::string::String), u64>,
    pub(super) presence:
        alloc::collections::BTreeMap<alloc::string::String, crate::wire_types::PresenceEntryDto>,
    next_fence: u64,
}

enum AcquireAction {
    RenewSame,
    GrantNew,
    Conflict(super::PaneControlConflict),
}

impl PaneLeaseRegistry {
    /// Create an empty [`PaneLeaseRegistry`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            panes: alloc::collections::BTreeMap::new(),
            pane_fences: alloc::collections::BTreeMap::new(),
            presence: alloc::collections::BTreeMap::new(),
            next_fence: 0,
        }
    }

    pub(super) fn pane_fence(&self, key: &(alloc::string::String, alloc::string::String)) -> u64 {
        self.pane_fences.get(key).copied().unwrap_or(0)
    }

    fn record_pane_fence(
        &mut self,
        key: &(alloc::string::String, alloc::string::String),
        fence: u64,
    ) {
        if !self.pane_fences.contains_key(key)
            && self.pane_fences.len() >= MAX_RETAINED_PANE_FENCES
            && let Some(evict_key) = self
                .pane_fences
                .iter()
                .filter(|(k, _)| !self.panes.contains_key(*k))
                .min_by_key(|(_, f)| **f)
                .map(|(k, _)| k.clone())
        {
            self.pane_fences.remove(&evict_key);
        }
        let entry = self.pane_fences.entry(key.clone()).or_insert(0);
        if fence > *entry {
            *entry = fence;
        }
    }

    /// Return the current count of tracked `(machine, pane_id)` slots.
    #[must_use]
    pub fn tracked_pane_count(&self) -> u64 {
        u64::try_from(self.panes.len()).unwrap_or(0)
    }

    fn allocate_fence(&mut self) -> u64 {
        self.next_fence = self.next_fence.saturating_add(1);
        self.next_fence
    }

    fn ensure_pane_capacity(
        &mut self,
        key: &(alloc::string::String, alloc::string::String),
        machine: &str,
        pane_id: &str,
        now_ms: u64,
    ) -> Result<(), super::PaneControlConflict> {
        if self.panes.contains_key(key) || self.panes.len() < super::MAX_TRACKED_PANES {
            return Ok(());
        }
        self.sweep_expired(now_ms);
        if self.panes.len() < super::MAX_TRACKED_PANES {
            return Ok(());
        }
        let unleased_key = self
            .panes
            .iter()
            .find(|(_, slot)| slot.controller.is_none())
            .map(|(pane_key, _)| pane_key.clone());
        if let Some(evict_key) = unleased_key {
            self.panes.remove(&evict_key);
            return Ok(());
        }
        Err(super::PaneControlConflict {
            machine: machine.to_string(),
            pane_id: pane_id.to_string(),
            holder: alloc::string::String::new(),
            holder_machine: alloc::string::String::new(),
            fence: 0,
            expires_ms: 0,
            capacity_exhausted: true,
        })
    }

    fn classify_acquire(
        &mut self,
        key: &(alloc::string::String, alloc::string::String),
        input: &super::PaneLeaseAcquireInput<'_>,
    ) -> AcquireAction {
        let Some(slot) = self.panes.get_mut(key) else {
            return AcquireAction::GrantNew;
        };
        slot.prune_expired(input.now_ms);
        match &slot.controller {
            None => AcquireAction::GrantNew,
            Some(active) if active.holder == input.principal => AcquireAction::RenewSame,
            Some(_) if input.force_admin => AcquireAction::GrantNew,
            Some(active) => AcquireAction::Conflict(super::PaneControlConflict {
                machine: input.machine.to_string(),
                pane_id: input.pane_id.to_string(),
                holder: active.holder.clone(),
                holder_machine: active.machine_of_holder.clone(),
                fence: active.fence,
                expires_ms: active.expires_ms,
                capacity_exhausted: false,
            }),
        }
    }

    /// Acquire or renew exclusive floor control on `(machine, pane_id)`.
    ///
    /// - If unleased or expired, grants a fresh fenced lease.
    /// - If held by the same `principal`, renews `expires_ms` in place.
    /// - If held by another active principal and `force_admin` is `true`,
    ///   steals control with an incremented fence.
    /// - Otherwise returns [`super::PaneControlConflict`].
    ///
    /// # Errors
    /// Returns [`super::PaneControlConflict`] when another principal holds an active
    /// lease and `force_admin` is `false`, or when `MAX_TRACKED_PANES` active
    /// leases are already held.
    pub fn acquire(
        &mut self,
        input: &super::PaneLeaseAcquireInput<'_>,
    ) -> Result<crate::wire_types::PaneControlStateDto, super::PaneControlConflict> {
        let key = (input.machine.to_string(), input.pane_id.to_string());
        let effective_ttl = effective_lease_ttl_ms(input.ttl_ms);
        let new_expires_ms = input.now_ms.saturating_add(effective_ttl);
        if new_expires_ms <= input.now_ms {
            // Clock is saturated at u64::MAX; fail closed so acquire() never
            // returns Ok with an already-expired lease.
            return Err(super::PaneControlConflict {
                machine: input.machine.to_string(),
                pane_id: input.pane_id.to_string(),
                holder: alloc::string::String::new(),
                holder_machine: alloc::string::String::new(),
                fence: self.pane_fence(&key),
                expires_ms: 0,
                capacity_exhausted: true,
            });
        }
        self.ensure_pane_capacity(&key, input.machine, input.pane_id, input.now_ms)?;

        let action = self.classify_acquire(&key, input);

        match action {
            AcquireAction::Conflict(err) => Err(err),
            AcquireAction::RenewSame => {
                let slot = self.panes.entry(key).or_insert_with(PaneSlot::empty);
                if let Some(active) = slot.controller.as_mut() {
                    active.machine_of_holder = input.holder_machine.to_string();
                    active.expires_ms = new_expires_ms;
                }
                Ok(slot.to_dto(input.machine, input.pane_id, input.now_ms))
            }
            AcquireAction::GrantNew => {
                let fence = self.allocate_fence();
                self.record_pane_fence(&key, fence);
                let slot = self.panes.entry(key).or_insert_with(PaneSlot::empty);
                slot.last_fence = fence;
                slot.controller = Some(super::PaneLease {
                    holder: input.principal.to_string(),
                    machine_of_holder: input.holder_machine.to_string(),
                    fence,
                    acquired_ms: input.now_ms,
                    expires_ms: new_expires_ms,
                });
                Ok(slot.to_dto(input.machine, input.pane_id, input.now_ms))
            }
        }
    }

    /// Release floor control on `(machine, pane_id)`.
    ///
    /// Succeeds idempotently if unleased/expired, if held by `principal`, or if
    /// `force_admin` is `true`.
    ///
    /// # Errors
    /// Returns [`super::PaneControlConflict`] if another active principal holds the
    /// lease and `force_admin` is `false`.
    pub fn release(
        &mut self,
        machine: &str,
        pane_id: &str,
        principal: &str,
        force_admin: bool,
        now_ms: u64,
    ) -> Result<crate::wire_types::PaneControlStateDto, super::PaneControlConflict> {
        let key = (machine.to_string(), pane_id.to_string());
        let high_water_fence = self.pane_fence(&key);
        let Some(slot) = self.panes.get_mut(&key) else {
            return Ok(empty_pane_state_with_fence(
                machine,
                pane_id,
                high_water_fence,
            ));
        };
        slot.prune_expired(now_ms);
        if let Some(active) = &slot.controller
            && active.holder != principal
            && !force_admin
        {
            return Err(super::PaneControlConflict {
                machine: machine.to_string(),
                pane_id: pane_id.to_string(),
                holder: active.holder.clone(),
                holder_machine: active.machine_of_holder.clone(),
                fence: active.fence,
                expires_ms: active.expires_ms,
                capacity_exhausted: false,
            });
        }
        slot.controller = None;
        let dto = slot.to_dto(machine, pane_id, now_ms);
        if slot.is_empty() {
            self.panes.remove(&key);
        }
        Ok(dto)
    }

    /// Check whether `principal` may send input to `(machine, pane_id)`.
    ///
    /// # Errors
    /// Returns [`super::PaneControlConflict`] when another active principal controls
    /// the pane or capacity is exhausted.
    pub fn check_control(
        &mut self,
        machine: &str,
        pane_id: &str,
        principal: &str,
        holder_machine: &str,
        now_ms: u64,
    ) -> Result<crate::wire_types::PaneControlStateDto, super::PaneControlConflict> {
        self.acquire(&super::PaneLeaseAcquireInput {
            machine,
            pane_id,
            principal,
            holder_machine,
            ttl_ms: Some(super::DEFAULT_PANE_LEASE_MS),
            force_admin: false,
            now_ms,
        })
    }
}

fn effective_lease_ttl_ms(ttl_ms: Option<u64>) -> u64 {
    match ttl_ms {
        None | Some(0) => super::DEFAULT_PANE_LEASE_MS,
        Some(ms) => ms.min(super::MAX_PANE_LEASE_MS),
    }
}

pub(super) fn empty_pane_state_with_fence(
    machine: &str,
    pane_id: &str,
    fence: u64,
) -> crate::wire_types::PaneControlStateDto {
    crate::wire_types::PaneControlStateDto {
        machine: machine.to_string(),
        pane_id: pane_id.to_string(),
        controller: None,
        controller_machine: None,
        fence,
        expires_ms: None,
        observers: alloc::vec::Vec::new(),
        observer_count: 0,
    }
}
