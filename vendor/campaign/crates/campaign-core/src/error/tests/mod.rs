mod advisory;

const CURRENT_STATE: crate::identity::Id = crate::identity::Id {
    kind: crate::identity::IdKind::State,
    digest: [0x01; crate::identity::DIGEST_LENGTH],
};
const PRESENTED_STATE: crate::identity::Id = crate::identity::Id {
    kind: crate::identity::IdKind::State,
    digest: [0xab; crate::identity::DIGEST_LENGTH],
};
const CANDIDATE: crate::identity::Id = crate::identity::Id {
    kind: crate::identity::IdKind::Candidate,
    digest: [0x0f; crate::identity::DIGEST_LENGTH],
};

/// Every refusal with the `Debug` text its unit variant printed before refusals carried context.
const EVERY_REFUSAL: [(super::CampaignError, &str); 56] = [
    (super::CampaignError::MissingIdentity, "MissingIdentity"),
    (super::CampaignError::MalformedIdentity, "MalformedIdentity"),
    (super::CampaignError::CrossedIdentity, "CrossedIdentity"),
    (
        super::CampaignError::UnsupportedVersion,
        "UnsupportedVersion",
    ),
    (super::CampaignError::EmptyRoots, "EmptyRoots"),
    (super::CampaignError::DuplicateRoot, "DuplicateRoot"),
    (super::CampaignError::DuplicateIdentity, "DuplicateIdentity"),
    (
        super::CampaignError::DuplicateControlEvent,
        "DuplicateControlEvent",
    ),
    (super::CampaignError::MissingAdmission, "MissingAdmission"),
    (
        super::CampaignError::MissingCandidate {
            candidate_id: Some(CANDIDATE),
        },
        "MissingCandidate",
    ),
    (
        super::CampaignError::MissingGuidance { candidate_id: None },
        "MissingGuidance",
    ),
    (
        super::CampaignError::MissingSelection { selection_id: None },
        "MissingSelection",
    ),
    (
        super::CampaignError::MissingParentMoment { moment_id: None },
        "MissingParentMoment",
    ),
    (
        super::CampaignError::StaleState {
            current: Some(CURRENT_STATE),
            presented: Some(PRESENTED_STATE),
        },
        "StaleState",
    ),
    (super::CampaignError::StaleGuidance, "StaleGuidance"),
    (super::CampaignError::StaleProjection, "StaleProjection"),
    (super::CampaignError::AmbiguousLineage, "AmbiguousLineage"),
    (
        super::CampaignError::InvalidControlEventOrder,
        "InvalidControlEventOrder",
    ),
    (super::CampaignError::InvalidConfig, "InvalidConfig"),
    (
        super::CampaignError::InvalidCostProfile,
        "InvalidCostProfile",
    ),
    (
        super::CampaignError::InvalidGuidanceShape,
        "InvalidGuidanceShape",
    ),
    (super::CampaignError::InvalidEntropy, "InvalidEntropy"),
    (
        super::CampaignError::InvalidPublication,
        "InvalidPublication",
    ),
    (
        super::CampaignError::InvalidChildReservation,
        "InvalidChildReservation",
    ),
    (
        super::CampaignError::InvalidChildMoment,
        "InvalidChildMoment",
    ),
    (super::CampaignError::InvalidFinding, "InvalidFinding"),
    (super::CampaignError::InvalidPruning, "InvalidPruning"),
    (super::CampaignError::InvalidRetirement, "InvalidRetirement"),
    (super::CampaignError::InvalidStop, "InvalidStop"),
    (super::CampaignError::InvalidCache, "InvalidCache"),
    (
        super::CampaignError::InvalidReceiptClaim,
        "InvalidReceiptClaim",
    ),
    (
        super::CampaignError::InvalidRetryBoundary,
        "InvalidRetryBoundary",
    ),
    (
        super::CampaignError::ReferencePolicySelected,
        "ReferencePolicySelected",
    ),
    (super::CampaignError::RoleCollapse, "RoleCollapse"),
    (
        super::CampaignError::ConflatedEvidenceQuestion,
        "ConflatedEvidenceQuestion",
    ),
    (
        super::CampaignError::NonImprovingRelaxation,
        "NonImprovingRelaxation",
    ),
    (super::CampaignError::ConflictingResult, "ConflictingResult"),
    (super::CampaignError::DuplicateResult, "DuplicateResult"),
    (
        super::CampaignError::DuplicateChildMoment,
        "DuplicateChildMoment",
    ),
    (super::CampaignError::CandidateRetired, "CandidateRetired"),
    (super::CampaignError::CandidatePruned, "CandidatePruned"),
    (
        super::CampaignError::CandidateOverDepth,
        "CandidateOverDepth",
    ),
    (
        super::CampaignError::OutstandingLimitReached,
        "OutstandingLimitReached",
    ),
    (super::CampaignError::BudgetExhausted, "BudgetExhausted"),
    (
        super::CampaignError::ControlEventLimitReached,
        "ControlEventLimitReached",
    ),
    (
        super::CampaignError::BoundExceeded {
            bound: crate::model::ExplorationBound::Findings,
        },
        "BoundExceeded",
    ),
    (
        super::CampaignError::ArithmeticOverflow,
        "ArithmeticOverflow",
    ),
    (super::CampaignError::CampaignStopped, "CampaignStopped"),
    (super::CampaignError::UnchangedState, "UnchangedState"),
    (super::CampaignError::UnsupportedSchema, "UnsupportedSchema"),
    (super::CampaignError::InvalidDepth, "InvalidDepth"),
    (
        super::CampaignError::MissingUncertaintyAcknowledgement,
        "MissingUncertaintyAcknowledgement",
    ),
    (
        super::CampaignError::UndeclaredSchedulingDifference,
        "UndeclaredSchedulingDifference",
    ),
    (
        super::CampaignError::UngrantedAdvice {
            action: crate::advisory::AdvisoryActionKind::Stop,
        },
        "UngrantedAdvice",
    ),
    (
        super::CampaignError::AdviceLimitExceeded {
            action: crate::advisory::AdvisoryActionKind::Guidance,
        },
        "AdviceLimitExceeded",
    ),
    (
        super::CampaignError::UnbriefedCandidate { candidate_id: None },
        "UnbriefedCandidate",
    ),
];

