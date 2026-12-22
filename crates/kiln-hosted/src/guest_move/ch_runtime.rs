//! Cloud Hypervisor Unix-socket runtime adapter for `kiln-hosted`'s
//! [`GuestRuntimePort`], carrying BLAKE3-verified snapshots, host-agnostic
//! [`GuestOverlayEndpoint`] rebinds, and zero-loss [`CodingAgentSessionHandoff`]
//! bundles across pause -> snapshot -> transfer -> restore -> resume -> retire.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use kiln_fleet_core::guest_move::{
    CodingAgentSessionHandoff, DestinationPlacementGrant, GuestMoveEffect, GuestMovePlan,
    GuestMoveReconcileObservation, GuestMoveStepKind, GuestOverlayEndpoint, ReconnectConfirmation,
};
use kiln_types::ContentId;
use serde::{Deserialize, Serialize};

use super::lattice_reconnect::{RawHttpReply, TransportError, send_unix_socket_http};
use super::{GuestRuntimePort, StepReply};

pub const DEFAULT_HOSTED_CH_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_HOSTED_CH_RESPONSE_BYTES: usize = 64 * 1_024;
pub const MAX_HOSTED_SNAPSHOT_BYTES: u64 = 512 * 1_024 * 1_024;
pub const MAX_HOSTED_SNAPSHOT_FILES: usize = 256;
pub const MAX_HOSTED_HANDOFF_BYTES: u64 = 1_048_576;
pub const CODING_AGENT_HANDOFF_FILENAME: &str = "coding-agent-handoff.json";

const SNAPSHOT_IO_CHUNK_BYTES: usize = 64 * 1_024;
const SNAPSHOT_DIGEST_DOMAIN: &[u8] = b"kiln.hosted-guest-checkpoint.v1\0";

/// Configured Cloud Hypervisor runtime endpoint for one hosted machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostedCloudHypervisorEndpoint {
    pub machine: String,
    pub api_socket: PathBuf,
    pub snapshot_dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_interface: Option<String>,
}

/// Real Cloud Hypervisor `GuestRuntimePort` speaking bounded HTTP/1.1 over
/// `#[cfg(unix)]` Unix domain sockets with BLAKE3 checkpoint verification,
/// host-agnostic overlay identity rebinds, and zero-loss coding-agent session
/// handoff verification.
#[derive(Clone, Debug)]
pub struct CloudHypervisorHostedRuntime {
    endpoints: BTreeMap<String, HostedCloudHypervisorEndpoint>,
    io_timeout: Duration,
    max_response_bytes: usize,
    checkpoints: BTreeMap<String, ContentId>,
    handoffs: BTreeMap<String, CodingAgentSessionHandoff>,
    verified_destination_handoffs: BTreeMap<String, CodingAgentSessionHandoff>,
    overlays: BTreeMap<String, GuestOverlayEndpoint>,
    rebound_overlays: BTreeMap<String, GuestOverlayEndpoint>,
    pause_started: BTreeMap<String, Instant>,
    freeze_durations_ms: BTreeMap<String, u64>,
}

