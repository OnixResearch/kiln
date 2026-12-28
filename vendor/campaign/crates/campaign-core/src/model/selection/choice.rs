//! Selection modes, admission, and stable identity framing.

const MODE_RANKED: u32 = 1;
const MODE_EXPLORATORY: u32 = 2;
const MODE_EXPLORATORY_LEAST_SELECTED: u32 = 3;
const MODE_REWARD_BANDIT: u32 = 4;

#[derive(Clone, Debug, Eq, PartialEq)]
/// How policy chooses among already eligible candidates.
// r[impl campaign.entropy]
// r[impl campaign.methodology.policy]
// `SelectionMode` is the published Campaign core API name of the selection mode.
pub enum SelectionMode {
    /// Pick the eligible candidate with the highest effective ranks; the request carries no
    /// entropy ticket.
    Ranked,
    /// Pick the top-ranked candidate unless the ticket's explore draw modulo `ENTROPY_SCALE` is
    /// below the threshold; then pick by the index draw over `exploration_order`.
    /// Both modulo reductions have the usual bias for a uniform `u64` draw when the
    /// modulus does not divide the draw range. The order maps positions, not weights.
    Exploratory {
        /// Exploration threshold in parts per million.
        threshold_parts_per_million: u64,
        /// Required explicit entropy source identity.
        entropy_source_id: crate::identity::Id,
        /// Declared rank-dimension indices that order candidates on the explore branch.
        exploration_order: alloc::vec::Vec<u32>,
    },
    /// The same exploit and threshold rules as `Exploratory`, but on the explore branch only
    /// eligible candidates with the minimum prior selection count enter the modulo mapping.
    ExploratoryLeastSelected {
        /// Exploration threshold in parts per million.
        threshold_parts_per_million: u64,
        /// Required explicit entropy source identity.
        entropy_source_id: crate::identity::Id,
        /// Declared rank-dimension indices that order the minimum-count candidates.
        exploration_order: alloc::vec::Vec<u32>,
    },
    /// Deterministic upper-confidence reward mode. Untried candidates come first, then the
    /// integer mean reward plus an exploration bonus. No entropy ticket is used.
    RewardBandit {
        /// Positive bonus coefficient on the same scale as rewards.
        exploration_weight: u16,
    },
}

impl SelectionMode {
    /// Threshold, entropy source, and projection order shared by both exploratory modes.
    pub(crate) fn exploration(&self) -> Option<(u64, crate::identity::Id, &[u32])> {
        match self {
            Self::Ranked | Self::RewardBandit { .. } => None,
            Self::Exploratory {
                threshold_parts_per_million,
                entropy_source_id,
                exploration_order,
            }
            | Self::ExploratoryLeastSelected {
                threshold_parts_per_million,
                entropy_source_id,
                exploration_order,
            } => Some((
                *threshold_parts_per_million,
                *entropy_source_id,
                exploration_order,
            )),
        }
    }
}

pub(super) fn validate_mode(mode: &SelectionMode) -> crate::error::CampaignResult<()> {
    if matches!(
        mode,
        SelectionMode::RewardBandit {
            exploration_weight: 0
        }
    ) {
        return Err(crate::error::CampaignError::InvalidConfig);
    }
    let Some((threshold_parts_per_million, entropy_source_id, exploration_order)) =
        mode.exploration()
    else {
        return Ok(());
    };
    entropy_source_id.require_kind(crate::identity::IdKind::EntropyProfile)?;
    if threshold_parts_per_million > crate::model::ENTROPY_SCALE {
        return Err(crate::error::CampaignError::InvalidConfig);
    }
    if exploration_order.is_empty() {
        return Err(crate::error::CampaignError::InvalidConfig);
    }
    let mut sorted = exploration_order.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.len() != exploration_order.len() {
        return Err(crate::error::CampaignError::InvalidConfig);
    }
    debug_assert!(threshold_parts_per_million <= crate::model::ENTROPY_SCALE);
    debug_assert!(!exploration_order.is_empty());
    Ok(())
}

pub(super) fn write_mode(
    writer: crate::identity::FrameWriter,
    mode: &SelectionMode,
) -> crate::error::CampaignResult<crate::identity::FrameWriter> {
    if let SelectionMode::RewardBandit { exploration_weight } = mode {
        return Ok(writer
            .u32(MODE_REWARD_BANDIT)
            .u32(u32::from(*exploration_weight)));
    }
    let Some((threshold_parts_per_million, entropy_source_id, exploration_order)) =
        mode.exploration()
    else {
        return Ok(writer.u32(MODE_RANKED));
    };
    debug_assert!(threshold_parts_per_million <= crate::model::ENTROPY_SCALE);
    debug_assert!(!exploration_order.is_empty());
    let code = if matches!(mode, SelectionMode::ExploratoryLeastSelected { .. }) {
        MODE_EXPLORATORY_LEAST_SELECTED
    } else {
        MODE_EXPLORATORY
    };
    let mut writer = writer
        .u32(code)
        .u64(threshold_parts_per_million)
        .id(entropy_source_id)
        .seq_len(crate::identity::usize_to_u64(exploration_order.len())?);
    for index in exploration_order {
        writer = writer.u32(*index);
    }
    Ok(writer)
}