#[test]
// r[verify campaign.errors.stable_names]
fn every_stable_name_equals_the_former_unit_variant_text() {
    for (index, (error, former_debug)) in EVERY_REFUSAL.iter().enumerate() {
        assert_eq!(error.name(), *former_debug);
        assert!(alloc::format!("{error:?}").starts_with(former_debug));
        assert!(
            EVERY_REFUSAL[..index]
                .iter()
                .all(|(_, earlier)| earlier != former_debug)
        );
    }
}

#[test]
// r[verify campaign.errors.standard]
fn display_names_the_refusal_and_its_context() {
    let digest = |byte: &str| byte.repeat(crate::identity::DIGEST_LENGTH);
    assert_eq!(
        alloc::format!(
            "{}",
            super::CampaignError::BoundExceeded {
                bound: crate::model::ExplorationBound::CandidateBatch,
            }
        ),
        "bound exceeded: max_candidate_batch"
    );
    assert_eq!(
        alloc::format!(
            "{}",
            super::CampaignError::StaleState {
                current: Some(CURRENT_STATE),
                presented: Some(PRESENTED_STATE),
            }
        ),
        alloc::format!(
            "stale state: current state State:{}, presented state State:{}",
            digest("01"),
            digest("ab")
        )
    );
    assert_eq!(
        alloc::format!(
            "{}",
            super::CampaignError::MissingCandidate {
                candidate_id: Some(CANDIDATE),
            }
        ),
        alloc::format!("missing candidate: candidate Candidate:{}", digest("0f"))
    );
}

#[test]
// r[verify campaign.errors.standard]
fn display_without_context_is_the_lowercase_name() {
    let stale = super::CampaignError::StaleState {
        current: None,
        presented: None,
    };
    assert_eq!(alloc::format!("{stale}"), "stale state");
    assert_eq!(
        alloc::format!(
            "{}",
            super::CampaignError::MissingSelection { selection_id: None }
        ),
        "missing selection"
    );
    assert_eq!(
        alloc::format!(
            "{}",
            super::CampaignError::MissingUncertaintyAcknowledgement
        ),
        "missing uncertainty acknowledgement"
    );
}

#[test]
// r[verify campaign.errors.standard]
fn converts_into_a_boxed_trait_object_without_a_source() {
    let boxed: alloc::boxed::Box<dyn core::error::Error> =
        alloc::boxed::Box::new(super::CampaignError::BoundExceeded {
            bound: crate::model::ExplorationBound::Selections,
        });
    assert!(boxed.source().is_none());
    assert_eq!(alloc::format!("{boxed}"), "bound exceeded: max_selections");
}

#[test]
// r[verify campaign.errors.context]
fn equal_context_is_equal_and_different_context_is_unequal() {
    let stale = |presented| super::CampaignError::StaleState {
        current: Some(CURRENT_STATE),
        presented,
    };
    assert_eq!(stale(Some(PRESENTED_STATE)), stale(Some(PRESENTED_STATE)));
    assert_ne!(stale(Some(PRESENTED_STATE)), stale(Some(CURRENT_STATE)));
    assert_ne!(stale(Some(PRESENTED_STATE)), stale(None));
    assert_ne!(
        super::CampaignError::BoundExceeded {
            bound: crate::model::ExplorationBound::Findings,
        },
        super::CampaignError::BoundExceeded {
            bound: crate::model::ExplorationBound::ChildMoments,
        }
    );
    assert_eq!(stale(None).name(), stale(Some(PRESENTED_STATE)).name());
}
