//! Shared test fixtures for attempt grant lineage tests.

use alloc::string::ToString;

pub(super) const NOW: u64 = 1_000;
pub(super) const ROOT_NOT_AFTER: u64 = 10_000;
pub(super) const CHILD_NOT_AFTER: u64 = 5_000;
pub(super) const GENERATION: u64 = 3;
pub(super) const REVOCATION: u64 = 5;
pub(super) const ROOT_DEPTH: u8 = 2;
pub(super) const AUDIENCE: &str = "did:web:kiln.example";
pub(super) const POLICY: &str = "policy:kiln-default";
pub(super) const COORDINATOR: &str = "did:key:coordinator";
pub(super) const WORKER: &str = "did:key:worker";
pub(super) const HELPER: &str = "did:key:helper";
pub(super) const SOURCE_VIEW: &str = "source-view";
pub(super) const CAIRN_CONTEXT: &str = "cairn-context";
pub(super) const CODING: [kiln_ci_core::authority_types::ProtectedOperation; 3] = [
    kiln_ci_core::authority_types::ProtectedOperation::ClaimRenew,
    kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
    kiln_ci_core::authority_types::ProtectedOperation::CandidateSubmit,
];

pub(super) fn id(character: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn proof_ref(byte: u8) -> [u8; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES] {
    [byte; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES]
}

pub(super) fn operations(
    list: &[kiln_ci_core::authority_types::ProtectedOperation],
) -> alloc::collections::BTreeSet<kiln_ci_core::authority_types::ProtectedOperation> {
    list.iter().copied().collect()
}

pub(super) fn routes(list: &[&str]) -> alloc::collections::BTreeSet<alloc::string::String> {
    list.iter().map(|route| (*route).to_string()).collect()
}

pub(super) fn lineage() -> crate::guard::leases::AttemptLineage {
    crate::guard::leases::AttemptLineage {
        campaign_revision: Some(id('c')),
        project: "kiln".to_string(),
        work: id('1'),
        work_version: 2,
        attempt: id('a'),
        fence: 7,
    }
}

pub(super) fn root_budget() -> crate::guard::leases::GrantBudget {
    crate::guard::leases::GrantBudget {
        parent_budget_identity: id('b'),
        account: id('d'),
    }
}

pub(super) fn disjoint_budget() -> crate::guard::leases::GrantBudget {
    crate::guard::leases::GrantBudget {
        parent_budget_identity: id('d'),
        account: id('e'),
    }
}

/// Owner facts the shell would read: clock, generations, revocation view and
/// the current attempt.
pub(super) struct World {
    pub(super) now_s: u64,
    pub(super) authority_generation: u64,
    pub(super) revocation_generation: u64,
    pub(super) revoked:
        alloc::collections::BTreeSet<[u8; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES]>,
    pub(super) attempt: crate::guard::leases::AttemptLineage,
}

impl World {
    pub(super) fn new() -> Self {
        Self {
            now_s: NOW,
            authority_generation: GENERATION,
            revocation_generation: REVOCATION,
            revoked: alloc::collections::BTreeSet::new(),
            attempt: lineage(),
        }
    }

    pub(super) fn current(&self) -> crate::guard::leases::CurrentFacts<'_> {
        crate::guard::leases::CurrentFacts {
            now_s: self.now_s,
            authority_generation: self.authority_generation,
            revocation_generation: self.revocation_generation,
            revoked: &self.revoked,
            attempt: &self.attempt,
        }
    }
}

pub(super) fn root_terms(
    operations: alloc::collections::BTreeSet<kiln_ci_core::authority_types::ProtectedOperation>,
) -> crate::guard::leases::CeilingTerms {
    crate::guard::leases::CeilingTerms {
        audience: AUDIENCE.to_string(),
        project: "kiln".to_string(),
        work: Some(id('1')),
        operations,
        not_after_s: ROOT_NOT_AFTER,
        max_depth: ROOT_DEPTH,
        disclosure_routes: routes(&[SOURCE_VIEW, CAIRN_CONTEXT]),
    }
}

pub(super) fn root_request(
    operations: alloc::collections::BTreeSet<kiln_ci_core::authority_types::ProtectedOperation>,
) -> crate::guard::leases::RootGrantRequest {
    root_request_from(root_terms(operations))
}

pub(super) fn root_request_from(
    terms: crate::guard::leases::CeilingTerms,
) -> crate::guard::leases::RootGrantRequest {
    crate::guard::leases::RootGrantRequest {
        ceiling: crate::guard::leases::AuthorityCeiling::new(GENERATION, terms)
            .unwrap_or_else(|_| unreachable!()),
        root_policy_ref: POLICY.to_string(),
        holder: COORDINATOR.to_string(),
        incarnation: None,
        budget: root_budget(),
    }
}

