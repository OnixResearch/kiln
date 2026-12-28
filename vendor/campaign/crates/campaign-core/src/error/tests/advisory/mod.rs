#[test]
// r[verify campaign.advisory.review.refusals]
fn refusals_name_their_action_or_candidate() {
    let digest = |byte: &str| byte.repeat(crate::identity::DIGEST_LENGTH);
    assert_eq!(
        alloc::format!(
            "{}",
            crate::error::CampaignError::UngrantedAdvice {
                action: crate::advisory::AdvisoryActionKind::Stop,
            }
        ),
        "ungranted advice: stop"
    );
    assert_eq!(
        alloc::format!(
            "{}",
            crate::error::CampaignError::AdviceLimitExceeded {
                action: crate::advisory::AdvisoryActionKind::CandidateBatch,
            }
        ),
        "advice limit exceeded: candidate_batch"
    );
    assert_eq!(
        alloc::format!(
            "{}",
            crate::error::CampaignError::UnbriefedCandidate {
                candidate_id: Some(super::CANDIDATE),
            }
        ),
        alloc::format!("unbriefed candidate: candidate Candidate:{}", digest("0f"))
    );
    assert_eq!(
        alloc::format!(
            "{}",
            crate::error::CampaignError::UnbriefedCandidate { candidate_id: None }
        ),
        "unbriefed candidate"
    );
    assert_ne!(
        crate::error::CampaignError::AdviceLimitExceeded {
            action: crate::advisory::AdvisoryActionKind::Guidance,
        },
        crate::error::CampaignError::AdviceLimitExceeded {
            action: crate::advisory::AdvisoryActionKind::Revision,
        }
    );
}
