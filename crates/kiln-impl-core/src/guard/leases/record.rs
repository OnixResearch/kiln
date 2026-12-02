//! Attempt lineage bindings, issuance intents, and budget references.

/// The #61 budget reservation one grant is charged against.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantBudget {
    /// Parent budget account the reservation was transferred from.
    pub parent_budget_identity: crate::types::ContentId,
    /// Account the grant charges: the parent's account under shared-parent
    /// charging, or a disjoint #61 `Transfer` child account.
    pub account: crate::types::ContentId,
}

/// The exact attempt lineage a binding is valid for, read from the current
/// attempt owner. The shell builds it only for the current, active attempt of
/// a work unit; it never builds facts for a non-current attempt.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptLineage {
    /// Selected campaign revision, when the attempt runs under a campaign.
    pub campaign_revision: Option<crate::types::ContentId>,
    /// Project of the admitted work (`ImplementationWork.project`).
    pub project: alloc::string::String,
    /// Work identity.
    pub work: crate::types::ContentId,
    /// Work version.
    pub work_version: u64,
    /// Attempt identity.
    pub attempt: crate::types::ContentId,
    /// Current attempt fence.
    pub fence: u64,
}

/// One attempt's admitted authority binding
/// (`kiln.attempt-authority-binding.v1`). It holds proof references only.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptAuthorityBinding {
    /// Contract schema.
    pub schema: alloc::string::String,
    /// Immutable ceiling of this binding.
    pub ceiling: super::cap::AuthorityCeiling,
    /// Standing root policy reference the lineage descends from.
    pub root_policy_ref: alloc::string::String,
    /// UCAN proof reference: BLAKE3 of the compact token. Never the token.
    pub grant_ref: [u8; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES],
    /// Holder DID.
    pub holder: alloc::string::String,
    /// Worker incarnation the grant is bound to, when one exists.
    pub incarnation: Option<crate::types::ContentId>,
    /// Selected campaign revision.
    pub campaign_revision: Option<crate::types::ContentId>,
    /// Work identity.
    pub work: crate::types::ContentId,
    /// Work version.
    pub work_version: u64,
    /// Attempt identity.
    pub attempt: crate::types::ContentId,
    /// Attempt fence.
    pub fence: u64,
    /// #61 reservation the grant is charged against.
    pub budget: GrantBudget,
    /// Parent binding identity, absent for a root binding.
    pub parent: Option<crate::types::ContentId>,
    /// Distance from the root binding.
    pub depth: u8,
    /// Revocation generation observed when the grant was admitted.
    pub revocation_generation: u64,
    /// BLAKE3 identity over every other field.
    pub identity: crate::types::ContentId,
}

impl AttemptAuthorityBinding {
    /// Revalidate bounds, ceiling and identity of a binding that may have
    /// arrived through serde.
    ///
    /// # Errors
    /// Returns a diagnostic for a wrong schema, malformed field, a zero proof
    /// reference, an inconsistent depth, or an identity that does not recompute.
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        if self.grant_ref == super::vocab::NO_GRANT_REF {
            return Err(crate::types::Diagnostic::new(
                "authority_binding_grant_ref",
                "binding.grant_ref",
                "authority binding requires a proof reference",
            ));
        }
        self.fields().validate()?;
        self.identity.validate()?;
        if self.identity.as_str() != self.fields().binding_digest_hex(&self.grant_ref) {
            return Err(crate::types::Diagnostic::new(
                "authority_binding_identity",
                "binding.identity",
                "authority binding identity does not recompute",
            ));
        }
        Ok(())
    }

    /// The attempt lineage this binding is valid for. The project is the
    /// ceiling's, which admission requires to equal the work's project.
    #[must_use]
    pub fn lineage(&self) -> AttemptLineage {
        self.fields().lineage()
    }

    pub(super) fn fields(&self) -> super::shape::GrantFields<'_> {
        super::shape::GrantFields {
            schema: &self.schema,
            ceiling: &self.ceiling,
            root_policy_ref: &self.root_policy_ref,
            holder: &self.holder,
            incarnation: self.incarnation.as_ref(),
            campaign_revision: self.campaign_revision.as_ref(),
            work: &self.work,
            work_version: self.work_version,
            attempt: &self.attempt,
            fence: self.fence,
            budget: &self.budget,
            parent: self.parent.as_ref(),
            depth: self.depth,
            revocation_generation: self.revocation_generation,
        }
    }

    /// Refusal when this binding does not bind exactly `current`. Another
    /// campaign revision, project, work or version is foreign; with those
    /// equal, another fence is a replaced attempt and therefore stale; with the
    /// fence equal too, another attempt identity is foreign.
    pub(super) fn lineage_refusal(
        &self,
        current: &AttemptLineage,
    ) -> Option<super::vocab::LineageRefusal> {
        if self.campaign_revision != current.campaign_revision
            || self.ceiling.project != current.project
            || self.work != current.work
            || self.work_version != current.work_version
        {
            return Some(super::vocab::LineageRefusal::ForeignLineage);
        }
        if self.fence != current.fence {
            return Some(super::vocab::LineageRefusal::StaleGeneration);
        }
        if self.attempt != current.attempt {
            return Some(super::vocab::LineageRefusal::ForeignLineage);
        }
        None
    }
}

