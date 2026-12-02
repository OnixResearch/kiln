/// A typed console intent. Names campaign state by identity and version only.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum CommandBody {
    Start {
        request_id: String,
        definition_identity: kiln_core::types::ContentId,
    },
    Continue {
        request_id: String,
        campaign_id: String,
        expected_version: u64,
    },
    Pause {
        request_id: String,
        campaign_id: String,
        expected_version: u64,
    },
    Cancel {
        request_id: String,
        campaign_id: String,
        expected_version: u64,
    },
    IssueDecision {
        request_id: String,
        campaign_id: String,
        expected_version: u64,
        decision_identity: kiln_core::types::ContentId,
    },
    ResolveDecision {
        request_id: String,
        campaign_id: String,
        expected_version: u64,
        decision_identity: kiln_core::types::ContentId,
        work_identity: Option<kiln_core::types::ContentId>,
        policy_identity: kiln_core::types::ContentId,
        candidate_identity: Option<kiln_core::types::ContentId>,
        answer: String,
    },
}

impl CommandBody {
    pub(super) fn request_id(&self) -> &str {
        match self {
            Self::Start { request_id, .. }
            | Self::Continue { request_id, .. }
            | Self::Pause { request_id, .. }
            | Self::Cancel { request_id, .. }
            | Self::IssueDecision { request_id, .. }
            | Self::ResolveDecision { request_id, .. } => request_id,
        }
    }
}

#[derive(serde::Serialize)]
pub(super) struct CommandResult<'a> {
    pub(super) schema: &'static str,
    pub(super) request_id: &'a str,
    pub(super) replayed: bool,
    pub(super) actor: &'a str,
    pub(super) command: kiln_implementer::campaign::OperatorCommandKind,
    pub(super) campaign_id: &'a str,
    pub(super) store_version: u64,
    pub(super) admission: kiln_implementer::campaign::AdmissionState,
    pub(super) decision: Option<&'a kiln_implementer::campaign::DecisionOutcome>,
    pub(super) non_claims: [&'static str; 4],
}

pub(super) fn refused(code: &str) -> super::ControlResponse {
    match code {
        "campaign_exists" => super::failure(409, "campaign_exists"),
        "campaign_decision_unknown" => super::failure(404, "campaign_decision_unknown"),
        "campaign_decision_stale" | "campaign_decision_state" => {
            super::failure(409, "campaign_decision_stale")
        }
        "campaign_decision_scope_changed" => super::failure(409, "campaign_decision_scope_changed"),
        "campaign_admission_closed" => super::failure(409, "campaign_admission_closed"),
        "campaign_decision_queue_full" => super::failure(409, "campaign_decision_queue_full"),
        _ => super::failure(409, "campaign_command_refused"),
    }
}

pub(super) fn authorize(
    grant: &super::cfg::Grant,
    campaign_id: &str,
    kind: kiln_implementer::campaign::OperatorCommandKind,
) -> Result<(), super::ControlResponse> {
    if grant.permits(campaign_id, kind) {
        Ok(())
    } else {
        Err(super::denied("campaign_command_denied"))
    }
}