impl CloudHypervisorHostedRuntime {
    /// Construct a hosted Cloud Hypervisor runtime from explicit machine endpoints.
    pub fn new(
        endpoints: impl IntoIterator<Item = HostedCloudHypervisorEndpoint>,
    ) -> Result<Self, String> {
        let mut map = BTreeMap::new();
        for ep in endpoints {
            if ep.machine.trim().is_empty() || ep.machine.chars().any(char::is_control) {
                return Err("guest_move_config: endpoint machine must be non-empty".to_owned());
            }
            validate_clean_path(&ep.api_socket, "api_socket")?;
            validate_clean_path(&ep.snapshot_dir, "snapshot_dir")?;
            if map.contains_key(&ep.machine) {
                return Err(format!(
                    "guest_move_config: duplicate endpoint for machine '{}'",
                    ep.machine
                ));
            }
            map.insert(ep.machine.clone(), ep);
        }
        Ok(Self {
            endpoints: map,
            io_timeout: DEFAULT_HOSTED_CH_TIMEOUT,
            max_response_bytes: MAX_HOSTED_CH_RESPONSE_BYTES,
            checkpoints: BTreeMap::new(),
            handoffs: BTreeMap::new(),
            verified_destination_handoffs: BTreeMap::new(),
            overlays: BTreeMap::new(),
            rebound_overlays: BTreeMap::new(),
            pause_started: BTreeMap::new(),
            freeze_durations_ms: BTreeMap::new(),
        })
    }

    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.io_timeout = timeout;
        self
    }

    /// Attach a sealed [`CodingAgentSessionHandoff`] to transport atomically
    /// with the checkpoint for `handoff.session` and verify before destination resume.
    #[must_use]
    pub fn with_coding_agent_handoff(mut self, handoff: CodingAgentSessionHandoff) -> Self {
        self.handoffs
            .insert(handoff.session.as_str().to_owned(), handoff);
        self
    }

    /// Register the current [`GuestOverlayEndpoint`] attached to a running guest.
    #[must_use]
    pub fn with_overlay_endpoint(
        mut self,
        session: &ContentId,
        overlay: GuestOverlayEndpoint,
    ) -> Self {
        self.overlays.insert(session.as_str().to_owned(), overlay);
        self
    }

    /// Read back the destination-verified coding-agent handoff for `move_id`.
    #[must_use]
    pub fn verified_destination_handoff(
        &self,
        move_id: &ContentId,
    ) -> Option<&CodingAgentSessionHandoff> {
        self.verified_destination_handoffs.get(move_id.as_str())
    }

    /// Read back the destination-rebound overlay endpoint for `move_id`.
    #[must_use]
    pub fn rebound_overlay_endpoint(&self, move_id: &ContentId) -> Option<&GuestOverlayEndpoint> {
        self.rebound_overlays.get(move_id.as_str())
    }

    /// Measured guest freeze duration (ms) from `vm.pause` start until destination `vm.resume`.
    #[must_use]
    pub fn last_freeze_duration_ms(&self, move_id: &ContentId) -> Option<u64> {
        self.freeze_durations_ms.get(move_id.as_str()).copied()
    }

    fn endpoint(&self, machine: &str) -> Result<&HostedCloudHypervisorEndpoint, String> {
        self.endpoints.get(machine).ok_or_else(|| {
            format!(
                "guest_move_unsupported: no Cloud Hypervisor endpoint configured for '{machine}'"
            )
        })
    }

    fn call_ch(
        &self,
        machine: &str,
        method: &str,
        target_path: &str,
        json_body: Option<&[u8]>,
    ) -> Result<Result<RawHttpReply, StepReply<ContentId>>, String> {
        let ep = self.endpoint(machine)?;
        match send_unix_socket_http(
            &ep.api_socket,
            method,
            target_path,
            json_body,
            self.io_timeout,
            self.max_response_bytes,
        ) {
            Ok(resp) if (200..=299).contains(&resp.status) => Ok(Ok(resp)),
            Ok(resp) => {
                let preview = String::from_utf8_lossy(&resp.body);
                let trimmed = preview.trim();
                let cause = if trimmed.is_empty() {
                    format!(
                        "cloud-hypervisor {method} {target_path} on '{machine}' HTTP {}",
                        resp.status
                    )
                } else {
                    format!(
                        "cloud-hypervisor {method} {target_path} on '{machine}' HTTP {}: {trimmed}",
                        resp.status
                    )
                };
                Ok(Err(StepReply::Failed { cause }))
            }
            Err(TransportError::BeforeSend(cause)) => Ok(Err(StepReply::Failed { cause })),
            Err(TransportError::AfterSend(cause)) => Ok(Err(StepReply::LostReply { cause })),
        }
    }
}