/// An admitted, not yet issued grant: the issuance intent. Its `intent`
/// identity is deterministic over every binding field except the proof
/// reference. Recovery resumes the stored intent record rather than
/// re-deriving it from fresh facts, so it never issues a second grant.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmittedGrant {
    /// Contract schema of the binding this intent issues.
    pub schema: alloc::string::String,
    /// Immutable ceiling.
    pub ceiling: super::cap::AuthorityCeiling,
    /// Standing root policy reference.
    pub root_policy_ref: alloc::string::String,
    /// Holder DID.
    pub holder: alloc::string::String,
    /// Worker incarnation.
    pub incarnation: Option<crate::types::ContentId>,
    /// Selected campaign revision.
    pub campaign_revision: Option<crate::types::ContentId>,
    /// Work identity.
    pub work: crate::types::ContentId,
    /// Work version.
    pub work_version: u64,
    /// Attempt identity.
    pub attempt: crate::types::ContentId,
    /// Attempt fence.
    pub fence: u64,
    /// #61 reservation.
    pub budget: GrantBudget,
    /// Parent binding identity, absent for a root grant.
    pub parent: Option<crate::types::ContentId>,
    /// Distance from the root binding.
    pub depth: u8,
    /// Revocation generation observed at admission.
    pub revocation_generation: u64,
    /// BLAKE3 intent identity over every other field.
    pub intent: crate::types::ContentId,
}

impl AdmittedGrant {
    /// Revalidate bounds and recompute the intent identity.
    ///
    /// # Errors
    /// Returns a diagnostic for a malformed field or an intent that does not
    /// recompute.
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        self.fields().validate()?;
        self.intent.validate()?;
        if self.intent.as_str() != self.fields().intent_digest_hex() {
            return Err(crate::types::Diagnostic::new(
                "authority_grant_intent",
                "grant.intent",
                "authority grant intent does not recompute",
            ));
        }
        Ok(())
    }

    /// Whether this intent binds exactly `current`.
    #[must_use]
    pub fn binds(&self, current: &AttemptLineage) -> bool {
        self.campaign_revision == current.campaign_revision
            && self.ceiling.project == current.project
            && self.work == current.work
            && self.work_version == current.work_version
            && self.attempt == current.attempt
            && self.fence == current.fence
    }

    /// Identity of the binding this intent issues under `grant_ref`.
    ///
    /// # Errors
    /// Returns a diagnostic for a zero proof reference.
    pub fn binding_identity(
        &self,
        grant_ref: &[u8; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES],
    ) -> crate::types::CoreResult<crate::types::ContentId> {
        if *grant_ref == super::vocab::NO_GRANT_REF {
            return Err(crate::types::Diagnostic::new(
                "authority_binding_grant_ref",
                "binding.grant_ref",
                "authority binding requires a proof reference",
            ));
        }
        crate::types::ContentId::from_blake3_hex(self.fields().binding_digest_hex(grant_ref))
    }

    /// Record the minted token's proof reference and produce the binding.
    ///
    /// # Errors
    /// Returns a diagnostic for a zero proof reference.
    pub fn issue(
        self,
        grant_ref: [u8; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES],
    ) -> crate::types::CoreResult<AttemptAuthorityBinding> {
        let identity = self.binding_identity(&grant_ref)?;
        Ok(AttemptAuthorityBinding {
            schema: self.schema,
            ceiling: self.ceiling,
            root_policy_ref: self.root_policy_ref,
            grant_ref,
            holder: self.holder,
            incarnation: self.incarnation,
            campaign_revision: self.campaign_revision,
            work: self.work,
            work_version: self.work_version,
            attempt: self.attempt,
            fence: self.fence,
            budget: self.budget,
            parent: self.parent,
            depth: self.depth,
            revocation_generation: self.revocation_generation,
            identity,
        })
    }

    fn fields(&self) -> super::shape::GrantFields<'_> {
        super::shape::GrantFields {
            schema: &self.schema,
            ceiling: &self.ceiling,
            root_policy_ref: &self.root_policy_ref,
            holder: &self.holder,
            incarnation: self.incarnation.as_ref(),
            campaign_revision: self.campaign_revision.as_ref(),
            work: &self.work,
            work_version: self.work_version,
            attempt: &self.attempt,
            fence: self.fence,
            budget: &self.budget,
            parent: self.parent.as_ref(),
            depth: self.depth,
            revocation_generation: self.revocation_generation,
        }
    }
}
