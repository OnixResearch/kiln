//! Deferred payload release outside the synchronization boundary.

/// Bounded deferred-store failure.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoreError {
    /// Configured capacity cannot fit host indexing.
    InvalidLimit,
    /// Store is at explicit capacity.
    Full,
    /// Synchronization state is poisoned.
    Poisoned,
    /// Trim plan does not match the observed store state.
    PlanMismatch,
    /// Count arithmetic overflowed.
    ArithmeticOverflow,
}

/// Rejected value returned to its caller after synchronization ends.
#[derive(Debug)]
pub struct RejectedValue<T> {
    /// Bounded rejection class.
    pub class: StoreError,
    /// Caller-owned value that was not inserted.
    pub value: T,
}

/// Observed release result after synchronization ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TrimObservation {
    /// Payloads released after synchronization.
    pub dropped_entries: u32,
    /// Entries left in the store.
    pub remaining_entries: u32,
}

/// Read-only synchronization-state probe for release-order verification.
#[derive(Clone, Debug)]
pub struct BoundaryProbe {
    is_active: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl BoundaryProbe {
    /// Returns true while trim mutation owns the synchronization boundary.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.is_active.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Bounded retention store with explicit deferred release.
#[derive(Debug)]
pub struct DeferredStore<T> {
    entries: std::sync::Mutex<std::collections::VecDeque<T>>,
    is_boundary_active: std::sync::Arc<std::sync::atomic::AtomicBool>,
    max_entries: u32,
}

impl<T> DeferredStore<T> {
    /// Creates an empty store from explicit capacity.
    ///
    /// Zero capacity is valid and retains no entries.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::InvalidLimit`] when capacity cannot fit host
    /// indexing.
    pub fn new(max_entries: u32) -> Result<Self, StoreError> {
        let entry_slots = usize::try_from(max_entries).map_err(|_| StoreError::InvalidLimit)?;
        Ok(Self {
            entries: std::sync::Mutex::new(std::collections::VecDeque::with_capacity(entry_slots)),
            is_boundary_active: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            max_entries,
        })
    }

    /// Inserts one value without implicit eviction.
    ///
    /// # Errors
    ///
    /// Returns [`RejectedValue`] when the store is full or unavailable. The
    /// caller receives the value only after synchronization ends.
    pub fn push(&self, value: T) -> Result<(), RejectedValue<T>> {
        let Ok(mut entries) = self.entries.lock() else {
            return Err(RejectedValue {
                class: StoreError::Poisoned,
                value,
            });
        };
        let Ok(current_entries) = u32::try_from(entries.len()) else {
            return Err(RejectedValue {
                class: StoreError::ArithmeticOverflow,
                value,
            });
        };
        if current_entries >= self.max_entries {
            return Err(RejectedValue {
                class: StoreError::Full,
                value,
            });
        }
        entries.push_back(value);
        Ok(())
    }

    /// Returns the current entry count.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] when synchronization is poisoned or the count
    /// cannot fit the public type.
    pub fn len(&self) -> Result<u32, StoreError> {
        let entries = self.entries.lock().map_err(|_| StoreError::Poisoned)?;
        u32::try_from(entries.len()).map_err(|_| StoreError::ArithmeticOverflow)
    }

    /// Returns true when the store is empty.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] when synchronization is poisoned.
    pub fn is_empty(&self) -> Result<bool, StoreError> {
        let entries = self.entries.lock().map_err(|_| StoreError::Poisoned)?;
        Ok(entries.is_empty())
    }

    /// Observes count only when the synchronization boundary is available.
    ///
    /// `None` means another caller currently owns the boundary.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] for poisoned state or unrepresentable count.
    pub fn try_len(&self) -> Result<Option<u32>, StoreError> {
        match self.entries.try_lock() {
            Ok(entries) => {
                let count =
                    u32::try_from(entries.len()).map_err(|_| StoreError::ArithmeticOverflow)?;
                Ok(Some(count))
            }
            Err(std::sync::TryLockError::WouldBlock) => Ok(None),
            Err(std::sync::TryLockError::Poisoned(_)) => Err(StoreError::Poisoned),
        }
    }

    /// Returns a read-only synchronization-state probe.
    #[must_use]
    pub fn boundary_probe(&self) -> BoundaryProbe {
        BoundaryProbe {
            is_active: std::sync::Arc::clone(&self.is_boundary_active),
        }
    }

    /// Executes a reviewed trim plan and releases removed values after unlock.
    ///
    /// The supplied release function cannot run until the store guard is gone.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] when the plan does not bind current state or
    /// synchronization fails.
    pub fn execute_trim<F>(
        &self,
        plan: bounded_observability_core::hysteresis::TrimPlan,
        release: F,
    ) -> Result<TrimObservation, StoreError>
    where
        F: FnOnce(Vec<T>),
    {
        let drop_slots =
            usize::try_from(plan.drop_entries).map_err(|_| StoreError::InvalidLimit)?;
        let mut deferred = Vec::with_capacity(drop_slots);
        let remaining_slots = {
            let mut entries = self.entries.lock().map_err(|_| StoreError::Poisoned)?;
            let active_entries =
                u32::try_from(entries.len()).map_err(|_| StoreError::ArithmeticOverflow)?;
            if active_entries != plan.active_entries {
                return Err(StoreError::PlanMismatch);
            }
            if plan.drop_entries > active_entries {
                return Err(StoreError::PlanMismatch);
            }
            self.is_boundary_active
                .store(true, std::sync::atomic::Ordering::SeqCst);
            for _entry in 0..drop_slots {
                if let Some(value) = entries.pop_front() {
                    deferred.push(value);
                }
            }
            entries.len()
        };
        self.is_boundary_active
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let remaining_entries =
            u32::try_from(remaining_slots).map_err(|_| StoreError::ArithmeticOverflow)?;
        if remaining_entries != plan.target_entries {
            return Err(StoreError::PlanMismatch);
        }
        debug_assert_eq!(deferred.len(), drop_slots);
        debug_assert_eq!(remaining_entries, plan.target_entries);
        release(deferred);
        Ok(TrimObservation {
            dropped_entries: plan.drop_entries,
            remaining_entries,
        })
    }
}