impl GuestRuntimePort for CloudHypervisorHostedRuntime {
    fn pause_source(
        &mut self,
        _effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
    ) -> Result<StepReply<ContentId>, String> {
        self.pause_started
            .insert(plan.identity.as_str().to_owned(), Instant::now());
        match self.call_ch(&plan.source_host, "PUT", "/api/v1/vm.pause", None)? {
            Ok(resp) => Ok(StepReply::Confirmed(derive_evidence(
                "kiln.hosted.ch.pause.v1",
                &[
                    plan.identity.as_str(),
                    &plan.source_host,
                    &resp.status.to_string(),
                ],
            )?)),
            Err(reply) => Ok(reply),
        }
    }

    fn capture_checkpoint(
        &mut self,
        _effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
    ) -> Result<StepReply<ContentId>, String> {
        let ep = self.endpoint(&plan.source_host)?.clone();
        let snap_dir = safe_move_dir(&ep.snapshot_dir, plan.identity.as_str())?;
        std::fs::create_dir_all(&snap_dir).map_err(|e| {
            format!(
                "guest_move_checkpoint: cannot create source snapshot dir {}: {e}",
                snap_dir.display()
            )
        })?;
        let body = serde_json::to_vec(&serde_json::json!({
            "destination_url": format!("file://{}", snap_dir.display()),
        }))
        .map_err(|e| e.to_string())?;
        if let Err(reply) =
            self.call_ch(&plan.source_host, "PUT", "/api/v1/vm.snapshot", Some(&body))?
        {
            return Ok(reply);
        }

        // Seal coding-agent session handoff atomically inside the snapshot directory.
        if let Some(handoff) = self.handoffs.get(plan.request.session.as_str()) {
            if let Err(diag) = handoff.verify_against_plan(plan) {
                return Ok(StepReply::Failed {
                    cause: format!("{}: {}", diag.code, diag.message),
                });
            }
            let encoded = serde_json::to_vec_pretty(handoff).map_err(|e| e.to_string())?;
            let handoff_path = snap_dir.join(CODING_AGENT_HANDOFF_FILENAME);
            refuse_symlink_if_present(&handoff_path)?;
            std::fs::write(&handoff_path, encoded).map_err(|e| {
                format!(
                    "guest_move_checkpoint: cannot write coding-agent handoff {}: {e}",
                    handoff_path.display()
                )
            })?;
        }

        let digest = match hash_snapshot_directory(&snap_dir) {
            Ok(digest) => digest,
            Err(cause) => return Ok(StepReply::Failed { cause }),
        };
        self.checkpoints
            .insert(plan.identity.as_str().to_owned(), digest.clone());
        Ok(StepReply::Confirmed(digest))
    }

    fn transfer_checkpoint(
        &mut self,
        _effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        checkpoint: &ContentId,
    ) -> Result<StepReply<ContentId>, String> {
        let src_ep = self.endpoint(&plan.source_host)?.clone();
        let dst_ep = self.endpoint(&plan.request.destination)?.clone();
        let src_dir = safe_move_dir(&src_ep.snapshot_dir, plan.identity.as_str())?;
        let dst_dir = safe_move_dir(&dst_ep.snapshot_dir, plan.identity.as_str())?;

        let source_digest = match hash_snapshot_directory(&src_dir) {
            Ok(d) => d,
            Err(cause) => return Ok(StepReply::Failed { cause }),
        };
        if &source_digest != checkpoint {
            return Ok(StepReply::Failed {
                cause: format!(
                    "guest_move_checkpoint_tampered: source digest mismatch (expected {}, observed {})",
                    checkpoint.as_str(),
                    source_digest.as_str()
                ),
            });
        }

        refuse_symlink_if_present(&dst_ep.snapshot_dir)?;
        std::fs::create_dir_all(&dst_ep.snapshot_dir).map_err(|e| e.to_string())?;
        let stage_dir = dst_ep.snapshot_dir.join(format!(
            ".{}.stage.{}",
            plan.identity.as_str(),
            std::process::id()
        ));
        remove_dir_no_symlink(&stage_dir)?;
        std::fs::create_dir_all(&stage_dir).map_err(|e| e.to_string())?;

        let copy_res = copy_snapshot_files(&src_dir, &stage_dir).and_then(|()| {
            let staged_digest = hash_snapshot_directory(&stage_dir)?;
            if &staged_digest != checkpoint {
                return Err(format!(
                    "guest_move_checkpoint_tampered: staged digest mismatch (expected {}, observed {})",
                    checkpoint.as_str(),
                    staged_digest.as_str()
                ));
            }
            remove_dir_no_symlink(&dst_dir)?;
            std::fs::rename(&stage_dir, &dst_dir).map_err(|e| e.to_string())?;
            Ok(staged_digest)
        });
        match copy_res {
            Ok(digest) => Ok(StepReply::Confirmed(digest)),
            Err(cause) => {
                let _ = remove_dir_no_symlink(&stage_dir);
                Ok(StepReply::Failed { cause })
            }
        }
    }

