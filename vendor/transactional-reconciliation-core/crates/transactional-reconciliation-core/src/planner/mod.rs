//! Immutable plan values and freshness checks.

mod construct;

pub use construct::build_plan;

const OPERATION_DOMAIN: &[u8] = b"onix.transactional-reconciliation.operation.v1";
const PREREQUISITE_PART_COUNT: usize = 2;

/// One explicit prerequisite fact.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Prerequisite {
    identity: crate::name::Identity,
    observed_state: crate::name::Identity,
}

impl Prerequisite {
    /// Create a prerequisite from its identity and observed state.
    #[must_use]
    pub const fn new(
        identity: crate::name::Identity,
        observed_state: crate::name::Identity,
    ) -> Self {
        Self {
            identity,
            observed_state,
        }
    }

    fn frame_parts(&self) -> [&[u8]; PREREQUISITE_PART_COUNT] {
        [self.identity.as_bytes(), self.observed_state.as_bytes()]
    }
}

/// Product-neutral inputs for one logical operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OperationDraft {
    subject: crate::name::Identity,
    input: crate::name::Identity,
    generation: crate::name::Generation,
    effect_scope: crate::name::Identity,
}

impl OperationDraft {
    /// Create one operation draft from explicit product identities.
    #[must_use]
    pub const fn new(
        subject: crate::name::Identity,
        input: crate::name::Identity,
        generation: crate::name::Generation,
        effect_scope: crate::name::Identity,
    ) -> Self {
        Self {
            subject,
            input,
            generation,
            effect_scope,
        }
    }

    fn normalize(
        self,
        deriver: &impl crate::name::Blake3IdentityDeriver,
    ) -> Result<Operation, crate::issue::CoreError> {
        let generation = self.generation.bytes();
        let idempotency_identity = crate::name::Identity::derive(
            deriver,
            OPERATION_DOMAIN,
            &[
                self.subject.as_bytes(),
                self.input.as_bytes(),
                &generation,
                self.effect_scope.as_bytes(),
            ],
        )?;
        Ok(Operation {
            idempotency_identity,
            subject: self.subject,
            input: self.input,
            generation: self.generation,
            effect_scope: self.effect_scope,
        })
    }
}

/// One normalized logical operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Operation {
    idempotency_identity: crate::name::Identity,
    subject: crate::name::Identity,
    input: crate::name::Identity,
    generation: crate::name::Generation,
    effect_scope: crate::name::Identity,
}

impl Operation {
    /// Return the deterministic identity shared by retries of this operation.
    #[must_use]
    pub const fn idempotency_identity(&self) -> crate::name::Identity {
        self.idempotency_identity
    }

    /// Return the product-owned subject identity.
    #[must_use]
    pub const fn subject(&self) -> crate::name::Identity {
        self.subject
    }

    /// Return the exact operation input identity.
    #[must_use]
    pub const fn input(&self) -> crate::name::Identity {
        self.input
    }

    /// Return the logical operation generation.
    #[must_use]
    pub const fn generation(&self) -> crate::name::Generation {
        self.generation
    }

    /// Return the product-owned effect scope identity.
    #[must_use]
    pub const fn effect_scope(&self) -> crate::name::Identity {
        self.effect_scope
    }
}

/// Explicit inputs for immutable planning.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlanningInput {
    observed_revision: crate::name::Revision,
    desired_state_identity: crate::name::Identity,
    policy_identity: crate::name::Identity,
    prerequisites: alloc::vec::Vec<Prerequisite>,
    operations: alloc::vec::Vec<OperationDraft>,
}

impl PlanningInput {
    /// Create one planning input from caller-owned values.
    #[must_use]
    pub fn new(
        observed_revision: crate::name::Revision,
        desired_state_identity: crate::name::Identity,
        policy_identity: crate::name::Identity,
        prerequisites: alloc::vec::Vec<Prerequisite>,
        operations: alloc::vec::Vec<OperationDraft>,
    ) -> Self {
        Self {
            observed_revision,
            desired_state_identity,
            policy_identity,
            prerequisites,
            operations,
        }
    }
}

/// One normalized immutable reconciliation plan.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImmutablePlan {
    identity: crate::name::Identity,
    observed_revision: crate::name::Revision,
    desired_state_identity: crate::name::Identity,
    policy_identity: crate::name::Identity,
    prerequisites: alloc::vec::Vec<Prerequisite>,
    operations: alloc::vec::Vec<Operation>,
}

impl ImmutablePlan {
    /// Return the canonical plan identity.
    #[must_use]
    pub const fn identity(&self) -> crate::name::Identity {
        self.identity
    }

    /// Return the revision observed during planning.
    #[must_use]
    pub const fn observed_revision(&self) -> crate::name::Revision {
        self.observed_revision
    }

    /// Return normalized operations in canonical identity order.
    #[must_use]
    pub fn operations(&self) -> &[Operation] {
        &self.operations
    }

    pub(crate) fn operation(&self, identity: crate::name::Identity) -> Option<&Operation> {
        self.operations
            .binary_search_by_key(&identity, Operation::idempotency_identity)
            .ok()
            .and_then(|position| self.operations.get(position))
    }
}

/// Current facts supplied before a mutation or effect boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CurrentFacts {
    observed_revision: crate::name::Revision,
    desired_state_identity: crate::name::Identity,
    policy_identity: crate::name::Identity,
    prerequisites: alloc::vec::Vec<Prerequisite>,
}

impl CurrentFacts {
    /// Create current facts from explicit shell observations.
    #[must_use]
    pub fn new(
        observed_revision: crate::name::Revision,
        desired_state_identity: crate::name::Identity,
        policy_identity: crate::name::Identity,
        mut prerequisites: alloc::vec::Vec<Prerequisite>,
    ) -> Self {
        prerequisites.sort_unstable();
        Self {
            observed_revision,
            desired_state_identity,
            policy_identity,
            prerequisites,
        }
    }
}

/// The exact freshness field that changed.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FreshnessError {
    /// The observed control revision changed.
    Revision,
    /// The desired-state identity changed.
    DesiredState,
    /// The policy identity changed.
    Policy,
    /// One or more prerequisite facts changed.
    Prerequisites,
}

/// Compare current facts with every immutable plan precondition.
pub fn check_freshness(plan: &ImmutablePlan, current: &CurrentFacts) -> Result<(), FreshnessError> {
    if current.observed_revision != plan.observed_revision {
        return Err(FreshnessError::Revision);
    }
    if current.desired_state_identity != plan.desired_state_identity {
        return Err(FreshnessError::DesiredState);
    }
    if current.policy_identity != plan.policy_identity {
        return Err(FreshnessError::Policy);
    }
    if current.prerequisites != plan.prerequisites {
        return Err(FreshnessError::Prerequisites);
    }
    Ok(())
}
