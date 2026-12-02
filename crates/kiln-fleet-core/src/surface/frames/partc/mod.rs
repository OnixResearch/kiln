//! Wire DTOs for window control, multi-user presence, fairness, renewal, Slurm, and `hc` connections.

mod alpha;
mod beta;
mod gamma;

pub use alpha::{
    BulkWindowsHostDto, BulkWindowsResponse, CallerWhoamiDto, PaneControlAcquireRequest,
    PaneControlReleaseRequest, PaneControlStateDto, PresenceEntryDto, PresenceHeartbeatRequest,
    WindowSendKeysRequest, WindowSendTextRequest,
};
pub use beta::{
    FairnessStatusDto, RenewSessionRequest, RenewSessionResponse, RenewedClaimSummaryDto,
    SlurmClusterStatusDto, SlurmJobSummaryDto, SlurmPartitionDto, TenantUsageDto,
};
pub use gamma::{
    HcConnectionProfileDto, HcConnectionRegisterRequest, HcConnectionRemoveRequest,
    HcConnectionScope, HcConnectionsListResponse, SlurmCairnDagLaunchRequest,
    SlurmCairnDagLaunchResponse, SlurmCairnDagNodeDto, SlurmCancelRequest, SlurmJobDetailDto,
    SlurmSubmitRequest,
};
