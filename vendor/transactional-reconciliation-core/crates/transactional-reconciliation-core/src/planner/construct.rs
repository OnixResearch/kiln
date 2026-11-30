//! Bounded canonical plan construction.

const PLAN_DOMAIN: &[u8] = b"onix.transactional-reconciliation.plan.v1";
const DUPLICATE_WINDOW_COUNT: usize = 2;
const PLAN_BASE_PART_COUNT: usize = 3;

/// Build one bounded, canonical, BLAKE3-identified plan.
pub fn build_plan(
    deriver: &impl crate::name::Blake3IdentityDeriver,
    limits: crate::bounds::Limits,
    mut input: super::PlanningInput,
) -> Result<super::ImmutablePlan, crate::issue::CoreError> {
    debug_assert!(limits.operation_count() > 0);
    debug_assert!(limits.prerequisite_count() > 0);
    let operation_count = u32::try_from(input.operations.len())
        .map_err(|_| crate::issue::CoreError::OperationLimitExceeded)?;
    let prerequisite_count = u32::try_from(input.prerequisites.len())
        .map_err(|_| crate::issue::CoreError::PrerequisiteLimitExceeded)?;
    if operation_count > limits.operation_count() {
        return Err(crate::issue::CoreError::OperationLimitExceeded);
    }
    if prerequisite_count > limits.prerequisite_count() {
        return Err(crate::issue::CoreError::PrerequisiteLimitExceeded);
    }
    if input.operations.is_empty() {
        return Err(crate::issue::CoreError::EmptyPlan);
    }
    input.prerequisites.sort_unstable();
    let mut operations = input
        .operations
        .iter()
        .copied()
        .map(|operation| operation.normalize(deriver))
        .collect::<Result<alloc::vec::Vec<_>, _>>()?;
    operations.sort_unstable_by_key(super::Operation::idempotency_identity);
    debug_assert!(!operations.is_empty());
    if operations
        .windows(DUPLICATE_WINDOW_COUNT)
        .any(|window| window[0].idempotency_identity == window[1].idempotency_identity)
    {
        return Err(crate::issue::CoreError::DuplicateOperation);
    }
    let identity = derive_identity(deriver, &input, &operations)?;
    debug_assert_eq!(operations.len(), input.operations.len());
    Ok(super::ImmutablePlan {
        identity,
        observed_revision: input.observed_revision,
        desired_state_identity: input.desired_state_identity,
        policy_identity: input.policy_identity,
        prerequisites: input.prerequisites,
        operations,
    })
}

fn derive_identity(
    deriver: &impl crate::name::Blake3IdentityDeriver,
    input: &super::PlanningInput,
    operations: &[super::Operation],
) -> Result<crate::name::Identity, crate::issue::CoreError> {
    let prerequisite_parts = input
        .prerequisites
        .len()
        .checked_mul(super::PREREQUISITE_PART_COUNT)
        .ok_or(crate::issue::CoreError::FramingOverflow)?;
    let total_parts = PLAN_BASE_PART_COUNT
        .checked_add(prerequisite_parts)
        .and_then(|count| count.checked_add(operations.len()))
        .ok_or(crate::issue::CoreError::FramingOverflow)?;
    let revision = input.observed_revision.bytes();
    let mut parts = alloc::vec::Vec::with_capacity(total_parts);
    parts.push(revision.as_slice());
    parts.push(input.desired_state_identity.as_bytes().as_slice());
    parts.push(input.policy_identity.as_bytes().as_slice());
    for prerequisite in &input.prerequisites {
        parts.extend(prerequisite.frame_parts());
    }
    for operation in operations {
        parts.push(operation.idempotency_identity.as_bytes().as_slice());
    }
    debug_assert_eq!(parts.len(), total_parts);
    crate::name::Identity::derive(deriver, PLAN_DOMAIN, &parts)
}
