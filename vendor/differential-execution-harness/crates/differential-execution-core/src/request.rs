//! Complete differential-case admission and identity.

// r[impl onix.differential_harness.case_identity]
const CASE_IDENTITY_DOMAIN: &[u8] = b"differential-execution.case.v1";

/// Every identity-bound execution condition.
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub struct CaseProfiles {
    /// Canonical program or artifact identity.
    pub program: crate::digest::Identity,
    /// Canonical argument schema and value identity.
    pub arguments: crate::digest::Identity,
    /// Initial state identity.
    pub initial_state: crate::digest::Identity,
    /// Allowed effect profile identity.
    pub effects: crate::digest::Identity,
    /// Backend cohort profile identity.
    pub backend_cohort: crate::digest::Identity,
    /// Runtime cohort profile identity.
    pub runtime_cohort: crate::digest::Identity,
    /// Resource profile identity.
    pub resources: crate::digest::Identity,
    /// Adapter contract profile identity.
    pub adapter_contract: crate::digest::Identity,
    /// Normalization profile identity.
    pub normalization: crate::digest::Identity,
}

impl CaseProfiles {
    fn identity(self) -> Result<crate::digest::Identity, crate::digest::IdentityError> {
        crate::digest::Identity::derive(
            CASE_IDENTITY_DOMAIN,
            &[
                self.program.as_bytes(),
                self.arguments.as_bytes(),
                self.initial_state.as_bytes(),
                self.effects.as_bytes(),
                self.backend_cohort.as_bytes(),
                self.runtime_cohort.as_bytes(),
                self.resources.as_bytes(),
                self.adapter_contract.as_bytes(),
                self.normalization.as_bytes(),
            ],
        )
    }
}

/// A possibly incomplete case received at the admission boundary.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CaseDraft {
    /// Canonical program or artifact identity.
    pub program: Option<crate::digest::Identity>,
    /// Canonical argument schema and value identity.
    pub arguments: Option<crate::digest::Identity>,
    /// Initial state identity.
    pub initial_state: Option<crate::digest::Identity>,
    /// Allowed effect profile identity.
    pub effects: Option<crate::digest::Identity>,
    /// Backend cohort profile identity.
    pub backend_cohort: Option<crate::digest::Identity>,
    /// Runtime cohort profile identity.
    pub runtime_cohort: Option<crate::digest::Identity>,
    /// Resource profile identity.
    pub resources: Option<crate::digest::Identity>,
    /// Adapter contract profile identity.
    pub adapter_contract: Option<crate::digest::Identity>,
    /// Normalization profile identity.
    pub normalization: Option<crate::digest::Identity>,
}

/// One admitted complete differential case.
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub struct ExecutionCase {
    identity: crate::digest::Identity,
    profiles: CaseProfiles,
}

impl ExecutionCase {
    /// Returns the derived identity of all bound conditions.
    #[must_use]
    pub const fn identity(&self) -> crate::digest::Identity {
        self.identity
    }

    /// Returns every admitted execution profile.
    #[must_use]
    pub const fn profiles(&self) -> CaseProfiles {
        self.profiles
    }
}

/// A required case condition.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaseCondition {
    /// Program or artifact identity.
    Program,
    /// Argument schema and value identity.
    Arguments,
    /// Initial state identity.
    InitialState,
    /// Effect profile identity.
    Effects,
    /// Backend cohort identity.
    BackendCohort,
    /// Runtime cohort identity.
    RuntimeCohort,
    /// Resource profile identity.
    Resources,
    /// Adapter contract identity.
    AdapterContract,
    /// Normalization profile identity.
    Normalization,
}

/// Case admission failure.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaseAdmissionError {
    /// One required condition is absent.
    Missing(CaseCondition),
    /// Identity framing failed.
    Identity(crate::digest::IdentityError),
}

/// Admits a complete case and derives its identity.
pub fn admit_case(draft: CaseDraft) -> Result<ExecutionCase, CaseAdmissionError> {
    let profiles = CaseProfiles {
        program: required(draft.program, CaseCondition::Program)?,
        arguments: required(draft.arguments, CaseCondition::Arguments)?,
        initial_state: required(draft.initial_state, CaseCondition::InitialState)?,
        effects: required(draft.effects, CaseCondition::Effects)?,
        backend_cohort: required(draft.backend_cohort, CaseCondition::BackendCohort)?,
        runtime_cohort: required(draft.runtime_cohort, CaseCondition::RuntimeCohort)?,
        resources: required(draft.resources, CaseCondition::Resources)?,
        adapter_contract: required(draft.adapter_contract, CaseCondition::AdapterContract)?,
        normalization: required(draft.normalization, CaseCondition::Normalization)?,
    };
    let identity = profiles.identity().map_err(CaseAdmissionError::Identity)?;
    debug_assert_eq!(profiles.identity(), Ok(identity));
    Ok(ExecutionCase { identity, profiles })
}

const fn required(
    value: Option<crate::digest::Identity>,
    condition: CaseCondition,
) -> Result<crate::digest::Identity, CaseAdmissionError> {
    match value {
        Some(identity) => Ok(identity),
        None => Err(CaseAdmissionError::Missing(condition)),
    }
}
