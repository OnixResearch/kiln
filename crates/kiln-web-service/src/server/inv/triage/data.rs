//! Domain models and bounded constants for the unified attention projection.

pub(super) const ATTENTION_SCHEMA: &str = "kiln.implementation-attention.v1";
pub(super) const MAX_ATTENTION_ITEMS: usize = 200;
pub(super) const MAX_ATTENTION_SCAN: usize = 4_096;
pub(super) const MAX_KNOWN_REPOSITORIES: usize = 4_096;
pub(super) const MAX_PLAN_STEPS_PREVIEW: usize = 64;
pub(super) const CLAIM_EXPIRING_WINDOW_MS: u64 = 15 * 60_000;
pub(super) const CLAIM_CRITICAL_WINDOW_MS: u64 = 5 * 60_000;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize)]
pub(crate) enum AttentionKind {
    UntrustedRunApproval,
    FleetSessionDecision,
    CampaignDecision,
    PlanReviewGate,
    UnknownTerminationOrDispatch,
    ExpiringOrConflictClaim,
}

impl AttentionKind {
    pub(super) const fn rank(self) -> u8 {
        match self {
            Self::UnknownTerminationOrDispatch => 0,
            Self::UntrustedRunApproval => 1,
            Self::FleetSessionDecision => 2,
            Self::CampaignDecision => 3,
            Self::PlanReviewGate => 4,
            Self::ExpiringOrConflictClaim => 5,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AttentionSeverity {
    Critical,
    High,
    Medium,
}

impl AttentionSeverity {
    pub(super) const fn rank(self) -> u8 {
        match self {
            Self::Critical => 0,
            Self::High => 1,
            Self::Medium => 2,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(crate) struct AttentionTarget {
    pub(crate) run_id: Option<String>,
    pub(crate) campaign_id: Option<String>,
    pub(crate) cairn_change: Option<String>,
    pub(crate) work_id: Option<String>,
    pub(crate) attempt_id: Option<String>,
    pub(crate) fence: Option<u64>,
    pub(crate) claim_id: Option<String>,
    pub(crate) decision_id: Option<String>,
    pub(crate) plan_id: Option<String>,
    pub(crate) machine: Option<String>,
    pub(crate) scope: Option<String>,
    pub(crate) source_commit: Option<String>,
}

impl AttentionTarget {
    pub(super) const fn empty() -> Self {
        Self {
            run_id: None,
            campaign_id: None,
            cairn_change: None,
            work_id: None,
            attempt_id: None,
            fence: None,
            claim_id: None,
            decision_id: None,
            plan_id: None,
            machine: None,
            scope: None,
            source_commit: None,
        }
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct UnifiedAttentionItem {
    pub(crate) id: String,
    pub(crate) kind: AttentionKind,
    pub(crate) severity: AttentionSeverity,
    pub(crate) title: String,
    pub(crate) target: AttentionTarget,
    pub(crate) context_preview: serde_json::Value,
    pub(crate) age_ms: Option<u64>,
    pub(crate) ttl_remaining_ms: Option<u64>,
    pub(crate) allowed_actions: Vec<&'static str>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(crate) struct SourceHealth {
    #[serde(rename = "configured")]
    pub(crate) is_configured: bool,
    #[serde(rename = "available")]
    pub(crate) is_available: bool,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(crate) struct AttentionSources {
    pub(crate) ci_engine: SourceHealth,
    pub(crate) implementation_work: SourceHealth,
    pub(crate) fleet: SourceHealth,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(crate) struct AttentionCounts {
    #[serde(rename = "UntrustedRunApproval")]
    pub(crate) untrusted_run_approval: usize,
    #[serde(rename = "FleetSessionDecision")]
    pub(crate) fleet_session_decision: usize,
    #[serde(rename = "CampaignDecision")]
    pub(crate) campaign_decision: usize,
    #[serde(rename = "PlanReviewGate")]
    pub(crate) plan_review_gate: usize,
    #[serde(rename = "UnknownTerminationOrDispatch")]
    pub(crate) unknown_termination_or_dispatch: usize,
    #[serde(rename = "ExpiringOrConflictClaim")]
    pub(crate) expiring_or_conflict_claim: usize,
}

impl AttentionCounts {
    pub(super) const fn empty() -> Self {
        Self {
            untrusted_run_approval: 0,
            fleet_session_decision: 0,
            campaign_decision: 0,
            plan_review_gate: 0,
            unknown_termination_or_dispatch: 0,
            expiring_or_conflict_claim: 0,
        }
    }

    pub(super) fn record(&mut self, kind: AttentionKind) {
        match kind {
            AttentionKind::UntrustedRunApproval => self.untrusted_run_approval += 1,
            AttentionKind::FleetSessionDecision => self.fleet_session_decision += 1,
            AttentionKind::CampaignDecision => self.campaign_decision += 1,
            AttentionKind::PlanReviewGate => self.plan_review_gate += 1,
            AttentionKind::UnknownTerminationOrDispatch => {
                self.unknown_termination_or_dispatch += 1;
            }
            AttentionKind::ExpiringOrConflictClaim => self.expiring_or_conflict_claim += 1,
        }
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct AttentionProjection {
    pub(crate) schema: &'static str,
    pub(crate) generated_at_ms: u64,
    pub(crate) items: Vec<UnifiedAttentionItem>,
    pub(crate) total: usize,
    #[serde(rename = "bounded")]
    pub(crate) is_bounded: bool,
    #[serde(rename = "truncated")]
    pub(crate) is_truncated: bool,
    pub(crate) counts: AttentionCounts,
    pub(crate) sources: AttentionSources,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub(crate) struct ForeignClaimView {
    pub(crate) scope: kiln_core::fleet::FleetScope,
    #[serde(default = "super::super::empty_string")]
    pub(crate) scope_text: String,
    pub(crate) message_id: String,
    pub(crate) author: String,
    #[serde(default = "super::super::empty_string")]
    pub(crate) holder: String,
    pub(crate) date_unix_ms: u64,
    #[serde(default = "super::super::zero_u64")]
    pub(crate) age_ms: u64,
    #[serde(default = "super::super::zero_u64")]
    pub(crate) stale_after_ms: u64,
}

#[derive(Debug)]
pub(crate) struct CiAttentionInput {
    pub(crate) health: SourceHealth,
    pub(crate) runs: Vec<crate::engine::model::RunView>,
    pub(crate) repositories: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct ImplAttentionInput {
    pub(crate) health: SourceHealth,
    pub(crate) snapshot: Option<kiln_implementer::observation::CanonicalSnapshot>,
}

#[derive(Clone, Debug)]
pub(crate) struct FleetAttemptHint {
    pub(crate) machine: Option<String>,
    pub(crate) session_state: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct FleetAttentionInput {
    pub(crate) health: SourceHealth,
    pub(crate) decisions: Vec<kiln_core::fleet::Decision>,
    pub(crate) claims: Vec<kiln_core::fleet::FleetClaim>,
    pub(crate) foreign_claims: Vec<ForeignClaimView>,
    pub(crate) attempt_hints: std::collections::BTreeMap<String, FleetAttemptHint>,
}

pub(super) struct AttentionSink {
    items: Vec<UnifiedAttentionItem>,
}

impl AttentionSink {
    pub(super) fn new() -> Self {
        Self {
            items: Vec::with_capacity(MAX_ATTENTION_ITEMS),
        }
    }

    pub(super) fn is_full(&self) -> bool {
        self.items.len() >= MAX_ATTENTION_SCAN
    }

    pub(super) fn push(&mut self, item: UnifiedAttentionItem) {
        if self.items.len() < MAX_ATTENTION_SCAN {
            self.items.push(item);
        }
    }

    pub(super) fn into_items(self) -> Vec<UnifiedAttentionItem> {
        self.items
    }
}

pub(super) fn compare_attention_items(
    left: &UnifiedAttentionItem,
    right: &UnifiedAttentionItem,
) -> std::cmp::Ordering {
    left.severity
        .rank()
        .cmp(&right.severity.rank())
        .then_with(|| match (left.age_ms, right.age_ms) {
            (Some(left_age), Some(right_age)) => right_age.cmp(&left_age),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        })
        .then_with(|| left.kind.rank().cmp(&right.kind.rank()))
        .then_with(|| left.id.cmp(&right.id))
}
