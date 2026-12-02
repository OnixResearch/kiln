mod alpha;
mod beta;
mod gamma;

pub(in super::super) const fn try_spec(tag: u8) -> Option<crate::rpc_registry::FleetRpcSpec> {
    if let Some(spec) = try_spec_alpha(tag) {
        return Some(spec);
    }
    if let Some(spec) = try_spec_beta(tag) {
        return Some(spec);
    }
    if let Some(spec) = try_spec_gamma(tag) {
        return Some(spec);
    }
    None
}

const fn try_spec_alpha(tag: u8) -> Option<crate::rpc_registry::FleetRpcSpec> {
    match tag {
        alpha::HEALTH_TAG => Some(alpha::HEALTH),
        alpha::SNAPSHOT_TAG => Some(alpha::SNAPSHOT),
        alpha::WATCH_TAG => Some(alpha::WATCH),
        alpha::MACHINES_LIST_TAG => Some(alpha::MACHINES_LIST),
        alpha::MACHINES_DRIFT_TAG => Some(alpha::MACHINES_DRIFT),
        alpha::MACHINES_SPEC_TAG => Some(alpha::MACHINES_SPEC),
        alpha::MACHINES_STATUS_TAG => Some(alpha::MACHINES_STATUS),
        alpha::MACHINES_PAUSE_TAG => Some(alpha::MACHINES_PAUSE),
        alpha::MACHINES_RESUME_TAG => Some(alpha::MACHINES_RESUME),
        alpha::MACHINES_TAINTS_TAG => Some(alpha::MACHINES_TAINTS),
        alpha::DISRUPTION_BUDGETS_LIST_TAG => Some(alpha::DISRUPTION_BUDGETS_LIST),
        alpha::DISRUPTION_BUDGETS_SET_TAG => Some(alpha::DISRUPTION_BUDGETS_SET),
        alpha::FINALIZERS_LIST_TAG => Some(alpha::FINALIZERS_LIST),
        alpha::FINALIZERS_CONFIRM_TAG => Some(alpha::FINALIZERS_CONFIRM),
        alpha::FINALIZERS_FORCE_CLEAR_TAG => Some(alpha::FINALIZERS_FORCE_CLEAR),
        alpha::MACHINES_WINDOWS_LIST_TAG => Some(alpha::MACHINES_WINDOWS_LIST),
        alpha::MACHINES_WINDOWS_CAPTURE_TAG => Some(alpha::MACHINES_WINDOWS_CAPTURE),
        alpha::MACHINES_WINDOWS_SEND_TAG => Some(alpha::MACHINES_WINDOWS_SEND),
        alpha::MACHINES_WINDOWS_KEYS_TAG => Some(alpha::MACHINES_WINDOWS_KEYS),
        alpha::MACHINES_WINDOWS_INTERRUPT_TAG => Some(alpha::MACHINES_WINDOWS_INTERRUPT),
        _ => None,
    }
}

