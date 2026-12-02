//! Root admission, child attenuation, and full-lineage currentness checks.

/// Current owner facts every lineage check reads. The shell reads them from
/// the attempt owner and the authority state; callers cannot supply a binding
/// in their place.
#[derive(Clone, Copy, Debug)]
pub struct CurrentFacts<'a> {
    /// Host clock, in seconds.
    pub now_s: u64,
    /// Current authority generation.
    pub authority_generation: u64,
    /// Generation of the revocation view the shell read.
    pub revocation_generation: u64,
    /// Revoked proof references in that view.
    pub revoked: &'a alloc::collections::BTreeSet<
        [u8; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES],
    >,
    /// The current attempt lineage.
    pub attempt: &'a super::record::AttemptLineage,
}

/// Facts for admitting a root grant from a standing-policy ceiling.
#[derive(Clone, Copy, Debug)]
pub struct RootFacts<'a> {
    /// Currentness facts.
    pub current: CurrentFacts<'a>,
    /// The #61 reservation the budget owner confirmed for this grant.
    pub budget: Option<&'a super::record::GrantBudget>,
}

/// Facts for deriving a child grant from an admitted parent.
#[derive(Clone, Copy, Debug)]
pub struct DelegationFacts<'a> {
    /// Currentness facts.
    pub current: CurrentFacts<'a>,
    /// Verified subject presenting the parent grant.
    pub delegator: &'a str,
    /// Whether the delegator's verified session holds explicit delegation
    /// permission over the parent's scope.
    pub delegate_permitted: bool,
    /// The parent's ancestors, root first, excluding the parent.
    pub ancestors: &'a [super::record::AttemptAuthorityBinding],
    /// The #61 reservation the budget owner confirmed for this child.
    pub budget: Option<&'a super::record::GrantBudget>,
}

/// Request to bind a standing-policy ceiling to the current attempt.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootGrantRequest {
    /// Admitted standing-policy ceiling.
    pub ceiling: super::cap::AuthorityCeiling,
    /// Standing root policy reference.
    pub root_policy_ref: alloc::string::String,
    /// Holder DID.
    pub holder: alloc::string::String,
    /// Worker incarnation, when one exists.
    pub incarnation: Option<crate::types::ContentId>,
    /// Requested #61 reservation.
    pub budget: super::record::GrantBudget,
}

/// Request to derive one child grant from an admitted parent.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildGrantRequest {
    /// Requested child ceiling. Its generation is the parent's.
    pub terms: super::cap::CeilingTerms,
    /// Child holder DID.
    pub holder: alloc::string::String,
    /// Worker incarnation, when one exists.
    pub incarnation: Option<crate::types::ContentId>,
    /// Requested #61 reservation.
    pub budget: super::record::GrantBudget,
}

// r[impl kiln.attempt.grant_lineage.root]
/// Bind one admitted standing-policy ceiling to the current attempt.
///
/// # Errors
/// Returns [`super::LineageError::Invalid`] for malformed input and
/// [`super::LineageError::Refused`] when the ceiling generation moved
/// (`stale_generation`), the ceiling expired (`outlives_parent`), the ceiling
/// names another project or other work (`foreign_lineage`) or no
/// owner-confirmed reservation matches the request (`budget_unbound`).
pub fn admit_root(
    request: RootGrantRequest,
    facts: &RootFacts<'_>,
) -> core::result::Result<super::record::AdmittedGrant, super::vocab::LineageError> {
    let current = &facts.current;
    request.ceiling.validate()?;
    if request.ceiling.generation != current.authority_generation {
        return Err(super::vocab::LineageRefusal::StaleGeneration.into());
    }
    if current.now_s >= request.ceiling.not_after_s {
        return Err(super::vocab::LineageRefusal::OutlivesParent.into());
    }
    if request.ceiling.project != current.attempt.project
        || request
            .ceiling
            .work
            .as_ref()
            .is_some_and(|work| *work != current.attempt.work)
    {
        return Err(super::vocab::LineageRefusal::ForeignLineage.into());
    }
    if facts.budget != Some(&request.budget) {
        return Err(super::vocab::LineageRefusal::BudgetUnbound.into());
    }
    let attempt = current.attempt;
    Ok(super::shape::GrantFields {
        schema: super::vocab::ATTEMPT_AUTHORITY_BINDING_SCHEMA,
        ceiling: &request.ceiling,
        root_policy_ref: &request.root_policy_ref,
        holder: &request.holder,
        incarnation: request.incarnation.as_ref(),
        campaign_revision: attempt.campaign_revision.as_ref(),
        work: &attempt.work,
        work_version: attempt.work_version,
        attempt: &attempt.attempt,
        fence: attempt.fence,
        budget: &request.budget,
        parent: None,
        depth: 0,
        revocation_generation: current.revocation_generation,
    }
    .admit()?)
}

