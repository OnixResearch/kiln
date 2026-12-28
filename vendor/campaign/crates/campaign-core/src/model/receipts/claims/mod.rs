#[derive(Clone, Debug, Eq, PartialEq)]
/// One claim a Campaign receipt explicitly does not make.
// r[impl campaign.receipts.non_claims]
pub enum NonClaim {
    /// The receipt does not claim the search covered every reachable operation or moment.
    ExhaustiveSearch,
    /// The receipt does not claim that any recorded control or history event is true.
    EventTruth,
    /// The receipt does not claim that a selected operation ran or succeeded.
    OperationSuccess,
    /// The receipt does not claim that replaying the recorded history succeeded.
    ReplaySuccess,
    /// The receipt does not claim that a reported finding is correct.
    FindingCorrectness,
    /// The receipt does not claim that any actor was authorized to act.
    Authorization,
    /// The receipt does not claim that any artifact is ready for release.
    ReleaseReadiness,
    /// The receipt does not claim that a pruned candidate or artifact is safe to delete.
    SafeDeletion,
}

impl NonClaim {
    /// Every non-claim in canonical receipt order; every receipt lists exactly these.
    pub const ALL: [Self; NON_CLAIM_COUNT] = [
        Self::ExhaustiveSearch,
        Self::EventTruth,
        Self::OperationSuccess,
        Self::ReplaySuccess,
        Self::FindingCorrectness,
        Self::Authorization,
        Self::ReleaseReadiness,
        Self::SafeDeletion,
    ];

    /// Stable wire code framed into the identity of every receipt that lists the non-claim.
    #[must_use]
    pub const fn code(&self) -> u32 {
        non_claim_code(self)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Campaign MODEL owner: the stable receipt API enumerates independent forbidden claims"
)]
/// Claims a consumer attaches to a receipt, one flag per [`NonClaim`].
///
/// Each `true` flag asserts the matching claim; Campaign makes none of them, so
/// [`ReceiptClaims::validate_no_claims`] (and `validate_receipt`) accept only all-`false` values.
// `ReceiptClaims` is the published Campaign core API name of the consumer claim set.
pub struct ReceiptClaims {
    /// Asserts that the search was exhaustive; must be `false`.
    pub exhaustive_search: bool,
    /// Asserts that the recorded events are true; must be `false`.
    pub event_truth: bool,
    /// Asserts that the selected operation succeeded; must be `false`.
    pub operation_success: bool,
    /// Asserts that replay succeeded; must be `false`.
    pub replay_success: bool,
    /// Asserts that a finding is correct; must be `false`.
    pub finding_correctness: bool,
    /// Asserts that an action was authorized; must be `false`.
    pub authorization: bool,
    /// Asserts release readiness; must be `false`.
    pub release_readiness: bool,
    /// Asserts that deletion is safe; must be `false`.
    pub safe_deletion: bool,
}

impl ReceiptClaims {
    /// Returns the only valid claim set: every flag `false`.
    #[must_use]
    pub fn no_claims() -> Self {
        Self {
            exhaustive_search: false,
            event_truth: false,
            operation_success: false,
            replay_success: false,
            finding_correctness: false,
            authorization: false,
            release_readiness: false,
            safe_deletion: false,
        }
    }

    /// Checks that the consumer asserts none of the claims a Campaign receipt disclaims.
    ///
    /// # Errors
    ///
    /// Returns `InvalidReceiptClaim` when any flag is `true`.
    pub fn validate_no_claims(&self) -> crate::error::CampaignResult<()> {
        let forbidden_claims = [
            self.exhaustive_search,
            self.event_truth,
            self.operation_success,
            self.replay_success,
            self.finding_correctness,
            self.authorization,
            self.release_readiness,
            self.safe_deletion,
        ];
        if forbidden_claims.contains(&true) {
            return Err(crate::error::CampaignError::InvalidReceiptClaim);
        }
        Ok(())
    }
}

/// Number of non-claims every Campaign receipt lists.
pub const NON_CLAIM_COUNT: usize = 8;

const NON_CLAIM_EXHAUSTIVE: u32 = 1;

const NON_CLAIM_EVENT_TRUTH: u32 = 2;

const NON_CLAIM_OPERATION: u32 = 3;

const NON_CLAIM_REPLAY: u32 = 4;

const NON_CLAIM_FINDING: u32 = 5;

const NON_CLAIM_AUTH: u32 = 6;

const NON_CLAIM_RELEASE: u32 = 7;

const NON_CLAIM_SAFE_DELETE: u32 = 8;

pub(super) const fn non_claim_code(non_claim: &NonClaim) -> u32 {
    match non_claim {
        NonClaim::ExhaustiveSearch => NON_CLAIM_EXHAUSTIVE,
        NonClaim::EventTruth => NON_CLAIM_EVENT_TRUTH,
        NonClaim::OperationSuccess => NON_CLAIM_OPERATION,
        NonClaim::ReplaySuccess => NON_CLAIM_REPLAY,
        NonClaim::FindingCorrectness => NON_CLAIM_FINDING,
        NonClaim::Authorization => NON_CLAIM_AUTH,
        NonClaim::ReleaseReadiness => NON_CLAIM_RELEASE,
        NonClaim::SafeDeletion => NON_CLAIM_SAFE_DELETE,
    }
}