const fn try_spec_beta(tag: u8) -> Option<crate::rpc_registry::FleetRpcSpec> {
    match tag {
        beta::REPOSITORIES_LIST_TAG => Some(beta::REPOSITORIES_LIST),
        beta::MACHINES_DRAIN_TAG => Some(beta::MACHINES_DRAIN),
        beta::VERSION_TAG => Some(beta::VERSION),
        beta::CLAIMS_LIST_TAG => Some(beta::CLAIMS_LIST),
        beta::CLAIMS_ACQUIRE_TAG => Some(beta::CLAIMS_ACQUIRE),
        beta::CLAIMS_RENEW_TAG => Some(beta::CLAIMS_RENEW),
        beta::CLAIMS_RELEASE_TAG => Some(beta::CLAIMS_RELEASE),
        beta::CLAIMS_WIDEN_TAG => Some(beta::CLAIMS_WIDEN),
        beta::CLAIMS_NARROW_TAG => Some(beta::CLAIMS_NARROW),
        beta::CLAIMS_RENEW_SESSION_TAG => Some(beta::CLAIMS_RENEW_SESSION),
        beta::WORK_LIST_TAG => Some(beta::WORK_LIST),
        beta::WORK_ADMIT_TAG => Some(beta::WORK_ADMIT),
        beta::WORK_PRIORITY_TAG => Some(beta::WORK_PRIORITY),
        beta::WORK_RESET_BUDGET_TAG => Some(beta::WORK_RESET_BUDGET),
        beta::WORK_PROMOTE_FLEET_TAG => Some(beta::WORK_PROMOTE_FLEET),
        beta::WORK_CANCEL_TAG => Some(beta::WORK_CANCEL),
        beta::ATTEMPTS_LIST_TAG => Some(beta::ATTEMPTS_LIST),
        beta::ATTEMPTS_PANE_TAG => Some(beta::ATTEMPTS_PANE),
        beta::ATTEMPTS_PROMPT_TAG => Some(beta::ATTEMPTS_PROMPT),
        beta::ATTEMPTS_INTERRUPT_TAG => Some(beta::ATTEMPTS_INTERRUPT),
        _ => None,
    }
}

const fn try_spec_gamma(tag: u8) -> Option<crate::rpc_registry::FleetRpcSpec> {
    match tag {
        gamma::ATTEMPTS_HANDOFF_TAG => Some(gamma::ATTEMPTS_HANDOFF),
        gamma::ATTEMPTS_CANCEL_TAG => Some(gamma::ATTEMPTS_CANCEL),
        gamma::DECISIONS_LIST_TAG => Some(gamma::DECISIONS_LIST),
        gamma::METRICS_TAG => Some(gamma::METRICS),
        gamma::DECISIONS_ANSWER_TAG => Some(gamma::DECISIONS_ANSWER),
        gamma::DISPATCH_STATUS_TAG => Some(gamma::DISPATCH_STATUS),
        gamma::DISPATCH_PAUSE_TAG => Some(gamma::DISPATCH_PAUSE),
        gamma::DISPATCH_RESUME_TAG => Some(gamma::DISPATCH_RESUME),
        gamma::PLACEMENT_CAPABILITIES_TAG => Some(gamma::PLACEMENT_CAPABILITIES),
        gamma::PLACEMENT_SPLIT_PLAN_TAG => Some(gamma::PLACEMENT_SPLIT_PLAN),
        gamma::PLACEMENT_SPLIT_SUBMIT_TAG => Some(gamma::PLACEMENT_SPLIT_SUBMIT),
        gamma::PLACEMENT_SPLIT_STATUS_TAG => Some(gamma::PLACEMENT_SPLIT_STATUS),
        gamma::PLACEMENT_MOVE_PLAN_TAG => Some(gamma::PLACEMENT_MOVE_PLAN),
        gamma::PLACEMENT_MOVE_SUBMIT_TAG => Some(gamma::PLACEMENT_MOVE_SUBMIT),
        gamma::PLACEMENT_MOVE_STATUS_TAG => Some(gamma::PLACEMENT_MOVE_STATUS),
        gamma::PLACEMENT_GUEST_MOVE_OVERVIEW_TAG => Some(gamma::PLACEMENT_GUEST_MOVE_OVERVIEW),
        gamma::PLACEMENT_GUEST_MOVE_PLAN_TAG => Some(gamma::PLACEMENT_GUEST_MOVE_PLAN),
        gamma::PLACEMENT_GUEST_MOVE_SUBMIT_TAG => Some(gamma::PLACEMENT_GUEST_MOVE_SUBMIT),
        gamma::PLACEMENT_GUEST_MOVE_STATUS_TAG => Some(gamma::PLACEMENT_GUEST_MOVE_STATUS),
        gamma::SWARMS_LIST_TAG => Some(gamma::SWARMS_LIST),
        _ => None,
    }
}
