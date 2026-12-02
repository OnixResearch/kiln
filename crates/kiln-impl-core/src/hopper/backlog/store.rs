//! Admitted work ledger storage, admission, retirement, and compaction.

use alloc::string::ToString;

/// The exact admitted state. `current` holds one version per canonical key;
/// superseded versions remain in history for audit and replay.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WorkLedger {
    pub(super) current:
        alloc::collections::BTreeMap<alloc::string::String, super::model::ImplementationWork>,
    pub(super) superseded: alloc::vec::Vec<super::model::ImplementationWork>,
    /// Opt-in plan review (#93). Absent, eligibility and the stored form are
    /// unchanged.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub(super) plan_review: Option<crate::PlanReviewPolicy>,
    /// Plan review threads by exact work identity.
    #[serde(
        default = "crate::defaults::map",
        skip_serializing_if = "alloc::collections::BTreeMap::is_empty"
    )]
    pub(super) plan_threads: alloc::collections::BTreeMap<alloc::string::String, crate::PlanThread>,
}

impl WorkLedger {
    pub fn current(&self) -> impl Iterator<Item = &super::model::ImplementationWork> {
        self.current.values()
    }

    #[must_use]
    pub fn superseded(&self) -> &[super::model::ImplementationWork] {
        &self.superseded
    }

    pub fn get(
        &self,
        canonical_key: &crate::types::ContentId,
    ) -> Option<&super::model::ImplementationWork> {
        self.current.get(canonical_key.as_str())
    }

    /// Find the active current work entry matching `work_id` (`work.identity()`).
    #[must_use]
    pub fn find_current_by_identity(
        &self,
        work_id: &crate::types::ContentId,
    ) -> Option<&super::model::ImplementationWork> {
        self.current
            .values()
            .find(|work| work.identity().ok().as_ref() == Some(work_id))
    }

    /// Admit one source observation.
    ///
    /// Duplicate and out-of-order observations never dispatch: they either
    /// return the retained identity, are marked stale, or refuse ambiguity.
    // r[impl kiln.implementation.replay] r[impl kiln.implementation.eligibility]
    pub fn admit(
        &mut self,
        work: &super::model::ImplementationWork,
        mapping: Option<&super::model::SourceMapping>,
        enrollment: &super::model::Enrollment,
    ) -> crate::types::CoreResult<super::model::AdmissionDecision> {
        super::check::validate_work(work, mapping, enrollment)?;
        let identity = work.identity()?;
        let key = work.canonical_key()?;
        let key_text = key.as_str().to_string();
        let eligibility = self.eligibility(work, &identity)?;
        let Some(existing) = self.current.get(&key_text) else {
            self.current.insert(key_text, work.clone());
            return Ok(super::model::AdmissionDecision::Admitted {
                identity,
                eligibility,
            });
        };
        let existing_identity = existing.identity()?;
        match work.revision.cmp(&existing.revision) {
            core::cmp::Ordering::Less => Ok(super::model::AdmissionDecision::Stale {
                current: existing_identity,
            }),
            core::cmp::Ordering::Equal => {
                if existing_identity == identity {
                    Ok(super::model::AdmissionDecision::Duplicate { identity })
                } else {
                    Err(crate::types::Diagnostic::new(
                        "implementation_revision_ambiguous",
                        "work.revision",
                        "one source sequence produced two different work versions",
                    ))
                }
            }
            core::cmp::Ordering::Greater => {
                if existing_identity == identity {
                    return Ok(super::model::AdmissionDecision::Duplicate { identity });
                }
                let previous = self.current.insert(key_text, work.clone()).ok_or_else(|| {
                    crate::types::Diagnostic::new(
                        "implementation_ledger",
                        "work.ledger",
                        "admitted work disappeared from the ledger",
                    )
                })?;
                self.superseded.push(previous);
                Ok(super::model::AdmissionDecision::Superseded {
                    previous: existing_identity,
                    identity,
                })
            }
        }
    }