    fn restore_destination(
        &mut self,
        _effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<StepReply<ContentId>, String> {
        let dst_ep = self.endpoint(&plan.request.destination)?.clone();
        let dst_dir = safe_move_dir(&dst_ep.snapshot_dir, plan.identity.as_str())?;

        // Fail closed if checkpoint receipt is absent or destination digest altered before restore.
        let Some(expected_digest) = self.checkpoints.get(plan.identity.as_str()) else {
            return Ok(StepReply::Failed {
                cause: format!(
                    "guest_move_checkpoint_missing: no recorded checkpoint digest for move {}",
                    plan.identity.as_str()
                ),
            });
        };
        let observed = match hash_snapshot_directory(&dst_dir) {
            Ok(d) => d,
            Err(cause) => return Ok(StepReply::Failed { cause }),
        };
        if &observed != expected_digest {
            return Ok(StepReply::Failed {
                cause: format!(
                    "guest_move_checkpoint_tampered: destination altered before restore (expected {}, observed {})",
                    expected_digest.as_str(),
                    observed.as_str()
                ),
            });
        }

        // Verify coding-agent session handoff before resuming destination guest.
        let handoff_path = dst_dir.join(CODING_AGENT_HANDOFF_FILENAME);
        if let Some(decoded) = match read_bounded_handoff_if_present(&handoff_path) {
            Ok(opt) => opt,
            Err(cause) => return Ok(StepReply::Failed { cause }),
        } {
            if let Err(diag) = decoded.verify_against_plan(plan) {
                return Ok(StepReply::Failed {
                    cause: format!("{}: {}", diag.code, diag.message),
                });
            }
            self.verified_destination_handoffs
                .insert(plan.identity.as_str().to_owned(), decoded);
        }

        // Re-bind host-agnostic overlay identity cleanly onto the destination host.
        if let Some(src_overlay) = self.overlays.get(plan.request.session.as_str()) {
            let dest_iface = dst_ep
                .overlay_interface
                .as_deref()
                .unwrap_or("overlay-vsock0");
            let rebound = match src_overlay.rebind_for_destination(
                &plan.request.destination,
                grant.destination_placement_version,
                grant.fence,
                dest_iface,
            ) {
                Ok(ep) => ep,
                Err(diag) => {
                    return Ok(StepReply::Failed {
                        cause: format!("{}: {}", diag.code, diag.message),
                    });
                }
            };
            self.rebound_overlays
                .insert(plan.identity.as_str().to_owned(), rebound);
        }

        let restore_body = serde_json::to_vec(&serde_json::json!({
            "source_url": format!("file://{}", dst_dir.display()),
        }))
        .map_err(|e| e.to_string())?;
        let restore_status = match self.call_ch(
            &plan.request.destination,
            "PUT",
            "/api/v1/vm.restore",
            Some(&restore_body),
        )? {
            Ok(resp) => resp.status,
            Err(reply) => return Ok(reply),
        };

        let resume_status =
            match self.call_ch(&plan.request.destination, "PUT", "/api/v1/vm.resume", None)? {
                Ok(resp) => resp.status,
                Err(reply) => {
                    let _ = self.call_ch(
                        &plan.request.destination,
                        "PUT",
                        "/api/v1/vm.shutdown",
                        None,
                    );
                    return Ok(reply);
                }
            };

        if let Some(started) = self.pause_started.remove(plan.identity.as_str()) {
            let freeze_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            self.freeze_durations_ms
                .insert(plan.identity.as_str().to_owned(), freeze_ms);
        }

        Ok(StepReply::Confirmed(derive_evidence(
            "kiln.hosted.ch.restore.v1",
            &[
                plan.identity.as_str(),
                &plan.request.destination,
                &format!("{restore_status}:{resume_status}"),
            ],
        )?))
    }

    fn retire_source(
        &mut self,
        _effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        _grant: &DestinationPlacementGrant,
        _reconnect: &ReconnectConfirmation,
    ) -> Result<StepReply<ContentId>, String> {
        let src_ep = self.endpoint(&plan.source_host)?.clone();
        let shutdown_status =
            match self.call_ch(&plan.source_host, "PUT", "/api/v1/vm.shutdown", None)? {
                Ok(resp) => resp.status,
                Err(reply) => return Ok(reply),
            };
        let src_dir = safe_move_dir(&src_ep.snapshot_dir, plan.identity.as_str())?;
        remove_dir_no_symlink(&src_dir).map_err(|e| {
            format!(
                "guest_move_retire: cannot clean source snapshot {}: {e}",
                src_dir.display()
            )
        })?;
        self.checkpoints.remove(plan.identity.as_str());
        Ok(StepReply::Confirmed(derive_evidence(
            "kiln.hosted.ch.retire.v1",
            &[
                plan.identity.as_str(),
                &plan.source_host,
                &shutdown_status.to_string(),
            ],
        )?))
    }

    fn read_native_step(
        &self,
        plan: &GuestMovePlan,
        step: GuestMoveStepKind,
    ) -> Result<GuestMoveReconcileObservation, String> {
        let host = match step {
            GuestMoveStepKind::Pause
            | GuestMoveStepKind::Checkpoint
            | GuestMoveStepKind::RetireSource => &plan.source_host,
            GuestMoveStepKind::Transfer
            | GuestMoveStepKind::Restore
            | GuestMoveStepKind::Reconnect => &plan.request.destination,
        };
        match self.call_ch(host, "GET", "/api/v1/vm.info", None)? {
            Ok(resp) => Ok(GuestMoveReconcileObservation::Observed {
                evidence: derive_evidence(
                    "kiln.hosted.ch.reconcile.v1",
                    &[
                        plan.identity.as_str(),
                        step.as_str(),
                        &resp.status.to_string(),
                    ],
                )?,
            }),
            Err(StepReply::Failed { cause } | StepReply::LostReply { cause }) => {
                Ok(GuestMoveReconcileObservation::StillUnknown { cause })
            }
            Err(StepReply::Confirmed(evidence)) => {
                Ok(GuestMoveReconcileObservation::Observed { evidence })
            }
        }
    }
}

fn validate_clean_path(path: &Path, label: &str) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!(
            "guest_move_path: {label} {} must be absolute",
            path.display()
        ));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!(
            "guest_move_path: {label} {} contains traversal component",
            path.display()
        ));
    }
    Ok(())
}