pub(super) fn root_with(
    operations: alloc::collections::BTreeSet<kiln_ci_core::authority_types::ProtectedOperation>,
) -> crate::guard::leases::AttemptAuthorityBinding {
    root_from(root_terms(operations))
}

pub(super) fn root_from(
    terms: crate::guard::leases::CeilingTerms,
) -> crate::guard::leases::AttemptAuthorityBinding {
    let world = World::new();
    let budget = root_budget();
    crate::guard::leases::admit_root(
        root_request_from(terms),
        &crate::guard::leases::RootFacts {
            current: world.current(),
            budget: Some(&budget),
        },
    )
    .ok()
    .and_then(|grant| grant.issue(proof_ref(1)).ok())
    .unwrap_or_else(|| unreachable!())
}

pub(super) fn root() -> crate::guard::leases::AttemptAuthorityBinding {
    root_with(
        kiln_ci_core::authority_types::ProtectedOperation::ALL
            .into_iter()
            .collect(),
    )
}

pub(super) fn child_request() -> crate::guard::leases::ChildGrantRequest {
    crate::guard::leases::ChildGrantRequest {
        terms: crate::guard::leases::CeilingTerms {
            audience: AUDIENCE.to_string(),
            project: "kiln".to_string(),
            work: Some(id('1')),
            operations: operations(&CODING),
            not_after_s: CHILD_NOT_AFTER,
            max_depth: 1,
            disclosure_routes: routes(&[SOURCE_VIEW]),
        },
        holder: WORKER.to_string(),
        incarnation: Some(id('9')),
        budget: disjoint_budget(),
    }
}

/// One delegation attempt with every fact explicit, so each negative case
/// changes exactly one input of an otherwise admitted request.
pub(super) struct Case {
    pub(super) parent: crate::guard::leases::AttemptAuthorityBinding,
    pub(super) ancestors: alloc::vec::Vec<crate::guard::leases::AttemptAuthorityBinding>,
    pub(super) request: crate::guard::leases::ChildGrantRequest,
    pub(super) delegator: alloc::string::String,
    pub(super) delegate_permitted: bool,
    pub(super) budget: Option<crate::guard::leases::GrantBudget>,
    pub(super) world: World,
}

impl Case {
    pub(super) fn from_root() -> Self {
        Self {
            parent: root(),
            ancestors: alloc::vec::Vec::new(),
            request: child_request(),
            delegator: COORDINATOR.to_string(),
            delegate_permitted: true,
            budget: Some(disjoint_budget()),
            world: World::new(),
        }
    }

    /// Delegate from the worker's coding child to a helper, sharing its account.
    pub(super) fn from_child() -> Self {
        let root = root();
        let child = issue(&Self::from_root(), 2);
        let mut request = child_request();
        request.holder = HELPER.to_string();
        request.terms.operations =
            operations(&[kiln_ci_core::authority_types::ProtectedOperation::Dispatch]);
        request.terms.max_depth = 0;
        request.terms.not_after_s = CHILD_NOT_AFTER - 1;
        request.budget = disjoint_budget();
        Self {
            parent: child,
            ancestors: alloc::vec![root],
            request,
            delegator: WORKER.to_string(),
            delegate_permitted: true,
            budget: Some(disjoint_budget()),
            world: World::new(),
        }
    }

    pub(super) fn run(
        &self,
    ) -> core::result::Result<crate::guard::leases::AdmittedGrant, crate::guard::leases::LineageError>
    {
        crate::guard::leases::admit_child(
            &self.parent,
            self.request.clone(),
            &crate::guard::leases::DelegationFacts {
                current: self.world.current(),
                delegator: &self.delegator,
                delegate_permitted: self.delegate_permitted,
                ancestors: &self.ancestors,
                budget: self.budget.as_ref(),
            },
        )
    }
}

pub(super) fn issue(case: &Case, byte: u8) -> crate::guard::leases::AttemptAuthorityBinding {
    case.run()
        .ok()
        .and_then(|grant| grant.issue(proof_ref(byte)).ok())
        .unwrap_or_else(|| unreachable!())
}

pub(super) fn refusal(
    result: core::result::Result<
        crate::guard::leases::AdmittedGrant,
        crate::guard::leases::LineageError,
    >,
) -> Option<crate::guard::leases::LineageRefusal> {
    match result {
        Err(crate::guard::leases::LineageError::Refused(refusal)) => Some(refusal),
        Ok(_) | Err(crate::guard::leases::LineageError::Invalid(_)) => None,
    }
}