// r[impl kiln.attempt.grant_lineage.attenuation] r[impl kiln.attempt.grant_lineage.foreign] r[impl kiln.attempt.grant_lineage.budget]
/// Derive one child grant from an admitted parent.
///
/// Checks run in a fixed order, so one request always yields the same
/// refusal: lineage currentness, delegator and delegation permission, role,
/// then audience, resource, operation, lifetime and depth attenuation, and
/// finally the #61 reservation.
///
/// # Errors
/// Returns [`super::LineageError::Invalid`] for malformed input and
/// [`super::LineageError::Refused`] with the first [`super::LineageRefusal`] that applies.
pub fn admit_child(
    parent: &super::record::AttemptAuthorityBinding,
    request: ChildGrantRequest,
    facts: &DelegationFacts<'_>,
) -> core::result::Result<super::record::AdmittedGrant, super::vocab::LineageError> {
    check_current(parent, facts.ancestors, &facts.current)?;
    if parent.holder != facts.delegator {
        return Err(super::vocab::LineageRefusal::ForeignLineage.into());
    }
    if !facts.delegate_permitted || parent.ceiling.max_depth == 0 {
        return Err(super::vocab::LineageRefusal::DelegationNotPermitted.into());
    }
    let ceiling = super::cap::AuthorityCeiling::new(parent.ceiling.generation, request.terms)?;
    if !role_derives(&parent.ceiling, &ceiling) {
        return Err(super::vocab::LineageRefusal::RoleEscalation.into());
    }
    if ceiling
        .work
        .as_ref()
        .is_some_and(|work| *work != parent.work)
    {
        return Err(super::vocab::LineageRefusal::ForeignLineage.into());
    }
    if let Some(refusal) = parent.ceiling.attenuation(&ceiling) {
        return Err(refusal.into());
    }
    if facts.current.now_s >= ceiling.not_after_s {
        return Err(crate::types::Diagnostic::new(
            "authority_grant_expired",
            "request.terms.not_after_s",
            "a child grant must be valid now",
        )
        .into());
    }
    if facts.budget != Some(&request.budget) || !budget_derives(&parent.budget, &request.budget) {
        return Err(super::vocab::LineageRefusal::BudgetUnbound.into());
    }
    let depth = parent
        .depth
        .checked_add(1)
        .ok_or(super::vocab::LineageRefusal::DepthExceeded)?;
    Ok(super::shape::GrantFields {
        schema: super::vocab::ATTEMPT_AUTHORITY_BINDING_SCHEMA,
        ceiling: &ceiling,
        root_policy_ref: &parent.root_policy_ref,
        holder: &request.holder,
        incarnation: request.incarnation.as_ref(),
        campaign_revision: parent.campaign_revision.as_ref(),
        work: &parent.work,
        work_version: parent.work_version,
        attempt: &parent.attempt,
        fence: parent.fence,
        budget: &request.budget,
        parent: Some(&parent.identity),
        depth,
        revocation_generation: facts.current.revocation_generation,
    }
    .admit()?)
}

// r[impl kiln.attempt.grant_lineage.currentness]
/// Check that `binding` and every ancestor are still current.
///
/// `ancestors` lists the binding's ancestors root first, excluding the binding.
/// Every link must recompute, link to its predecessor by identity, depth and
/// root policy, be covered by the predecessor's ceiling, hold exactly one role
/// its predecessor holds, and charge the predecessor's account or one
/// transferred from it. A revoked or expired ancestor invalidates every
/// descendant.
///
/// # Errors
/// Returns `foreign_lineage` for a forged, broken or wider chain or another
/// project, work or attempt, `stale_generation` for a moved authority
/// generation, an older revocation view, a revoked lineage grant or a replaced
/// fence, `outlives_parent` for an expired lineage grant, and `depth_exceeded`
/// for a chain over the bound.
pub fn check_current(
    binding: &super::record::AttemptAuthorityBinding,
    ancestors: &[super::record::AttemptAuthorityBinding],
    facts: &CurrentFacts<'_>,
) -> core::result::Result<(), super::vocab::LineageRefusal> {
    if ancestors.len() >= super::vocab::MAX_GRANT_LINEAGE {
        return Err(super::vocab::LineageRefusal::DepthExceeded);
    }
    let mut previous: Option<&super::record::AttemptAuthorityBinding> = None;
    for link in ancestors.iter().chain(core::iter::once(binding)) {
        if link.validate().is_err() {
            return Err(super::vocab::LineageRefusal::ForeignLineage);
        }
        let is_linked = match previous {
            None => link.parent.is_none(),
            Some(parent) => {
                link.parent.as_ref() == Some(&parent.identity)
                    && Some(link.depth) == parent.depth.checked_add(1)
                    && link.root_policy_ref == parent.root_policy_ref
                    && parent.ceiling.covers(&link.ceiling)
                    && role_derives(&parent.ceiling, &link.ceiling)
                    && budget_derives(&parent.budget, &link.budget)
            }
        };
        if !is_linked {
            return Err(super::vocab::LineageRefusal::ForeignLineage);
        }
        if let Some(refusal) = link.lineage_refusal(facts.attempt) {
            return Err(refusal);
        }
        if link.ceiling.generation != facts.authority_generation
            || link.revocation_generation > facts.revocation_generation
            || facts.revoked.contains(&link.grant_ref)
        {
            return Err(super::vocab::LineageRefusal::StaleGeneration);
        }
        if facts.now_s >= link.ceiling.not_after_s {
            return Err(super::vocab::LineageRefusal::OutlivesParent);
        }
        previous = Some(link);
    }
    Ok(())
}

/// Whether `child` holds exactly one role, and one that `parent` holds.
fn role_derives(
    parent: &super::cap::AuthorityCeiling,
    child: &super::cap::AuthorityCeiling,
) -> bool {
    let child_roles = super::vocab::role_bits(&child.operations);
    child_roles.count_ones() == 1 && child_roles & super::vocab::role_bits(&parent.operations) != 0
}

/// Whether `child` shares the parent's account or charges a disjoint account
/// transferred from it.
fn budget_derives(parent: &super::record::GrantBudget, child: &super::record::GrantBudget) -> bool {
    child == parent
        || (child.parent_budget_identity == parent.account && child.account != parent.account)
}
