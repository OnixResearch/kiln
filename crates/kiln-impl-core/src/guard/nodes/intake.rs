//! Host-owner profile validation, policy derivation, and queue item construction.

impl super::schema::HostOwnerProfile {
    /// Re-admit the export with the Nickel contract's bounds.
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        let owner = &self.owner;
        if self.version != kiln_ci_core::fair_admission::ADMISSION_VERSION
            || owner.generation == 0
            || owner.observation_ttl_ms == 0
            || owner.observation_ttl_ms > self.limits.max_observation_age_ms
            || owner.reservation_ttl_ms == 0
            || self.deadline_ms == 0
        {
            return Err(super::schema::profile_error(
                "invalid host owner version, generation, window or deadline",
            ));
        }
        kiln_ci_core::fair_admission::validate_amounts(&owner.capacity)?;
        kiln_ci_core::fair_admission::validate_amounts(&self.per_work)?;
        kiln_ci_core::fair_admission::validate_amounts(&self.quota)?;
        if self.per_work.keys().ne(self.quota.keys())
            || self.per_work.iter().any(|(dimension, amount)| {
                owner.capacity.get(dimension).is_none_or(|cap| amount > cap)
                    || self.quota.get(dimension).is_none_or(|quota| amount > quota)
            })
        {
            return Err(super::schema::profile_error(
                "per-work amounts must use the quota dimensions and fit capacity and quota",
            ));
        }
        self.validate_repositories()?;
        self.policy().map(|_| ())
    }

    fn validate_repositories(&self) -> crate::types::CoreResult<()> {
        if self.repositories.is_empty()
            || self.repositories.len() > kiln_ci_core::fair_admission::MAX_RECORDS
        {
            return Err(super::schema::profile_error(
                "admitted repositories must be finite and non-empty",
            ));
        }
        let mut repositories = alloc::collections::BTreeSet::new();
        for entry in &self.repositories {
            let key = entry.repository.as_str();
            if !repositories.insert(key)
                || key.is_empty()
                || key.len() > super::schema::MAX_HOST_OWNER_REPOSITORY_BYTES
                || key != key.to_ascii_lowercase()
                || key.chars().any(char::is_control)
                || key.split('/').count() != 2
                || key.split('/').any(str::is_empty)
                || entry.classes.is_empty()
                || entry.classes.len() > kiln_ci_core::fair_admission::MAX_DIMENSIONS
            {
                return Err(super::schema::profile_error(
                    "repository keys must be unique lowercase owner/name with bounded classes",
                ));
            }
            validate_work_classes(&entry.classes)?;
        }
        Ok(())
    }

    /// Domain-tagged identity of the dimension contract: provider, host and
    /// capacity dimension names. A capacity value change keeps the basis.
    pub fn accounting_basis(&self) -> crate::types::CoreResult<crate::types::ContentId> {
        let mut parts = alloc::vec![self.owner.provider.as_str(), self.owner.host.as_str()];
        parts.extend(self.owner.capacity.keys().map(crate::types::Alias::as_str));
        super::schema::tagged("kiln.host-owner.accounting-basis.v1", &parts, &[])
    }

    /// The exact frozen admission policy this registration configures.
    pub fn policy(
        &self,
    ) -> crate::types::CoreResult<kiln_ci_core::fair_admission::AdmissionPolicy> {
        let limits = &self.limits;
        let policy = kiln_ci_core::fair_admission::AdmissionPolicy {
            version: kiln_ci_core::fair_admission::ADMISSION_VERSION,
            accounting_basis: self.accounting_basis()?,
            max_items: limits.max_items,
            max_bytes: limits.max_bytes,
            max_wait_ms: limits.max_wait_ms,
            max_observation_age_ms: limits.max_observation_age_ms,
            max_retry_after_ms: limits.max_retry_after_ms,
            max_children: limits.max_children,
            max_active: limits.max_active,
            strategy: crate::operations::FairnessStrategy::DominantShare,
            shares: alloc::collections::BTreeMap::from([(self.campaign.clone(), 1)]),
            group_limits: alloc::vec::Vec::new(),
            serving: None,
        };
        policy.validate()?;
        Ok(policy)
    }

    pub fn account_identity(&self) -> crate::types::CoreResult<crate::types::ContentId> {
        super::settle::host_owner_account_identity(&self.campaign, &self.tenant)
    }

    /// The campaign's one finite root account.
    pub fn root_account(
        &self,
    ) -> crate::types::CoreResult<kiln_ci_core::fair_admission::BudgetAccount> {
        Ok(kiln_ci_core::fair_admission::BudgetAccount {
            identity: self.account_identity()?,
            parent: None,
            parent_attempt: None,
            campaign: self.campaign.clone(),
            tenant: self.tenant.clone(),
            deadline_ms: self.deadline_ms,
            available: self.quota.clone(),
            consumed: kiln_ci_core::fair_admission::Amounts::new(),
            children: 0,
        })
    }

    /// The registered class of one work, or an unregistered refusal.
    pub fn work_class(
        &self,
        work: &crate::ImplementationWork,
    ) -> crate::types::CoreResult<&super::schema::HostOwnerWorkClass> {
        let repository = self
            .repositories
            .iter()
            .find(|entry| entry.repository == work.repository)
            .ok_or_else(|| {
                super::schema::err(
                    "host_owner_unregistered",
                    "repository is not registered with this host owner",
                )
            })?;
        repository
            .classes
            .iter()
            .find(|class| {
                class.project == work.project
                    && class.verification_profile == work.verification_profile
            })
            .ok_or_else(|| {
                super::schema::err(
                    "host_owner_unregistered",
                    "work class is not registered for this repository",
                )
            })
    }

    /// The queue row of one registered work. The ledger assigns order and bytes.
    pub fn queue_item(
        &self,
        work: &crate::ImplementationWork,
        now_ms: u64,
    ) -> crate::types::CoreResult<kiln_ci_core::fair_admission::QueueItem> {
        self.work_class(work)?;
        Ok(kiln_ci_core::fair_admission::QueueItem {
            work_version: work.identity()?,
            account: self.account_identity()?,
            tenant: self.tenant.clone(),
            campaign: self.campaign.clone(),
            repository: crate::types::Alias::new(work.repository.clone())?,
            priority: work.priority,
            bytes: 1,
            enqueued_at_ms: now_ms,
            deadline_ms: self.deadline_ms,
            eligible_at_ms: now_ms,
            claim: None,
            phase: kiln_ci_core::fair_admission::AdmissionPhase::PreClaim,
            reason: kiln_ci_core::fair_admission::AdmissionReason::Waiting,
            order: 0,
            required_owners: alloc::collections::BTreeMap::from([(
                self.owner.provider.clone(),
                kiln_ci_core::fair_admission::ChargeKind::Execution,
            )]),
            shared_allocations: alloc::vec::Vec::new(),
            budget: self.per_work.clone(),
        })
    }

    /// The campaign usage observation at `now_ms`. Measured usage is zero; the
    /// ledger composes every retained debit on top, so nothing is reset.
    pub fn usage_observation(
        &self,
        ledger: &kiln_ci_core::fair_admission::AdmissionLedger,
        now_ms: u64,
    ) -> crate::types::CoreResult<kiln_ci_core::fair_admission::UsageObservation> {
        let prior = ledger.observations.get(&self.campaign);
        let generation = match prior {
            Some(prior) => prior.generation.checked_add(1).ok_or_else(|| {
                super::schema::err("host_owner_usage", "usage generation exhausted")
            })?,
            None => 1,
        };
        Ok(kiln_ci_core::fair_admission::UsageObservation {
            usage: crate::operations::TenantUsage {
                tenant: self.campaign.clone(),
                share: 1,
                provider: self.owner.provider.clone(),
                interval_start: prior.map_or(now_ms, |prior| prior.usage.interval_start),
                interval_end: now_ms,
                observed_at: now_ms,
                resources: self
                    .owner
                    .capacity
                    .iter()
                    .map(|(dimension, capacity)| {
                        (
                            dimension.clone(),
                            crate::operations::UsageValue {
                                amount: 0,
                                capacity: Some(*capacity),
                            },
                        )
                    })
                    .collect(),
            },
            generation,
            accounting_basis: self.accounting_basis()?,
            covered: alloc::collections::BTreeMap::new(),
            complete: true,
        })
    }
}

fn validate_work_classes(
    classes: &[super::schema::HostOwnerWorkClass],
) -> crate::types::CoreResult<()> {
    let mut names = alloc::collections::BTreeSet::new();
    let mut contracts = alloc::collections::BTreeSet::new();
    for class in classes {
        crate::types::ContentId::from_blake3_hex(class.verification_profile.as_str())?;
        if !names.insert(class.name.as_str())
            || !contracts.insert((class.project.as_str(), class.verification_profile.as_str()))
            || class.project.is_empty()
            || class.project.len() > super::schema::MAX_HOST_OWNER_PROJECT_BYTES
            || class.project.chars().any(char::is_control)
        {
            return Err(super::schema::profile_error(
                "work classes must have unique names and unambiguous contracts",
            ));
        }
    }
    Ok(())
}
