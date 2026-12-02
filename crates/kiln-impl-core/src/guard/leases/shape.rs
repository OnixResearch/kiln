//! Borrowed binding fields shared by intent and binding identity derivation.

use alloc::string::ToString;

/// Borrowed binding fields shared by the intent and binding identities.
pub(super) struct GrantFields<'a> {
    pub(super) schema: &'a str,
    pub(super) ceiling: &'a super::cap::AuthorityCeiling,
    pub(super) root_policy_ref: &'a str,
    pub(super) holder: &'a str,
    pub(super) incarnation: Option<&'a crate::types::ContentId>,
    pub(super) campaign_revision: Option<&'a crate::types::ContentId>,
    pub(super) work: &'a crate::types::ContentId,
    pub(super) work_version: u64,
    pub(super) attempt: &'a crate::types::ContentId,
    pub(super) fence: u64,
    pub(super) budget: &'a super::record::GrantBudget,
    pub(super) parent: Option<&'a crate::types::ContentId>,
    pub(super) depth: u8,
    pub(super) revocation_generation: u64,
}

// r[impl kiln.attempt.grant_lineage.identity]
impl GrantFields<'_> {
    pub(super) fn lineage(&self) -> super::record::AttemptLineage {
        super::record::AttemptLineage {
            campaign_revision: self.campaign_revision.cloned(),
            project: self.ceiling.project.clone(),
            work: self.work.clone(),
            work_version: self.work_version,
            attempt: self.attempt.clone(),
            fence: self.fence,
        }
    }

    pub(super) fn validate(&self) -> crate::types::CoreResult<()> {
        if self.schema != super::vocab::ATTEMPT_AUTHORITY_BINDING_SCHEMA {
            return Err(crate::types::Diagnostic::new(
                "authority_binding_schema",
                "binding.schema",
                "authority binding schema is not supported",
            ));
        }
        self.ceiling.validate()?;
        super::vocab::text_field(
            "binding.root_policy_ref",
            self.root_policy_ref,
            kiln_ci_core::authority_types::MAX_AUTHORITY_REFERENCE_BYTES,
        )?;
        super::vocab::text_field(
            "binding.holder",
            self.holder,
            kiln_ci_core::authority_types::MAX_AUTHORITY_FIELD_BYTES,
        )?;
        for id in [self.incarnation, self.campaign_revision, self.parent]
            .into_iter()
            .flatten()
            .chain([
                self.work,
                self.attempt,
                &self.budget.parent_budget_identity,
                &self.budget.account,
            ])
        {
            id.validate()?;
        }
        if self.work_version == 0 {
            return Err(crate::types::Diagnostic::new(
                "authority_binding_version",
                "binding.work_version",
                "authority binding requires a non-zero work version",
            ));
        }
        if self
            .ceiling
            .work
            .as_ref()
            .is_some_and(|work| work != self.work)
        {
            return Err(crate::types::Diagnostic::new(
                "authority_binding_work",
                "binding.work",
                "authority binding work lies outside its ceiling",
            ));
        }
        if (self.depth == 0) != self.parent.is_none()
            || self.depth.saturating_add(self.ceiling.max_depth)
                > kiln_ci_core::authority_types::MAX_GRANT_DEPTH
        {
            return Err(crate::types::Diagnostic::new(
                "authority_binding_depth",
                "binding.depth",
                "authority binding depth must be zero exactly for a root and stay within the lineage bound",
            ));
        }
        Ok(())
    }

    fn hash_into(&self, hasher: &mut blake3::Hasher) {
        super::vocab::put_text(hasher, self.schema);
        super::vocab::put_id(hasher, &self.ceiling.identity);
        super::vocab::put_text(hasher, self.root_policy_ref);
        super::vocab::put_text(hasher, self.holder);
        super::vocab::put_optional_id(hasher, self.incarnation);
        super::vocab::put_optional_id(hasher, self.campaign_revision);
        super::vocab::put_id(hasher, self.work);
        super::vocab::put_u64(hasher, self.work_version);
        super::vocab::put_id(hasher, self.attempt);
        super::vocab::put_u64(hasher, self.fence);
        super::vocab::put_id(hasher, &self.budget.parent_budget_identity);
        super::vocab::put_id(hasher, &self.budget.account);
        super::vocab::put_optional_id(hasher, self.parent);
        hasher.update(&[self.depth]);
        super::vocab::put_u64(hasher, self.revocation_generation);
    }

    pub(super) fn intent_digest_hex(&self) -> alloc::string::String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(super::vocab::INTENT_DOMAIN);
        self.hash_into(&mut hasher);
        hasher.finalize().to_hex().to_string()
    }

    pub(super) fn binding_digest_hex(
        &self,
        grant_ref: &[u8; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES],
    ) -> alloc::string::String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(super::vocab::BINDING_DOMAIN);
        self.hash_into(&mut hasher);
        hasher.update(grant_ref);
        hasher.finalize().to_hex().to_string()
    }

    pub(super) fn admit(self) -> crate::types::CoreResult<super::record::AdmittedGrant> {
        self.validate()?;
        let intent = crate::types::ContentId::from_blake3_hex(self.intent_digest_hex())?;
        Ok(super::record::AdmittedGrant {
            schema: self.schema.to_string(),
            ceiling: self.ceiling.clone(),
            root_policy_ref: self.root_policy_ref.to_string(),
            holder: self.holder.to_string(),
            incarnation: self.incarnation.cloned(),
            campaign_revision: self.campaign_revision.cloned(),
            work: self.work.clone(),
            work_version: self.work_version,
            attempt: self.attempt.clone(),
            fence: self.fence,
            budget: self.budget.clone(),
            parent: self.parent.cloned(),
            depth: self.depth,
            revocation_generation: self.revocation_generation,
            intent,
        })
    }
}
