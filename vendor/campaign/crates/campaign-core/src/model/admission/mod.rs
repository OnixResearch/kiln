const LABEL_CAMPAIGN: &[u8] = b"campaign-admission";

#[derive(Clone, Debug, Eq, PartialEq)]
/// Consumer-supplied initial admission of one campaign: its history binding, policy identities,
/// bounds, starting budgets, and root moments; `admit_campaign` records it as the first event.
// r[impl campaign.identity]
// `CampaignAdmission` is the published Campaign core API name of the admission input.
pub struct CampaignAdmission {
    /// Campaign identity derived by [`CampaignAdmission::derive`] over every bound fact.
    pub campaign_id: crate::identity::Id,
    /// Campaign admission schema version; must equal `CAMPAIGN_SCHEMA_VERSION`.
    pub schema_version: u32,
    /// Exact Choregraph projection the campaign's control history lives in.
    pub projection: super::projection::ProjectionBinding,
    /// Exploration policy identity bound into the campaign identity.
    pub policy_id: crate::identity::Id,
    /// Guidance ordering profile every guidance record must name.
    pub guidance_profile_id: crate::identity::Id,
    /// Entropy profile identity the campaign binds for exploratory selection.
    pub entropy_profile_id: crate::identity::Id,
    /// Budget profile identity the campaign binds for its resource budgets.
    pub budget_profile_id: crate::identity::Id,
    /// Adapter identity; must equal the projection binding's adapter.
    pub adapter_id: crate::identity::Id,
    /// Control-history domain; must equal the projection binding's control domain.
    pub control_domain_id: crate::identity::Id,
    /// Hard exploration limits, with their derived identity.
    pub bounds: super::bounds::ExplorationBounds,
    /// Starting budget per resource dimension: unique dimensions, at most
    /// `max_resource_dimensions`, sorted by dimension by `derive`.
    pub resource_budgets: alloc::vec::Vec<super::bounds::ResourceAmount>,
    /// Root moments: unique, at least one and at most `max_roots`, sorted by moment by `derive`.
    pub roots: alloc::vec::Vec<super::projection::RootMoment>,
    /// Canonically sorted operation schemas that candidates may declare.
    pub operation_schema_ids: alloc::vec::Vec<crate::identity::Id>,
}

impl CampaignAdmission {
    /// Validates the admission, sorts roots, budgets, and operation schemas canonically, and fills
    /// in the derived `campaign_id`.
    ///
    /// # Errors
    ///
    /// Returns `UnsupportedVersion` for another schema version; any [`ProjectionBinding::validate`]
    /// or bounds validation error; `MissingIdentity` or `CrossedIdentity` for an absent or
    /// wrong-kind identity; `CrossedIdentity` when the adapter or control domain differs from the
    /// projection or a root belongs to another projection; `EmptyRoots`, `DuplicateRoot`, or
    /// `UnsupportedSchema` for no root, a repeated root, or no operation schema;
    /// `DuplicateIdentity` for a repeated budget dimension or schema; and `BoundExceeded` over the
    /// root, resource-dimension, or operation-schema bound.
    ///
    /// [`ProjectionBinding::validate`]: super::projection::ProjectionBinding::validate
    // r[impl campaign.identity]
    pub fn derive(mut self) -> crate::error::CampaignResult<Self> {
        self.validate_without_campaign_id()?;
        let mut roots = self.roots.clone();
        roots.sort_by_key(|root| root.moment_id);
        let mut budgets = self.resource_budgets.clone();
        budgets.sort_by_key(|budget| budget.dimension_id);
        self.roots = roots;
        self.resource_budgets = budgets;
        self.operation_schema_ids.sort();
        self.campaign_id = crate::identity::derive_id_with(
            crate::identity::IdKind::Campaign,
            LABEL_CAMPAIGN,
            |mut writer| {
                writer = writer.u32(self.schema_version);
                writer = writer.id(self.projection.projection_id);
                writer = writer.id(self.policy_id);
                writer = writer.id(self.guidance_profile_id);
                writer = writer.id(self.entropy_profile_id);
                writer = writer.id(self.budget_profile_id);
                writer = writer.id(self.adapter_id);
                writer = writer.id(self.control_domain_id);
                writer = writer.id(self.bounds.bounds_id);
                writer = super::bounds::write_resources(writer, &self.resource_budgets)?;
                writer = writer.seq_len(crate::identity::usize_to_u64(self.roots.len())?);
                for root in &self.roots {
                    writer = writer.id(root.moment_id);
                }
                writer = super::snapshots::write_ids(writer, &self.operation_schema_ids)?;
                Ok(writer)
            },
        )?;
        Ok(self)
    }

