//! Cloud Hypervisor guest-move provider over bounded local Unix-socket HTTP/1.1.

mod image;
mod intake;
mod ipc;
mod proto;
mod switch;

/// Default read/write timeout for Cloud Hypervisor Unix-socket API requests.
pub const DEFAULT_CH_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// Maximum HTTP response size accepted from a Cloud Hypervisor API socket.
pub const MAX_CH_RESPONSE_BYTES: usize = 64 * 1_024;
/// Maximum configured Cloud Hypervisor machine endpoints per provider.
pub const MAX_CH_ENDPOINTS: usize = 64;

/// Configured Cloud Hypervisor runtime endpoint for one fleet machine.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloudHypervisorEndpoint {
    pub machine: String,
    pub api_socket: std::path::PathBuf,
    pub snapshot_dir: std::path::PathBuf,
    pub max_slots: u32,
}

pub(super) fn blake3_content_id(
    domain: &str,
    parts: &[&str],
) -> Result<kiln_types::ContentId, String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain.as_bytes());
    hasher.update(&[0]);
    for part in parts {
        hasher.update(&(part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    kiln_types::ContentId::from_blake3_hex(hasher.finalize().to_hex().as_str())
        .map_err(|e| format!("failed to derive content identity for {domain}: {e:?}"))
}

fn default_ch_profile() -> Result<kiln_fleet_core::guest_move::GuestCompatibilityProfile, String> {
    Ok(kiln_fleet_core::guest_move::GuestCompatibilityProfile {
        vmm_version: "cloud-hypervisor".into(),
        vmm_binary: blake3_content_id("kiln.ch.profile.vmm_binary.v1", &["cloud-hypervisor"])?,
        kernel: blake3_content_id("kiln.ch.profile.kernel.v1", &["default"])?,
        initrd: blake3_content_id("kiln.ch.profile.initrd.v1", &["default"])?,
        cpu_profile: blake3_content_id("kiln.ch.profile.cpu.v1", &["x86_64"])?,
        memory_backing: blake3_content_id("kiln.ch.profile.memory.v1", &["file"])?,
        devices: blake3_content_id("kiln.ch.profile.devices.v1", &["vsock-only"])?,
        vcpus: 2,
        memory_mib: 1024,
    })
}

/// Real Cloud Hypervisor `GuestMoveProvider` communicating over local Unix
/// domain sockets using bounded HTTP/1.1 requests and BLAKE3 checkpoint digests.
#[derive(Clone, Debug)]
pub struct CloudHypervisorGuestMoveProvider {
    pub(super) endpoints: std::collections::BTreeMap<String, CloudHypervisorEndpoint>,
    pub(super) io_timeout: std::time::Duration,
    pub(super) max_response_bytes: usize,
    pub(super) max_snapshot_bytes: u64,
    pub(super) max_snapshot_files: usize,
    pub(super) default_profile: kiln_fleet_core::guest_move::GuestCompatibilityProfile,
    pub(super) source_overrides:
        std::collections::BTreeMap<String, kiln_fleet_core::guest_move::GuestMoveSource>,
    pub(super) checkpoints:
        std::collections::BTreeMap<String, super::bundle::GuestCheckpointReceipt>,
}

impl CloudHypervisorGuestMoveProvider {
    /// Create a provider from explicit Cloud Hypervisor endpoints.
    /// An empty endpoint set is allowed here and fails closed on `check_available()`.
    pub fn new(
        endpoints: impl IntoIterator<Item = CloudHypervisorEndpoint>,
    ) -> Result<Self, String> {
        let mut map = std::collections::BTreeMap::new();
        for ep in endpoints {
            if ep.machine.trim().is_empty() || ep.machine.chars().any(char::is_control) {
                return Err("guest_move_config: endpoint machine label must be non-empty".into());
            }
            if map.len() >= MAX_CH_ENDPOINTS {
                return Err(format!(
                    "guest_move_config: configured endpoints exceed limit {MAX_CH_ENDPOINTS}"
                ));
            }
            if map.contains_key(&ep.machine) {
                return Err(format!(
                    "guest_move_config: duplicate Cloud Hypervisor endpoint for machine '{}'",
                    ep.machine
                ));
            }
            super::bundle::guard::validate_clean_root_path(&ep.api_socket, "api_socket")?;
            super::bundle::guard::validate_clean_root_path(&ep.snapshot_dir, "snapshot_dir")?;
            map.insert(ep.machine.clone(), ep);
        }
        Ok(Self {
            endpoints: map,
            io_timeout: DEFAULT_CH_IO_TIMEOUT,
            max_response_bytes: MAX_CH_RESPONSE_BYTES,
            max_snapshot_bytes: super::bundle::MAX_CH_SNAPSHOT_BYTES,
            max_snapshot_files: super::bundle::MAX_CH_SNAPSHOT_FILES,
            default_profile: default_ch_profile()?,
            source_overrides: std::collections::BTreeMap::new(),
            checkpoints: std::collections::BTreeMap::new(),
        })
    }

    /// Create an unconfigured provider with zero endpoints (fails closed before any I/O).
    pub fn empty() -> Result<Self, String> {
        Self::new(std::iter::empty())
    }

    #[must_use]
    pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.io_timeout = timeout;
        self
    }

    #[must_use]
    pub fn with_default_profile(
        mut self,
        profile: kiln_fleet_core::guest_move::GuestCompatibilityProfile,
    ) -> Self {
        self.default_profile = profile;
        self
    }

    /// Register explicit source guest metadata for a session (useful when the
    /// fleet store does not yet hold full VMM compatibility metadata).
    #[must_use]
    pub fn with_source(mut self, source: kiln_fleet_core::guest_move::GuestMoveSource) -> Self {
        self.source_overrides
            .insert(source.session.as_str().to_owned(), source);
        self
    }

    #[must_use]
    pub fn endpoints(&self) -> &std::collections::BTreeMap<String, CloudHypervisorEndpoint> {
        &self.endpoints
    }

    #[must_use]
    pub fn last_checkpoint_receipt(
        &self,
        move_id: &kiln_types::ContentId,
    ) -> Option<&super::bundle::GuestCheckpointReceipt> {
        self.checkpoints.get(move_id.as_str())
    }

    fn endpoint(&self, machine: &str) -> Result<&CloudHypervisorEndpoint, String> {
        self.endpoints.get(machine).ok_or_else(|| {
            format!(
                "fleet_placement_unavailable: no Cloud Hypervisor endpoint configured for machine '{machine}'"
            )
        })
    }

    fn call_endpoint(
        &self,
        machine: &str,
        method: &str,
        target_path: &str,
        json_body: Option<&[u8]>,
    ) -> Result<
        Result<ipc::UnixHttpResponse, super::wire::ProviderStepReply<kiln_types::ContentId>>,
        String,
    > {
        let ep = self.endpoint(machine)?;
        let req = ipc::UnixHttpRequest {
            socket_path: &ep.api_socket,
            method,
            target_path,
            json_body,
            timeout: self.io_timeout,
            max_response_bytes: self.max_response_bytes,
        };
        match ipc::send_unix_http_request(&req) {
            Ok(resp) if (200..=299).contains(&resp.status) => Ok(Ok(resp)),
            Ok(resp) => {
                let body_preview = String::from_utf8_lossy(&resp.body);
                let trimmed = body_preview.trim();
                let cause = if trimmed.is_empty() {
                    format!(
                        "cloud-hypervisor {method} {target_path} on '{machine}' returned HTTP {}",
                        resp.status
                    )
                } else {
                    format!(
                        "cloud-hypervisor {method} {target_path} on '{machine}' returned HTTP {}: {trimmed}",
                        resp.status
                    )
                };
                Ok(Err(super::wire::ProviderStepReply::Failed { cause }))
            }
            Err(ipc::UnixHttpError::BeforeSend(cause)) => {
                Ok(Err(super::wire::ProviderStepReply::Failed { cause }))
            }
            Err(ipc::UnixHttpError::AfterSend(cause)) => {
                Ok(Err(super::wire::ProviderStepReply::LostReply { cause }))
            }
        }
    }

    /// Execute `PUT /api/v1/vm.snapshot` on the source host and return a
    /// BLAKE3-verified [`GuestCheckpointReceipt`](super::bundle::GuestCheckpointReceipt)
    /// with exact digest and byte size.
    pub fn capture_checkpoint_receipt(
        &mut self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<super::wire::ProviderStepReply<super::bundle::GuestCheckpointReceipt>, String> {
        let ep = self.endpoint(&plan.source_host)?.clone();
        let move_id = plan.identity.as_str();
        let snap_dir = super::bundle::guard::safe_move_subdir(&ep.snapshot_dir, move_id)?;
        std::fs::create_dir_all(&snap_dir).map_err(|e| {
            format!(
                "guest_move_checkpoint: cannot create source snapshot dir {}: {e}",
                snap_dir.display()
            )
        })?;
        let destination_url = format!("file://{}", snap_dir.display());
        let body = serde_json::to_vec(&serde_json::json!({
            "destination_url": destination_url,
        }))
        .map_err(|e| e.to_string())?;

        match self.call_endpoint(&plan.source_host, "PUT", "/api/v1/vm.snapshot", Some(&body))? {
            Ok(_) => {}
            Err(super::wire::ProviderStepReply::Failed { cause }) => {
                return Ok(super::wire::ProviderStepReply::Failed { cause });
            }
            Err(super::wire::ProviderStepReply::LostReply { cause }) => {
                return Ok(super::wire::ProviderStepReply::LostReply { cause });
            }
            Err(super::wire::ProviderStepReply::Confirmed(_)) => {
                return Err("unexpected confirmed error branch".into());
            }
        }

        let (digest, total_bytes, file_count) = match super::bundle::scan::hash_snapshot_dir(
            &snap_dir,
            self.max_snapshot_files,
            self.max_snapshot_bytes,
        ) {
            Ok(summary) => summary,
            Err(cause) => return Ok(super::wire::ProviderStepReply::Failed { cause }),
        };
        let receipt = super::bundle::GuestCheckpointReceipt {
            move_id: plan.identity.clone(),
            digest,
            total_bytes,
            file_count,
            source_dir: snap_dir,
        };
        self.checkpoints
            .insert(plan.identity.as_str().to_owned(), receipt.clone());
        Ok(super::wire::ProviderStepReply::Confirmed(receipt))
    }
}
