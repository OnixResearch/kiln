//! Cloud Hypervisor guest-move provider over bounded local Unix-socket HTTP/1.1,
//! real `molten-raft-core` monotonic `(epoch, placement_fence)` ownership fencing,
//! Iroh/Bao Merkle-chunk transfer, host-agnostic overlay endpoints, live Lattice
//! `/v1/guest-reconnect/handoff`, and zero-loss coding-agent session handoff.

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
/// Maximum verified checkpoint receipts and per-move ledger entries retained in
/// the persistent provider before true FIFO eviction.
pub const MAX_CHECKPOINT_LEDGER_ENTRIES: usize = 256;

/// Bounded per-move state map with true FIFO insertion-order eviction so a
/// long-lived [`CloudHypervisorGuestMoveProvider`] cannot grow unboundedly and
/// never evicts newer moves based on lexicographic BLAKE3 key ordering.
#[derive(Clone, Debug)]
pub(super) struct BoundedFifoMap<V> {
    entries: std::collections::BTreeMap<String, V>,
    order: std::collections::VecDeque<String>,
    max_entries: usize,
}

impl<V> BoundedFifoMap<V> {
    pub(super) const fn new(max_entries: usize) -> Self {
        Self {
            entries: std::collections::BTreeMap::new(),
            order: std::collections::VecDeque::new(),
            max_entries,
        }
    }

    pub(super) fn get(&self, key: &str) -> Option<&V> {
        self.entries.get(key)
    }

