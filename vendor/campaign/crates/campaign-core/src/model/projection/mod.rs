const LABEL_PROJECTION: &[u8] = b"projection-binding";

#[derive(Clone, Debug, Eq, PartialEq)]
/// Caller-supplied binding of the exact Choregraph control-history projection a decision uses.
///
/// The core cannot observe Choregraph, so it trusts this binding; the history adapter checks it.
// r[impl campaign.history_projection]
// `ProjectionBinding` is the published Campaign core API name of the projection binding.
pub struct ProjectionBinding {
    /// Content identity derived by [`ProjectionBinding::derive`] over every other field.
    pub projection_id: crate::identity::Id,
    /// Choregraph graph that holds the control history.
    pub graph_id: crate::identity::Id,
    /// Identity of the exact control-branch value (name, head, and generation).
    pub control_branch_id: crate::identity::Id,
    /// Stable identity of the control-branch name: equal for every value of one named branch,
    /// so a projection can be tied to the admission's branch across fast-forward advances.
    pub control_branch_name_id: crate::identity::Id,
    /// Control-branch generation the projection was read at; publication fences on it.
    pub generation: u64,
    /// Selected head of the control branch at `generation`.
    pub head_id: crate::identity::Id,
    /// Version of the Campaign projection schema used to read the history.
    pub projection_schema_id: crate::identity::Id,
    /// History adapter that produced the projection.
    pub adapter_id: crate::identity::Id,
    /// Control-history domain the campaign's control events belong to.
    pub control_domain_id: crate::identity::Id,
}

impl ProjectionBinding {
    /// Checks every component identity's kind and fills in the derived `projection_id`.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` when a graph, control-branch,
    /// control-branch-name, head, projection-schema, adapter, or control-domain identity is absent
    /// or of the wrong kind.
    pub fn derive(mut self) -> crate::error::CampaignResult<Self> {
        self.validate_kinds_without_projection()?;
        self.projection_id = crate::identity::derive_id_with(
            crate::identity::IdKind::Projection,
            LABEL_PROJECTION,
            |mut writer| {
                writer = writer.id(self.graph_id);
                writer = writer.id(self.control_branch_id);
                writer = writer.id(self.control_branch_name_id);
                writer = writer.u64(self.generation);
                writer = writer.id(self.head_id);
                writer = writer.id(self.projection_schema_id);
                writer = writer.id(self.adapter_id);
                writer = writer.id(self.control_domain_id);
                Ok(writer)
            },
        )?;
        Ok(self)
    }

    /// Checks that the binding is well-formed and its `projection_id` matches its content.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` for an absent or wrong-kind identity, and
    /// `StaleProjection` when `projection_id` differs from the re-derived identity.
    pub fn validate(&self) -> crate::error::CampaignResult<()> {
        self.projection_id
            .require_kind(crate::identity::IdKind::Projection)?;
        let derived = self.clone().derive()?;
        if derived.projection_id != self.projection_id {
            return Err(crate::error::CampaignError::StaleProjection);
        }
        Ok(())
    }

    fn validate_kinds_without_projection(&self) -> crate::error::CampaignResult<()> {
        self.graph_id.require_kind(crate::identity::IdKind::Graph)?;
        self.control_branch_id
            .require_kind(crate::identity::IdKind::ControlBranch)?;
        self.control_branch_name_id
            .require_kind(crate::identity::IdKind::ControlBranch)?;
        self.head_id.require_kind(crate::identity::IdKind::Head)?;
        self.projection_schema_id
            .require_kind(crate::identity::IdKind::Projection)?;
        self.adapter_id
            .require_kind(crate::identity::IdKind::Adapter)?;
        self.control_domain_id
            .require_kind(crate::identity::IdKind::ControlDomain)?;
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// One root moment the campaign admits; the frontier starts from these.
// r[impl campaign.initial_admission]
pub struct RootMoment {
    /// Root moment identity; unique within one admission.
    pub moment_id: crate::identity::Id,
    /// Projection the root was read from; must equal the admission's projection binding.
    pub projection_id: crate::identity::Id,
    /// Adapter that supplied the root; must equal the projection binding's adapter.
    pub adapter_id: crate::identity::Id,
}

impl RootMoment {
    /// Checks the root's identity kinds and that it belongs to `projection`.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` for an absent or wrong-kind identity, and
    /// `CrossedIdentity` when the projection or adapter differs from `projection`.
    pub fn validate(&self, projection: &ProjectionBinding) -> crate::error::CampaignResult<()> {
        self.moment_id
            .require_kind(crate::identity::IdKind::RootMoment)?;
        self.projection_id
            .require_kind(crate::identity::IdKind::Projection)?;
        self.adapter_id
            .require_kind(crate::identity::IdKind::Adapter)?;
        if self.projection_id != projection.projection_id
            || self.adapter_id != projection.adapter_id
        {
            return Err(crate::error::CampaignError::CrossedIdentity);
        }
        Ok(())
    }
}