    /// Retire current `cairn_task`-only work items for `repository` whose
    /// canonical keys are absent from `active_keys`.
    ///
    /// Non-Cairn work (including `github_issue`, `cairn_artifact`, or mapped
    /// multi-source items) and work belonging to other repositories are never
    /// modified. Retired items whose exact `(identity, revision)` is referenced
    /// in `referenced_work` are preserved in `superseded` (once) so attempt
    /// lookups still resolve; unreferenced items are dropped cleanly. Returns
    /// the canonical keys of all retired items.
    pub fn retire_missing_cairn_work(
        &mut self,
        repository: &str,
        active_keys: &alloc::collections::BTreeSet<alloc::string::String>,
        referenced_work: &alloc::collections::BTreeSet<(crate::types::ContentId, u64)>,
    ) -> alloc::vec::Vec<crate::types::ContentId> {
        let stale_keys: alloc::vec::Vec<alloc::string::String> = self
            .current
            .iter()
            .filter(|(key, work)| {
                work.repository.eq_ignore_ascii_case(repository)
                    && !work.aliases.is_empty()
                    && work
                        .aliases
                        .iter()
                        .all(|alias| alias.kind == super::model::WorkSourceKind::CairnTask)
                    && !active_keys.contains(key.as_str())
            })
            .map(|(key, _)| key.clone())
            .collect();
        let mut retired = alloc::vec::Vec::with_capacity(stale_keys.len());
        for key_text in stale_keys {
            let Some(work) = self.current.remove(&key_text) else {
                continue;
            };
            if let Ok(canonical_key) = work
                .canonical_key()
                .or_else(|_| crate::types::ContentId::from_blake3_hex(key_text))
            {
                retired.push(canonical_key);
            }
            if let Ok(identity) = work.identity()
                && referenced_work.contains(&(identity.clone(), work.revision))
            {
                let is_already_retained = self.superseded.iter().any(|existing| {
                    existing.revision == work.revision
                        && existing.identity().is_ok_and(|id| id == identity)
                });
                if !is_already_retained {
                    self.superseded.push(work);
                }
            }
        }
        retired
    }

    /// Retire one active work entry matching `work_id` (`work.identity()`) from
    /// `current`, preserving its exact `(identity, revision)` in `superseded`
    /// when referenced by a retained attempt. Returns `None` if `work_id` is
    /// not active in `current`.
    pub fn retire_work(
        &mut self,
        work_id: &crate::types::ContentId,
        referenced_work: &alloc::collections::BTreeSet<(crate::types::ContentId, u64)>,
    ) -> Option<super::model::ImplementationWork> {
        let key_text = self.current.iter().find_map(|(key, work)| {
            (work.identity().ok().as_ref() == Some(work_id)).then(|| key.clone())
        })?;
        let work = self.current.remove(&key_text)?;
        if referenced_work.contains(&(work_id.clone(), work.revision)) {
            let is_already_retained = self.superseded.iter().any(|existing| {
                existing.revision == work.revision
                    && existing.identity().is_ok_and(|id| &id == work_id)
            });
            if !is_already_retained {
                self.superseded.push(work.clone());
            }
        }
        Some(work)
    }

    /// Compact `superseded` by removing redundant entries while preserving every
    /// exact `(work_identity, work_revision)` pair in `referenced_work` (once)
    /// and at most one copy per unreferenced distinct `identity` whose identity
    /// differs from `current` for the same canonical key.
    ///
    /// Returns the number of entries removed from `superseded`.
    pub fn compact_superseded(
        &mut self,
        referenced_work: &alloc::collections::BTreeSet<(crate::types::ContentId, u64)>,
    ) -> u64 {
        let current_identities: alloc::collections::BTreeMap<
            alloc::string::String,
            crate::types::ContentId,
        > = self
            .current
            .iter()
            .filter_map(|(key, work)| work.identity().ok().map(|id| (key.clone(), id)))
            .collect();
        let mut covered_identities = alloc::collections::BTreeSet::new();
        for entry in &self.superseded {
            if let Ok(identity) = entry.identity()
                && referenced_work.contains(&(identity.clone(), entry.revision))
            {
                covered_identities.insert(identity);
            }
        }
        let mut seen_referenced = alloc::collections::BTreeSet::new();
        let mut retained = alloc::vec::Vec::with_capacity(self.superseded.len());
        let mut removed = 0_u64;
        for entry in core::mem::take(&mut self.superseded) {
            let Ok(identity) = entry.identity() else {
                retained.push(entry);
                continue;
            };
            let Ok(key) = entry.canonical_key() else {
                retained.push(entry);
                continue;
            };
            if referenced_work.contains(&(identity.clone(), entry.revision)) {
                if seen_referenced.insert((identity, entry.revision)) {
                    retained.push(entry);
                } else {
                    removed = removed.saturating_add(1);
                }
                continue;
            }
            if current_identities.get(key.as_str()) == Some(&identity) {
                removed = removed.saturating_add(1);
                continue;
            }
            if covered_identities.insert(identity) {
                retained.push(entry);
            } else {
                removed = removed.saturating_add(1);
            }
        }
        self.superseded = retained;
        removed
    }
}
