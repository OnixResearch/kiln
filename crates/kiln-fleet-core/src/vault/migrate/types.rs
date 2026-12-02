#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestCompatibilityProfile {
    pub vmm_version: alloc::string::String,
    pub vmm_binary: crate::types::ContentId,
    pub kernel: crate::types::ContentId,
    pub initrd: crate::types::ContentId,
    pub cpu_profile: crate::types::ContentId,
    pub memory_backing: crate::types::ContentId,
    pub devices: crate::types::ContentId,
    pub vcpus: u16,
    pub memory_mib: u32,
}

impl GuestCompatibilityProfile {
    pub fn validate(&self, field: &str) -> crate::types::CoreResult<()> {
        if !crate::support::bounded_line(&self.vmm_version, super::MAX_GUEST_MOVE_VERSION_BYTES)
            || self.vcpus == 0
            || self.memory_mib == 0
        {
            return Err(crate::support::refusal(
                "guest_move_profile",
                field,
                "guest compatibility profile requires bounded VMM version and non-zero resources",
            ));
        }
        for id in [
            &self.vmm_binary,
            &self.kernel,
            &self.initrd,
            &self.cpu_profile,
            &self.memory_backing,
            &self.devices,
        ] {
            id.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DestinationAdmission {
    pub host: alloc::string::String,
    pub profile: GuestCompatibilityProfile,
    pub disk_ready: bool,
    pub has_free_capacity: bool,
    pub draining: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuestSourceKind {
    Guest,
    HostProcess,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuestRunState {
    Queued,
    Running,
    Paused,
    Ended,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestMoveSource {
    pub attempt: crate::types::ContentId,
    pub session: crate::types::ContentId,
    pub vm: crate::types::ContentId,
    pub work: crate::types::ContentId,
    pub work_revision: u64,
    pub fence: u64,
    pub placement_version: u64,
    pub source_host: alloc::string::String,
    pub kind: GuestSourceKind,
    pub state: GuestRunState,
    pub unresolved_prior_move: bool,
    pub profile: GuestCompatibilityProfile,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestMoveRequest {
    pub attempt: crate::types::ContentId,
    pub session: crate::types::ContentId,
    pub fence: u64,
    pub placement_version: u64,
    pub destination: alloc::string::String,
}

impl GuestMoveRequest {
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        self.attempt.validate()?;
        self.session.validate()?;
        if self.fence == 0
            || self.placement_version == 0
            || !crate::support::bounded_token(&self.destination, super::MAX_GUEST_MOVE_HOST_BYTES)
        {
            return Err(crate::support::refusal(
                "guest_move_request",
                "guest_move",
                "guest move requires non-zero fence, placement version, and bounded destination host",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestMoveSubmit {
    pub plan: crate::types::ContentId,
    pub attempt: crate::types::ContentId,
    pub session: crate::types::ContentId,
    pub fence: u64,
    pub placement_version: u64,
    pub destination: alloc::string::String,
}

impl GuestMoveSubmit {
    #[must_use]
    pub fn request(&self) -> GuestMoveRequest {
        GuestMoveRequest {
            attempt: self.attempt.clone(),
            session: self.session.clone(),
            fence: self.fence,
            placement_version: self.placement_version,
            destination: self.destination.clone(),
        }
    }
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum GuestMoveStepKind {
    Pause,
    Checkpoint,
    Transfer,
    Restore,
    Reconnect,
    RetireSource,
}

impl GuestMoveStepKind {
    pub const ORDERED: [Self; 6] = [
        Self::Pause,
        Self::Checkpoint,
        Self::Transfer,
        Self::Restore,
        Self::Reconnect,
        Self::RetireSource,
    ];

    #[must_use]
    pub const fn index(self) -> u32 {
        match self {
            Self::Pause => 0,
            Self::Checkpoint => 1,
            Self::Transfer => 2,
            Self::Restore => 3,
            Self::Reconnect => 4,
            Self::RetireSource => 5,
        }
    }

    pub(super) const fn slot(self) -> usize {
        match self {
            Self::Pause => 0,
            Self::Checkpoint => 1,
            Self::Transfer => 2,
            Self::Restore => 3,
            Self::Reconnect => 4,
            Self::RetireSource => 5,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Checkpoint => "checkpoint",
            Self::Transfer => "transfer",
            Self::Restore => "restore",
            Self::Reconnect => "reconnect",
            Self::RetireSource => "retire_source",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuestMoveStepStatus {
    Pending,
    Requested,
    Observed,
    Uncertain,
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedGuestMoveStep {
    pub kind: GuestMoveStepKind,
    pub identity: crate::types::ContentId,
    pub status: GuestMoveStepStatus,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub evidence: Option<crate::types::ContentId>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub diagnostic: Option<alloc::string::String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestMovePlan {
    pub schema: alloc::string::String,
    pub identity: crate::types::ContentId,
    pub request: GuestMoveRequest,
    pub source_host: alloc::string::String,
    pub target_placement_version: u64,
    pub vm: crate::types::ContentId,
    pub work: crate::types::ContentId,
    pub work_revision: u64,
    pub profile: GuestCompatibilityProfile,
    pub steps: alloc::vec::Vec<PlannedGuestMoveStep>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DestinationPlacementGrant {
    pub plan: crate::types::ContentId,
    pub attempt: crate::types::ContentId,
    pub session: crate::types::ContentId,
    pub fence: u64,
    pub source_host: alloc::string::String,
    pub source_placement_version: u64,
    pub destination_host: alloc::string::String,
    pub destination_placement_version: u64,
    pub grant_id: crate::types::ContentId,
    pub source_resources_fenced: crate::types::ContentId,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReconnectConfirmation {
    pub plan: crate::types::ContentId,
    pub attempt: crate::types::ContentId,
    pub session: crate::types::ContentId,
    pub epoch: u64,
    pub reconnect_id: crate::types::ContentId,
}