fn refuse_symlink_if_present(path: &Path) -> Result<(), String> {
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(format!(
            "guest_move_path: refusing symlink at {}",
            path.display()
        ));
    }
    Ok(())
}

fn remove_dir_no_symlink(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "guest_move_path: refusing to remove symlink at {}",
                    path.display()
                ));
            }
            if !meta.file_type().is_dir() {
                return Err(format!(
                    "guest_move_path: refusing to remove non-directory at {}",
                    path.display()
                ));
            }
            std::fs::remove_dir_all(path).map_err(|e| e.to_string())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!(
            "guest_move_path: cannot inspect {}: {err}",
            path.display()
        )),
    }
}

fn safe_move_dir(root: &Path, move_id: &str) -> Result<PathBuf, String> {
    validate_clean_path(root, "snapshot_dir")?;
    refuse_symlink_if_present(root)?;
    if !kiln_types::is_hex64(move_id) {
        return Err(format!("guest_move_invalid_id: {move_id}"));
    }
    let dir = root.join(move_id);
    if dir.parent() != Some(root) {
        return Err("guest_move_path: move dir escaped snapshot root".to_owned());
    }
    refuse_symlink_if_present(&dir)?;
    Ok(dir)
}

fn read_bounded_handoff_if_present(
    handoff_path: &Path,
) -> Result<Option<CodingAgentSessionHandoff>, String> {
    let meta = match std::fs::symlink_metadata(handoff_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(format!(
                "coding_agent_handoff_read: cannot inspect {}: {err}",
                handoff_path.display()
            ));
        }
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(format!(
            "coding_agent_handoff_read: refusing non-regular or symlink handoff {}",
            handoff_path.display()
        ));
    }
    if meta.len() > MAX_HOSTED_HANDOFF_BYTES {
        return Err(format!(
            "coding_agent_handoff_read: handoff size {} exceeds max {MAX_HOSTED_HANDOFF_BYTES}",
            meta.len()
        ));
    }
    let file = std::fs::File::open(handoff_path).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    file.take(MAX_HOSTED_HANDOFF_BYTES.saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    if u64::try_from(raw.len()).unwrap_or(u64::MAX) > MAX_HOSTED_HANDOFF_BYTES {
        return Err(format!(
            "coding_agent_handoff_read: handoff exceeded max {MAX_HOSTED_HANDOFF_BYTES} bytes"
        ));
    }
    let decoded: CodingAgentSessionHandoff = serde_json::from_slice(&raw)
        .map_err(|err| format!("coding_agent_handoff_malformed: {err}"))?;
    Ok(Some(decoded))
}

