mod delta;
mod epsilon;
mod zeta;

pub(in super::super) const fn try_spec(tag: u8) -> Option<crate::rpc_registry::FleetRpcSpec> {
    if let Some(spec) = try_spec_delta(tag) {
        return Some(spec);
    }
    if let Some(spec) = try_spec_epsilon(tag) {
        return Some(spec);
    }
    if let Some(spec) = try_spec_zeta(tag) {
        return Some(spec);
    }
    None
}

pub(in super::super) const fn fallback() -> crate::rpc_registry::FleetRpcSpec {
    zeta::HC_CONNECTIONS_REMOVE
}

const fn try_spec_delta(tag: u8) -> Option<crate::rpc_registry::FleetRpcSpec> {
    match tag {
        delta::SWARMS_CREATE_TAG => Some(delta::SWARMS_CREATE),
        delta::SWARMS_GET_TAG => Some(delta::SWARMS_GET),
        delta::SWARMS_MEMBERS_TAG => Some(delta::SWARMS_MEMBERS),
        delta::SWARMS_BOARD_READ_TAG => Some(delta::SWARMS_BOARD_READ),
        delta::SWARMS_BOARD_POST_TAG => Some(delta::SWARMS_BOARD_POST),
        delta::SWARMS_VERDICTS_TAG => Some(delta::SWARMS_VERDICTS),
        delta::SWARMS_WATCHDOG_TAG => Some(delta::SWARMS_WATCHDOG),
        delta::SWARMS_FAILOVER_TAG => Some(delta::SWARMS_FAILOVER),
        delta::SWARMS_GRAPH_TAG => Some(delta::SWARMS_GRAPH),
        delta::RECONCILE_PLAN_TAG => Some(delta::RECONCILE_PLAN),
        delta::WORKLOAD_IDENTITY_TOKEN_TAG => Some(delta::WORKLOAD_IDENTITY_TOKEN),
        delta::TOKENS_LIST_TAG => Some(delta::TOKENS_LIST),
        delta::TOKENS_CREATE_TAG => Some(delta::TOKENS_CREATE),
        delta::TOKENS_REVOKE_TAG => Some(delta::TOKENS_REVOKE),
        delta::APPROVALS_LIST_TAG => Some(delta::APPROVALS_LIST),
        delta::APPROVALS_APPROVE_TAG => Some(delta::APPROVALS_APPROVE),
        delta::REMEDIATE_PLAN_TAG => Some(delta::REMEDIATE_PLAN),
        delta::CONFIG_RELOAD_TAG => Some(delta::CONFIG_RELOAD),
        delta::REMEDIATE_APPLY_TAG => Some(delta::REMEDIATE_APPLY),
        delta::COMPUTE_SCALE_PLAN_TAG => Some(delta::COMPUTE_SCALE_PLAN),
        _ => None,
    }
}

const fn try_spec_epsilon(tag: u8) -> Option<crate::rpc_registry::FleetRpcSpec> {
    match tag {
        epsilon::COMPUTE_SCALE_APPLY_TAG => Some(epsilon::COMPUTE_SCALE_APPLY),
        epsilon::MERGE_TRAIN_STATUS_TAG => Some(epsilon::MERGE_TRAIN_STATUS),
        epsilon::MERGE_TRAIN_ENQUEUE_TAG => Some(epsilon::MERGE_TRAIN_ENQUEUE),
        epsilon::MERGE_TRAIN_DEQUEUE_TAG => Some(epsilon::MERGE_TRAIN_DEQUEUE),
        epsilon::MERGE_TRAIN_PAUSE_TAG => Some(epsilon::MERGE_TRAIN_PAUSE),
        epsilon::MERGE_TRAIN_RESUME_TAG => Some(epsilon::MERGE_TRAIN_RESUME),
        epsilon::MERGE_TRAIN_REORDER_TAG => Some(epsilon::MERGE_TRAIN_REORDER),
        epsilon::MERGE_TRAIN_FLUSH_TAG => Some(epsilon::MERGE_TRAIN_FLUSH),
        epsilon::MERGE_TRAIN_ATTACH_DERIVATION_TAG => Some(epsilon::MERGE_TRAIN_ATTACH_DERIVATION),
        epsilon::MERGE_TRAIN_RECORD_PROOF_TAG => Some(epsilon::MERGE_TRAIN_RECORD_PROOF),
        epsilon::PROJECTS_LIST_TAG => Some(epsilon::PROJECTS_LIST),
        epsilon::PROJECTS_ENROLL_TAG => Some(epsilon::PROJECTS_ENROLL),
        epsilon::PROJECTS_REMOVE_TAG => Some(epsilon::PROJECTS_REMOVE),
        epsilon::PROJECTS_SYNC_CAIRNS_TAG => Some(epsilon::PROJECTS_SYNC_CAIRNS),
        epsilon::CAIRN_CHANGES_TAG => Some(epsilon::CAIRN_CHANGES),
        epsilon::CAIRN_DETAIL_TAG => Some(epsilon::CAIRN_DETAIL),
        epsilon::CAIRN_CREATE_TAG => Some(epsilon::CAIRN_CREATE),
        epsilon::CAIRN_ARTIFACT_TAG => Some(epsilon::CAIRN_ARTIFACT),
        epsilon::CAIRN_VALIDATE_TAG => Some(epsilon::CAIRN_VALIDATE),
        epsilon::CAIRN_DEPEND_TAG => Some(epsilon::CAIRN_DEPEND),
        epsilon::CAIRN_PROMOTE_TAG => Some(epsilon::CAIRN_PROMOTE),
        epsilon::CAIRN_ARCHIVE_TAG => Some(epsilon::CAIRN_ARCHIVE),
        _ => None,
    }
}