    pub(super) fn insert(&mut self, key: String, value: V) {
        if self.max_entries == 0 {
            return;
        }
        if let Some(existing) = self.entries.get_mut(&key) {
            *existing = value;
            return;
        }
        while self.entries.len() >= self.max_entries {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
    }

    pub(super) fn remove(&mut self, key: &str) -> Option<V> {
        let removed = self.entries.remove(key);
        if removed.is_some() {
            self.order.retain(|existing| existing != key);
        }
        removed
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Configured Cloud Hypervisor runtime endpoint for one fleet machine.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloudHypervisorEndpoint {
    pub machine: String,
    pub api_socket: std::path::PathBuf,
    pub snapshot_dir: std::path::PathBuf,
    pub max_slots: u32,
    /// Optional host-local overlay attachment interface/vsock ref (decoupled from static `/24` bridges).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_interface: Option<String>,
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
/// domain sockets using bounded HTTP/1.1 requests, Raft-fenced monotonic
/// `(epoch, placement_fence)` ownership transfer, Iroh/Bao verified chunk
/// streaming, overlay guest identity rebinding, and live Lattice reconnect.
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
    pub(super) checkpoints: BoundedFifoMap<super::bundle::GuestCheckpointReceipt>,
    pub(super) raft_fence: super::fence::MoltenRaftPlacementFence,
    pub(super) lattice_reconnect: Option<super::lattice::LiveLatticeGuestReconnectAdapter>,
    pub(super) iroh_sources: std::collections::BTreeMap<String, iroh::EndpointAddr>,
    pub(super) iroh_client_secret_key: Option<iroh::SecretKey>,
    pub(super) overlay_endpoints:
        std::collections::BTreeMap<String, kiln_fleet_core::guest_move::GuestOverlayEndpoint>,
    pub(super) rebound_overlays: BoundedFifoMap<kiln_fleet_core::guest_move::GuestOverlayEndpoint>,
    pub(super) agent_handoffs:
        std::collections::BTreeMap<String, kiln_fleet_core::guest_move::CodingAgentSessionHandoff>,
    pub(super) verified_destination_handoffs:
        BoundedFifoMap<kiln_fleet_core::guest_move::CodingAgentSessionHandoff>,
    pub(super) pause_started: BoundedFifoMap<std::time::Instant>,
    pub(super) freeze_durations_ms: BoundedFifoMap<u64>,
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
        let machines: Vec<String> = map.keys().cloned().collect();
        let raft_fence = super::fence::MoltenRaftPlacementFence::for_machines(&machines)?;
        Ok(Self {
            endpoints: map,
            io_timeout: DEFAULT_CH_IO_TIMEOUT,
            max_response_bytes: MAX_CH_RESPONSE_BYTES,
            max_snapshot_bytes: super::bundle::MAX_CH_SNAPSHOT_BYTES,
            max_snapshot_files: super::bundle::MAX_CH_SNAPSHOT_FILES,
            default_profile: default_ch_profile()?,
            source_overrides: std::collections::BTreeMap::new(),
            checkpoints: BoundedFifoMap::new(MAX_CHECKPOINT_LEDGER_ENTRIES),
            raft_fence,
            lattice_reconnect: None,
            iroh_sources: std::collections::BTreeMap::new(),
            iroh_client_secret_key: None,
            overlay_endpoints: std::collections::BTreeMap::new(),
            rebound_overlays: BoundedFifoMap::new(MAX_CHECKPOINT_LEDGER_ENTRIES),
            agent_handoffs: std::collections::BTreeMap::new(),
            verified_destination_handoffs: BoundedFifoMap::new(MAX_CHECKPOINT_LEDGER_ENTRIES),
            pause_started: BoundedFifoMap::new(MAX_CHECKPOINT_LEDGER_ENTRIES),
            freeze_durations_ms: BoundedFifoMap::new(MAX_CHECKPOINT_LEDGER_ENTRIES),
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

    /// Override the Raft placement fence (e.g. with an explicit 3- or 5-voter quorum).
    #[must_use]
    pub fn with_raft_fence(mut self, fence: super::fence::MoltenRaftPlacementFence) -> Self {
        self.raft_fence = fence;
        self
    }

    /// Wire the live Lattice `/v1/guest-reconnect/handoff` adapter.
    #[must_use]
    pub fn with_lattice_reconnect(
        mut self,
        adapter: super::lattice::LiveLatticeGuestReconnectAdapter,
    ) -> Self {
        self.lattice_reconnect = Some(adapter);
        self
    }

    /// Register a direct Iroh Bao checkpoint server endpoint for `machine`.
    #[must_use]
    pub fn with_iroh_source(mut self, machine: &str, endpoint_addr: iroh::EndpointAddr) -> Self {
        self.iroh_sources.insert(machine.to_owned(), endpoint_addr);
        self
    }

    /// Configure the authenticated client `iroh::SecretKey` used when pulling
    /// verified Bao chunks from an authorized remote `IrohBaoCheckpointServer`.
    #[must_use]
    pub fn with_iroh_client_key(mut self, secret_key: iroh::SecretKey) -> Self {
        self.iroh_client_secret_key = Some(secret_key);
        self
    }

    /// Register a guest's host-agnostic [`GuestOverlayEndpoint`] to be re-bound on destination restore.
    #[must_use]
    pub fn with_overlay_endpoint(
        mut self,
        session: &kiln_types::ContentId,
        overlay: kiln_fleet_core::guest_move::GuestOverlayEndpoint,
    ) -> Self {
        self.overlay_endpoints
            .insert(session.as_str().to_owned(), overlay);
        self
    }

    /// Attach a sealed [`CodingAgentSessionHandoff`] transported atomically inside
    /// the Bao-verified snapshot bundle and verified before destination resume.
    #[must_use]
    pub fn with_coding_agent_handoff(
        mut self,
        handoff: kiln_fleet_core::guest_move::CodingAgentSessionHandoff,
    ) -> Self {
        self.agent_handoffs
            .insert(handoff.session.as_str().to_owned(), handoff);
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
    pub fn raft_fence(&self) -> &super::fence::MoltenRaftPlacementFence {
        &self.raft_fence
    }

    pub fn raft_fence_mut(&mut self) -> &mut super::fence::MoltenRaftPlacementFence {
        &mut self.raft_fence
    }

    #[must_use]
    pub fn lattice_reconnect(&self) -> Option<&super::lattice::LiveLatticeGuestReconnectAdapter> {
        self.lattice_reconnect.as_ref()
    }

    pub fn lattice_reconnect_mut(
        &mut self,
    ) -> Option<&mut super::lattice::LiveLatticeGuestReconnectAdapter> {
        self.lattice_reconnect.as_mut()
    }

    #[must_use]
    pub fn last_checkpoint_receipt(
        &self,
        move_id: &kiln_types::ContentId,
    ) -> Option<&super::bundle::GuestCheckpointReceipt> {
        self.checkpoints.get(move_id.as_str())
    }

    #[must_use]
    pub fn verified_destination_handoff(
        &self,
        move_id: &kiln_types::ContentId,
    ) -> Option<&kiln_fleet_core::guest_move::CodingAgentSessionHandoff> {
        self.verified_destination_handoffs.get(move_id.as_str())
    }

    #[must_use]
    pub fn rebound_overlay_endpoint(
        &self,
        move_id: &kiln_types::ContentId,
    ) -> Option<&kiln_fleet_core::guest_move::GuestOverlayEndpoint> {
        self.rebound_overlays.get(move_id.as_str())
    }

    /// Exact measured guest freeze duration in milliseconds (`vm.pause` -> destination `vm.resume`).
    #[must_use]
    pub fn last_freeze_duration_ms(&self, move_id: &kiln_types::ContentId) -> Option<u64> {
        self.freeze_durations_ms.get(move_id.as_str()).copied()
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

    /// Execute `PUT /api/v1/vm.snapshot` on the source host, seal any attached
    /// coding-agent session handoff inside the snapshot directory, and return a
    /// BLAKE3-verified [`GuestCheckpointReceipt`](super::bundle::GuestCheckpointReceipt).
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

        // Embed sealed coding-agent handoff atomically before hashing so the
        // Bao Merkle manifest covers PTY scrollback, jj `@` op ID, Aspen CAS tree,
        // and Kiln claim leases byte-for-byte.
        if let Some(handoff) = self.agent_handoffs.get(plan.request.session.as_str()) {
            if let Err(diag) = handoff.verify_against_plan(plan) {
                return Ok(super::wire::ProviderStepReply::Failed {
                    cause: format!("{}: {}", diag.code, diag.message),
                });
            }
            let encoded = serde_json::to_vec_pretty(handoff).map_err(|e| e.to_string())?;
            let handoff_path = snap_dir.join(super::bundle::CODING_AGENT_HANDOFF_FILENAME);
            std::fs::write(&handoff_path, encoded).map_err(|e| {
                format!(
                    "guest_move_checkpoint: cannot write coding-agent handoff {}: {e}",
                    handoff_path.display()
                )
            })?;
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

#[cfg(test)]
mod tests {
    #[test]
    fn bounded_fifo_map_evicts_oldest_inserted_key_not_lexicographically_smallest() {
        let mut map = super::BoundedFifoMap::new(2);
        // Insert a lexicographically LARGE key first, then a lexicographically SMALL key second.
        map.insert("ffff_first".to_owned(), 1u64);
        map.insert("0000_second".to_owned(), 2u64);
        assert_eq!(map.len(), 2);

        // Inserting a third key must evict `ffff_first` (oldest), NOT `0000_second` (smallest)!
        map.insert("8888_third".to_owned(), 3u64);
        assert_eq!(map.len(), 2);
        assert_eq!(map.get("ffff_first"), None);
        assert_eq!(map.get("0000_second"), Some(&2));
        assert_eq!(map.get("8888_third"), Some(&3));

        // Updating an existing key does not grow or corrupt FIFO order.
        map.insert("0000_second".to_owned(), 20u64);
        assert_eq!(map.len(), 2);
        assert_eq!(map.get("0000_second"), Some(&20));

        // Removing an entry keeps order queue synchronized.
        assert_eq!(map.remove("0000_second"), Some(20));
        assert_eq!(map.len(), 1);
        map.insert("aaaa_fourth".to_owned(), 4u64);
        assert_eq!(map.len(), 2);
        assert_eq!(map.get("8888_third"), Some(&3));
        assert_eq!(map.get("aaaa_fourth"), Some(&4));
    }
}