fn derive_evidence(domain: &str, parts: &[&str]) -> Result<ContentId, String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain.as_bytes());
    hasher.update(&[0]);
    for part in parts {
        hasher.update(&(part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    ContentId::from_blake3_hex(hasher.finalize().to_hex().to_string()).map_err(|e| format!("{e:?}"))
}

fn collect_regular_snapshot_entries(dir: &Path) -> Result<Vec<(String, PathBuf, u64)>, String> {
    let dir_meta = std::fs::symlink_metadata(dir).map_err(|e| {
        format!(
            "guest_move_checkpoint: cannot inspect snapshot dir {}: {e}",
            dir.display()
        )
    })?;
    if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
        return Err(format!(
            "guest_move_checkpoint: snapshot dir {} must be a regular directory",
            dir.display()
        ));
    }
    let mut entries = Vec::new();
    let rd = std::fs::read_dir(dir).map_err(|e| {
        format!(
            "guest_move_checkpoint: cannot read snapshot dir {}: {e}",
            dir.display()
        )
    })?;
    for item in rd {
        let entry = item.map_err(|e| e.to_string())?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(format!(
                "guest_move_checkpoint: refusing non-regular or symlink file {}",
                path.display()
            ));
        }
        if entries.len() >= MAX_HOSTED_SNAPSHOT_FILES {
            return Err(format!(
                "guest_move_checkpoint: snapshot file count exceeds {MAX_HOSTED_SNAPSHOT_FILES}"
            ));
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        entries.push((name, path, meta.len()));
    }
    if entries.is_empty() {
        return Err("guest_move_checkpoint: snapshot directory is empty".to_owned());
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

fn hash_snapshot_directory(dir: &Path) -> Result<ContentId, String> {
    let entries = collect_regular_snapshot_entries(dir)?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(SNAPSHOT_DIGEST_DOMAIN);
    let mut total_bytes: u64 = 0;
    let mut buf = [0u8; SNAPSHOT_IO_CHUNK_BYTES];
    for (name, path, declared_len) in entries {
        if total_bytes.saturating_add(declared_len) > MAX_HOSTED_SNAPSHOT_BYTES {
            return Err(
                "guest_move_checkpoint: snapshot exceeds MAX_HOSTED_SNAPSHOT_BYTES".to_owned(),
            );
        }
        let mut file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
        hasher.update(&(name.len() as u64).to_be_bytes());
        hasher.update(name.as_bytes());
        hasher.update(&declared_len.to_be_bytes());
        let mut observed_file_bytes: u64 = 0;
        loop {
            let n = file.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            let n_u64 = u64::try_from(n).map_err(|_| "chunk len overflow".to_owned())?;
            observed_file_bytes = observed_file_bytes.saturating_add(n_u64);
            total_bytes = total_bytes.saturating_add(n_u64);
            if total_bytes > MAX_HOSTED_SNAPSHOT_BYTES {
                return Err(
                    "guest_move_checkpoint: snapshot exceeds MAX_HOSTED_SNAPSHOT_BYTES".to_owned(),
                );
            }
            let slice = buf
                .get(..n)
                .ok_or_else(|| "snapshot chunk slice bounds error".to_owned())?;
            hasher.update(slice);
        }
        if observed_file_bytes != declared_len {
            return Err(format!(
                "guest_move_checkpoint: file '{}' length changed during streaming hash ({observed_file_bytes} != {declared_len})",
                name
            ));
        }
    }
    ContentId::from_blake3_hex(hasher.finalize().to_hex().to_string()).map_err(|e| format!("{e:?}"))
}

fn copy_snapshot_files(src_dir: &Path, dst_dir: &Path) -> Result<(), String> {
    let entries = collect_regular_snapshot_entries(src_dir)?;
    let mut total_bytes: u64 = 0;
    let mut buf = [0u8; SNAPSHOT_IO_CHUNK_BYTES];
    for (name, src_path, declared_len) in entries {
        if total_bytes.saturating_add(declared_len) > MAX_HOSTED_SNAPSHOT_BYTES {
            return Err(
                "guest_move_transfer: snapshot exceeds MAX_HOSTED_SNAPSHOT_BYTES".to_owned(),
            );
        }
        let target = dst_dir.join(&name);
        refuse_symlink_if_present(&target)?;
        let mut src_file = std::fs::File::open(&src_path).map_err(|e| e.to_string())?;
        let mut dst_file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|e| {
                format!(
                    "guest_move_transfer: cannot create destination file {}: {e}",
                    target.display()
                )
            })?;
        let mut copied: u64 = 0;
        loop {
            let n = src_file.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            let n_u64 = u64::try_from(n).map_err(|_| "copy chunk len overflow".to_owned())?;
            copied = copied.saturating_add(n_u64);
            total_bytes = total_bytes.saturating_add(n_u64);
            if total_bytes > MAX_HOSTED_SNAPSHOT_BYTES {
                return Err(
                    "guest_move_transfer: snapshot exceeds MAX_HOSTED_SNAPSHOT_BYTES".to_owned(),
                );
            }
            let slice = buf
                .get(..n)
                .ok_or_else(|| "copy slice bounds error".to_owned())?;
            dst_file.write_all(slice).map_err(|e| e.to_string())?;
        }
        if copied != declared_len {
            return Err(format!(
                "guest_move_transfer: file '{}' length changed during copy ({copied} != {declared_len})",
                name
            ));
        }
        dst_file.sync_all().map_err(|e| e.to_string())?;
    }
    Ok(())
}