const fn try_spec_zeta(tag: u8) -> Option<crate::rpc_registry::FleetRpcSpec> {
    match tag {
        zeta::WHOAMI_TAG => Some(zeta::WHOAMI),
        zeta::WINDOWS_LIST_TAG => Some(zeta::WINDOWS_LIST),
        zeta::MACHINES_WINDOWS_CONTROL_GET_TAG => Some(zeta::MACHINES_WINDOWS_CONTROL_GET),
        zeta::MACHINES_WINDOWS_CONTROL_ACQUIRE_TAG => Some(zeta::MACHINES_WINDOWS_CONTROL_ACQUIRE),
        zeta::MACHINES_WINDOWS_CONTROL_RELEASE_TAG => Some(zeta::MACHINES_WINDOWS_CONTROL_RELEASE),
        zeta::MACHINES_WINDOWS_STREAM_TAG => Some(zeta::MACHINES_WINDOWS_STREAM),
        zeta::PRESENCE_LIST_TAG => Some(zeta::PRESENCE_LIST),
        zeta::PRESENCE_HEARTBEAT_TAG => Some(zeta::PRESENCE_HEARTBEAT),
        zeta::FAIRNESS_STATUS_TAG => Some(zeta::FAIRNESS_STATUS),
        zeta::SLURM_STATUS_TAG => Some(zeta::SLURM_STATUS),
        zeta::SLURM_SUBMIT_TAG => Some(zeta::SLURM_SUBMIT),
        zeta::SLURM_JOB_GET_TAG => Some(zeta::SLURM_JOB_GET),
        zeta::SLURM_JOB_CANCEL_TAG => Some(zeta::SLURM_JOB_CANCEL),
        zeta::SLURM_CAIRN_DAG_LAUNCH_TAG => Some(zeta::SLURM_CAIRN_DAG_LAUNCH),
        zeta::HC_CONNECTIONS_LIST_TAG => Some(zeta::HC_CONNECTIONS_LIST),
        zeta::HC_CONNECTIONS_REGISTER_TAG => Some(zeta::HC_CONNECTIONS_REGISTER),
        zeta::HC_CONNECTIONS_REMOVE_TAG => Some(zeta::HC_CONNECTIONS_REMOVE),
        zeta::CLAIMS_TOUCHED_TAG => Some(zeta::CLAIMS_TOUCHED),
        zeta::CLAIMS_UNITS_TAG => Some(zeta::CLAIMS_UNITS),
        zeta::CLAIMS_RELEASE_SESSION_TAG => Some(zeta::CLAIMS_RELEASE_SESSION),
        zeta::CLAIMS_LIVENESS_TAG => Some(zeta::CLAIMS_LIVENESS),
        zeta::MACHINES_FORGET_TAG => Some(zeta::MACHINES_FORGET),
        zeta::ROLLOUT_STATUS_TAG => Some(zeta::ROLLOUT_STATUS),
        zeta::WATCHDOG_PROBE_TAG => Some(zeta::WATCHDOG_PROBE),
        _ => None,
    }
}