    /// Checks that the admission is already canonical and its `campaign_id` matches its content.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` for an absent or wrong-kind `campaign_id`,
    /// any error of [`CampaignAdmission::derive`], and `MalformedIdentity` when the re-derived
    /// admission differs, including when a collection is not in canonical order.
    pub fn validate(&self) -> crate::error::CampaignResult<()> {
        self.campaign_id
            .require_kind(crate::identity::IdKind::Campaign)?;
        let derived = self.clone().derive()?;
        if &derived != self {
            return Err(crate::error::CampaignError::MalformedIdentity);
        }
        Ok(())
    }

    // r[impl campaign.initial_admission]
    fn validate_without_campaign_id(&self) -> crate::error::CampaignResult<()> {
        if self.schema_version != super::CAMPAIGN_SCHEMA_VERSION {
            return Err(crate::error::CampaignError::UnsupportedVersion);
        }
        self.projection.validate()?;
        self.policy_id
            .require_kind(crate::identity::IdKind::Policy)?;
        self.guidance_profile_id
            .require_kind(crate::identity::IdKind::GuidanceProfile)?;
        self.entropy_profile_id
            .require_kind(crate::identity::IdKind::EntropyProfile)?;
        self.budget_profile_id
            .require_kind(crate::identity::IdKind::BudgetProfile)?;
        self.adapter_id
            .require_kind(crate::identity::IdKind::Adapter)?;
        self.control_domain_id
            .require_kind(crate::identity::IdKind::ControlDomain)?;
        if self.adapter_id != self.projection.adapter_id
            || self.control_domain_id != self.projection.control_domain_id
        {
            return Err(crate::error::CampaignError::CrossedIdentity);
        }
        self.bounds.validate()?;
        super::bounds::check_len_at_least_one(
            self.roots.len(),
            self.bounds.max_roots,
            super::bounds::ExplorationBound::Roots,
            crate::error::CampaignError::EmptyRoots,
        )?;
        let mut root_ids = alloc::vec::Vec::with_capacity(self.roots.len());
        for root in &self.roots {
            root.validate(&self.projection)?;
            root_ids.push(root.moment_id);
        }
        root_ids.sort();
        if !crate::identity::unique_sorted_ids(&root_ids) {
            return Err(crate::error::CampaignError::DuplicateRoot);
        }
        super::bounds::check_len(
            self.resource_budgets.len(),
            self.bounds.max_resource_dimensions,
            super::bounds::ExplorationBound::ResourceDimensions,
        )?;
        let mut budget_ids = alloc::vec::Vec::with_capacity(self.resource_budgets.len());
        for budget in &self.resource_budgets {
            budget.validate()?;
            budget_ids.push(budget.dimension_id);
        }
        budget_ids.sort();
        if !crate::identity::unique_sorted_ids(&budget_ids) {
            return Err(crate::error::CampaignError::DuplicateIdentity);
        }
        self.validate_operation_schemas()
    }

    fn validate_operation_schemas(&self) -> crate::error::CampaignResult<()> {
        super::bounds::check_len_at_least_one(
            self.operation_schema_ids.len(),
            self.bounds.max_operation_schemas,
            super::bounds::ExplorationBound::OperationSchemas,
            crate::error::CampaignError::UnsupportedSchema,
        )?;
        for schema_id in &self.operation_schema_ids {
            schema_id.require_kind(crate::identity::IdKind::OperationSchema)?;
        }
        let sorted = crate::identity::sorted_copy(&self.operation_schema_ids);
        if !crate::identity::unique_sorted_ids(&sorted) {
            return Err(crate::error::CampaignError::DuplicateIdentity);
        }
        debug_assert!(!sorted.is_empty());
        Ok(())
    }

    /// Returns true when the campaign admitted the operation schema.
    ///
    /// Binary-searches the canonical (sorted) schema order that `derive` produces and every
    /// current frontier state carries, in logarithmic time.
    #[must_use]
    pub fn supports_operation_schema(&self, schema_id: crate::identity::Id) -> bool {
        self.operation_schema_ids.binary_search(&schema_id).is_ok()
    }
}

/// Derives the `CampaignAdmitted` control event identity from the campaign, projection, and
/// bounds identities; the admission event has no prior state.
///
/// # Errors
///
/// Returns `MissingIdentity` or `CrossedIdentity` when `campaign_id` is absent or of the wrong kind.
pub fn derive_campaign_event_id(
    admission: &CampaignAdmission,
) -> crate::error::CampaignResult<crate::identity::Id> {
    super::events::derive_event_id(
        &super::events::ControlEventKind::CampaignAdmitted,
        admission.campaign_id,
        crate::identity::Id::absent(),
        &[
            admission.projection.projection_id,
            admission.bounds.bounds_id,
        ],
    )
}
