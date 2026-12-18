pub(super) const COMPUTE_SCALE_APPLY_TAG: u8 =
    super::super::super::codes::FleetRpcId::ComputeScaleApply as u8;
pub(super) const COMPUTE_SCALE_APPLY: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.compute.scale_apply",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/compute/scale/apply",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: Some("scale-apply"),
        mcp_tool: Some("kiln_scale_apply"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/compute/scale/apply",
    };

pub(super) const MERGE_TRAIN_STATUS_TAG: u8 =
    super::super::super::codes::FleetRpcId::MergeTrainStatus as u8;
pub(super) const MERGE_TRAIN_STATUS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.merge_train.status",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/merge-train/status",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_merge_train_status"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/merge-train/status",
    };

pub(super) const MERGE_TRAIN_ENQUEUE_TAG: u8 =
    super::super::super::codes::FleetRpcId::MergeTrainEnqueue as u8;
pub(super) const MERGE_TRAIN_ENQUEUE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.merge_train.enqueue",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/merge-train/enqueue",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_merge_train_enqueue"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/merge-train/enqueue",
    };

pub(super) const MERGE_TRAIN_DEQUEUE_TAG: u8 =
    super::super::super::codes::FleetRpcId::MergeTrainDequeue as u8;
pub(super) const MERGE_TRAIN_DEQUEUE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.merge_train.dequeue",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/merge-train/dequeue",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_merge_train_dequeue"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/merge-train/dequeue",
    };

pub(super) const MERGE_TRAIN_PAUSE_TAG: u8 =
    super::super::super::codes::FleetRpcId::MergeTrainPause as u8;
pub(super) const MERGE_TRAIN_PAUSE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.merge_train.pause",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/merge-train/pause",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_merge_train_pause"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/merge-train/pause",
    };

pub(super) const MERGE_TRAIN_RESUME_TAG: u8 =
    super::super::super::codes::FleetRpcId::MergeTrainResume as u8;
pub(super) const MERGE_TRAIN_RESUME: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.merge_train.resume",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/merge-train/resume",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_merge_train_resume"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/merge-train/resume",
    };

pub(super) const MERGE_TRAIN_REORDER_TAG: u8 =
    super::super::super::codes::FleetRpcId::MergeTrainReorder as u8;
pub(super) const MERGE_TRAIN_REORDER: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.merge_train.reorder",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/merge-train/reorder",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_merge_train_reorder"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/merge-train/reorder",
    };

pub(super) const MERGE_TRAIN_FLUSH_TAG: u8 =
    super::super::super::codes::FleetRpcId::MergeTrainFlush as u8;
pub(super) const MERGE_TRAIN_FLUSH: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.merge_train.flush",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/merge-train/flush",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_merge_train_flush"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/merge-train/flush",
    };

pub(super) const MERGE_TRAIN_ATTACH_DERIVATION_TAG: u8 =
    super::super::super::codes::FleetRpcId::MergeTrainAttachDerivation as u8;
pub(super) const MERGE_TRAIN_ATTACH_DERIVATION: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.merge_train.attach_derivation",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/merge-train/derivation",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_merge_train_attach_derivation"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/merge-train/derivation",
    };

pub(super) const MERGE_TRAIN_RECORD_PROOF_TAG: u8 =
    super::super::super::codes::FleetRpcId::MergeTrainRecordProof as u8;
pub(super) const MERGE_TRAIN_RECORD_PROOF: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.merge_train.record_proof",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/merge-train/proof",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_merge_train_record_proof"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/merge-train/proof",
    };

pub(super) const PROJECTS_LIST_TAG: u8 = super::super::super::codes::FleetRpcId::ProjectsList as u8;
pub(super) const PROJECTS_LIST: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.projects.list",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/projects",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_projects"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/projects",
    };

pub(super) const PROJECTS_ENROLL_TAG: u8 =
    super::super::super::codes::FleetRpcId::ProjectsEnroll as u8;
pub(super) const PROJECTS_ENROLL: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.projects.enroll",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/projects/enroll",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_project_enroll"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/projects/enroll",
    };

pub(super) const PROJECTS_REMOVE_TAG: u8 =
    super::super::super::codes::FleetRpcId::ProjectsRemove as u8;
pub(super) const PROJECTS_REMOVE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.projects.remove",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/projects/remove",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_project_remove"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/projects/remove",
    };

pub(super) const PROJECTS_SYNC_CAIRNS_TAG: u8 =
    super::super::super::codes::FleetRpcId::ProjectsSyncCairns as u8;
pub(super) const PROJECTS_SYNC_CAIRNS: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.projects.sync_cairns",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/projects/sync-cairns",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_projects_sync_cairns"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/projects/sync-cairns",
    };

pub(super) const CAIRN_CHANGES_TAG: u8 = super::super::super::codes::FleetRpcId::CairnChanges as u8;
pub(super) const CAIRN_CHANGES: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.cairn.changes",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/cairn/changes",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_cairn_changes"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/cairn/changes",
    };

pub(super) const CAIRN_DETAIL_TAG: u8 = super::super::super::codes::FleetRpcId::CairnDetail as u8;
pub(super) const CAIRN_DETAIL: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.cairn.detail",
        method: crate::rpc_registry::HttpMethod::Get,
        path: "/v1/cairn/detail",
        access: crate::rpc_registry::AccessTier::PublicRead,
        cli_command: None,
        mcp_tool: Some("kiln_cairn_detail"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/cairn/detail",
    };

pub(super) const CAIRN_CREATE_TAG: u8 = super::super::super::codes::FleetRpcId::CairnCreate as u8;
pub(super) const CAIRN_CREATE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.cairn.create",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/cairn/create",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_cairn_create"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/cairn/create",
    };

pub(super) const CAIRN_ARTIFACT_TAG: u8 =
    super::super::super::codes::FleetRpcId::CairnArtifact as u8;
pub(super) const CAIRN_ARTIFACT: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.cairn.artifact",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/cairn/artifact",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_cairn_artifact"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/cairn/artifact",
    };

pub(super) const CAIRN_VALIDATE_TAG: u8 =
    super::super::super::codes::FleetRpcId::CairnValidate as u8;
pub(super) const CAIRN_VALIDATE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.cairn.validate",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/cairn/validate",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_cairn_validate"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/cairn/validate",
    };

pub(super) const CAIRN_DEPEND_TAG: u8 = super::super::super::codes::FleetRpcId::CairnDepend as u8;
pub(super) const CAIRN_DEPEND: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.cairn.depend",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/cairn/depend",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_cairn_depend"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/cairn/depend",
    };

pub(super) const CAIRN_PROMOTE_TAG: u8 = super::super::super::codes::FleetRpcId::CairnPromote as u8;
pub(super) const CAIRN_PROMOTE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.cairn.promote",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/cairn/promote",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_cairn_promote"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/cairn/promote",
    };

pub(super) const CAIRN_ARCHIVE_TAG: u8 = super::super::super::codes::FleetRpcId::CairnArchive as u8;
pub(super) const CAIRN_ARCHIVE: crate::rpc_registry::FleetRpcSpec =
    crate::rpc_registry::FleetRpcSpec {
        id: "fleet.cairn.archive",
        method: crate::rpc_registry::HttpMethod::Post,
        path: "/v1/cairn/archive",
        access: crate::rpc_registry::AccessTier::OperatorWrite,
        cli_command: None,
        mcp_tool: Some("kiln_cairn_archive"),
        web_proxy: crate::rpc_registry::WebProxyPolicy::ExactPath,
        authority_route: "POST /v1/cairn/archive",
    };
