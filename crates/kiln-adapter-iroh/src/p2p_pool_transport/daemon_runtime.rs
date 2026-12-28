use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iroh::{Endpoint, EndpointId};
use onix_fleet_wire_core::hex::blake3_hash_hex;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Notify};
use tokio::task::JoinSet;
use tokio::time::timeout;

use super::client::{P2pPoolClient, PeerDialTarget, PoolPeer, QuorumBuildCoordinator};
use super::daemon_config::{P2pPoolAdmissionMode, P2pPoolDaemonConfig, read_system_entropy_32};
use super::daemon_hook_rpc::link_code_error_code;
use super::protocol::P2pPoolError;
use super::state::{P2pPoolState, PoolClock, RegisteredPeerRecord};

#[derive(Clone, Debug)]
pub(super) struct DaemonPeerEntry {
    pub(super) key: String,
    pub(super) builder_id: String,
    pub(super) owner_id: String,
    pub(super) endpoint_id: Option<EndpointId>,
    pub(super) target: Option<PeerDialTarget>,
    pub(super) pools: BTreeSet<String>,
    pub(super) systems: BTreeSet<String>,
    pub(super) features: BTreeSet<String>,
    pub(super) speed_milli: u64,
    pub(super) physical_cores: u32,
    pub(super) free_slots: u32,
    pub(super) builder_uri: String,
    pub(super) ed25519_pubkey_hex: Option<String>,
    pub(super) reachable: bool,
}

#[derive(Clone, Debug)]
pub(super) struct StoredHookAttestation {
    pub(super) builder_key_id: String,
    pub(super) drv_hash_hex: String,
    pub(super) output_digest_hex: String,
    pub(super) signature_verified: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct HookLinkCodeRecord {
    pub(super) code: String,
    pub(super) pool: String,
    pub(super) created_at_unix: u64,
    pub(super) expires_at_unix: u64,
    pub(super) redeemed_by: Option<String>,
    pub(super) revoked: bool,
}

#[derive(Debug)]
pub(super) struct DaemonRuntimeState {
    pub(super) peers: BTreeMap<String, DaemonPeerEntry>,
    pub(super) manual_quarantined: BTreeSet<String>,
    pub(super) hook_results: BTreeMap<String, Vec<StoredHookAttestation>>,
    pub(super) hook_link_codes: BTreeMap<String, HookLinkCodeRecord>,
    pub(super) built_by: BTreeMap<String, BTreeSet<String>>,
    pub(super) local_speed_milli: u64,
}

/// Request schema for `kiln pool` Unix-socket RPC (`"kind"` tag).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum DaemonKilnSocketRequest {
    PoolStatus,
    ProbePeers,
    LinkCreate {
        member_id: String,
        device_key: String,
    },
    LinkRedeem {
        code: String,
        device_key: String,
    },
    LinkRevoke {
        member_id: String,
        device_key: Option<String>,
    },
    QuarantineList,
    BuildDispatch {
        drv_hash: String,
        drv_path: String,
        #[serde(default)]
        nar_input_bytes: Vec<u8>,
        #[serde(default)]
        include_nar_bytes: bool,
    },
    Shutdown,
}

/// Verified build dispatch report returned over Unix socket for `{"kind":"build_dispatch"}`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DaemonBuildDispatchReport {
    pub drv_hash: String,
    pub drv_path: String,
    pub output_path: String,
    pub blake3_digest: String,
    pub verified_builders: Vec<String>,
    pub nar_bytes_len: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nar_bytes: Option<Vec<u8>>,
}

/// Request schema for `mantle-p2p-hook` Unix-socket RPC (`"op"` tag).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub(super) enum DaemonHookRpcRequest {
    Status,
    HookRoute {
        client_id: String,
        member: String,
        pool: String,
        system: String,
        drv_path: String,
        required_features: Vec<String>,
        quorum_required: u8,
    },
    QuarantinePeers {
        peers: Vec<String>,
        reason: String,
    },
    RecordAdmissionSuccess {
        drv_path: String,
        workers: Vec<String>,
        member: String,
        pool: String,
        cpu_secs: u64,
    },
    RegisterPeer {
        worker_id: String,
        owner_member: String,
        pools: Vec<String>,
        systems: Vec<String>,
        features: Vec<String>,
        speed_milli: u64,
        physical_cores: u32,
        free_slots: u32,
        builder_uri: Option<String>,
        ed25519_pubkey_hex: Option<String>,
    },
    RecordResult {
        drv_path: String,
        builder_key_id: String,
        output_digest_hex: String,
        signature_hex: Option<String>,
        signature_verified: Option<bool>,
        drv_hash_hex: Option<String>,
    },
    LinkCreate {
        pool: Option<String>,
        ttl_secs: Option<u64>,
    },
    LinkRedeem {
        code: String,
        peer: String,
    },
    LinkRevoke {
        code: String,
    },
    ObserveSpeed {
        sample_speed_milli: u64,
    },
    Shutdown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub(super) enum DaemonHookRpcResponse {
    Ok { payload: serde_json::Value },
    Error { message: String },
}

#[derive(Clone, Debug)]
pub(super) struct DaemonShared {
    pub(super) config: P2pPoolDaemonConfig,
    pub(super) endpoint: Endpoint,
    pub(super) pool_state: Arc<Mutex<P2pPoolState>>,
    pub(super) coordinator: QuorumBuildCoordinator,
    pub(super) runtime: Arc<Mutex<DaemonRuntimeState>>,
    pub(super) clock: PoolClock,
    pub(super) shutdown_flag: Arc<AtomicBool>,
    pub(super) shutdown_notify: Arc<Notify>,
}

impl DaemonShared {
    pub(super) async fn all_quarantined_set(&self) -> BTreeSet<String> {
        let mut set = self
            .coordinator
            .quarantine_snapshot()
            .await
            .quarantined_builders()
            .clone();
        let manual = self.runtime.lock().await.manual_quarantined.clone();
        set.extend(manual);
        let state_q = self
            .pool_state
            .lock()
            .await
            .quarantine()
            .quarantined_builders()
            .clone();
        set.extend(state_q);
        set
    }

    pub(super) async fn sync_coordinator_into_pool_state(
        &self,
        extra_members: impl IntoIterator<Item = String>,
    ) {
        let q = self.coordinator.quarantine_snapshot().await;
        let ledger = self.coordinator.credit_ledger_snapshot().await;
        let mut state = self.pool_state.lock().await;
        state.sync_quarantine(q);
        state.sync_credit_ledger(ledger, extra_members);
    }

    /// Concurrently probe all configured Iroh peers with `P2pPoolRequest::PoolStatus` over live
    /// Iroh QUIC and update peer reachability, remote `builder_id`/`owner_id`, and `P2pPoolState`.
    pub(super) async fn probe_peers(&self) -> usize {
        let candidates: Vec<(String, EndpointId, PeerDialTarget)> = {
            let guard = self.runtime.lock().await;
            guard
                .peers
                .values()
                .filter_map(|entry| {
                    let ep = entry.endpoint_id?;
                    let target = entry.target.clone()?;
                    Some((entry.key.clone(), ep, target))
                })
                .collect()
        };
        if candidates.is_empty() {
            return 0;
        }

        let probe_client = P2pPoolClient::with_dialer(self.coordinator.client().dialer().clone())
            .with_rpc_timeout(self.config.peer_probe_timeout);
        let probe_timeout = self.config.peer_probe_timeout;

        let mut join_set = JoinSet::new();
        for (key, ep, target) in candidates {
            let client = probe_client.clone();
            join_set.spawn(async move {
                let res = timeout(probe_timeout, client.pool_status(&target)).await;
                (key, ep, res)
            });
        }

        let mut reachable_count = 0usize;
        let mut updates = Vec::new();
        while let Some(joined) = join_set.join_next().await {
            let Ok((key, ep, res)) = joined else {
                continue;
            };
            match res {
                Ok(Ok(snapshot)) => {
                    reachable_count = reachable_count.saturating_add(1);
                    updates.push((key, ep, Some(snapshot)));
                }
                _ => {
                    updates.push((key, ep, None));
                }
            }
        }

        let mut registered_records = Vec::new();
        {
            let mut guard = self.runtime.lock().await;
            for (key, ep, snapshot) in updates {
                if let Some(entry) = guard.peers.get_mut(&key) {
                    if let Some(snap) = snapshot {
                        entry.reachable = true;
                        if !snap.builder_id.is_empty() {
                            entry.builder_id = snap.builder_id;
                        }
                        if !snap.owner_id.is_empty() {
                            entry.owner_id = snap.owner_id;
                        }
                        entry.physical_cores = u32::from(snap.lending_cap.cpus.max(1));
                        entry.free_slots = u32::from(snap.lending_cap.max_jobs.max(1));
                        registered_records.push(RegisteredPeerRecord {
                            builder_id: entry.builder_id.clone(),
                            owner_id: entry.owner_id.clone(),
                            endpoint_id: ep,
                        });
                    } else {
                        entry.reachable = false;
                    }
                }
            }
        }

        if !registered_records.is_empty() {
            let mut state = self.pool_state.lock().await;
            for rec in registered_records {
                state.register_peer(rec);
            }
        }

        reachable_count
    }

    pub(super) async fn eligible_live_iroh_peers(
        &self,
        system_filter: Option<&str>,
        required_features: &[String],
        trusted_only: bool,
    ) -> Vec<PoolPeer> {
        let quarantined = self.all_quarantined_set().await;
        let guard = self.runtime.lock().await;
        guard
            .peers
            .values()
            .filter(|entry| entry.reachable && entry.target.is_some())
            .filter(|entry| !quarantined.contains(&entry.builder_id))
            .filter(|entry| {
                entry
                    .endpoint_id
                    .is_none_or(|ep| !quarantined.contains(&ep.to_string()))
            })
            .filter(|entry| {
                system_filter
                    .is_none_or(|sys| entry.systems.is_empty() || entry.systems.contains(sys))
            })
            .filter(|entry| {
                required_features
                    .iter()
                    .all(|feat| entry.features.contains(feat))
            })
            .filter(|entry| {
                if !trusted_only {
                    return true;
                }
                self.config.trusted_builder_keys.contains(&entry.builder_id)
                    || entry.endpoint_id.is_some_and(|ep| {
                        let ep_hex = ep.to_string();
                        self.config.trusted_builder_keys.contains(&ep_hex)
                            || self
                                .config
                                .trusted_builder_keys
                                .contains(&format!("iroh://{ep_hex}"))
                    })
            })
            .filter_map(|entry| {
                let target = entry.target.clone()?;
                Some(PoolPeer {
                    builder_id: entry.builder_id.clone(),
                    owner_id: entry.owner_id.clone(),
                    target,
                })
            })
            .collect()
    }

    pub(super) async fn handle_unix_json_line(&self, raw_line: &str) -> String {
        let trimmed = raw_line.trim();
        let value: serde_json::Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                let resp = DaemonHookRpcResponse::Error {
                    message: format!("invalid RPC request JSON: {err}"),
                };
                return serde_json::to_string(&resp).unwrap_or_else(|_| {
                    "{\"status\":\"error\",\"message\":\"encode error\"}".to_owned()
                });
            }
        };

        if value.get("kind").is_some() {
            let resp = match serde_json::from_value::<DaemonKilnSocketRequest>(value) {
                Ok(req) => self.handle_kiln_request(req).await,
                Err(err) => serde_json::json!({
                    "kind": "error",
                    "code": "invalid_request",
                    "message": format!("invalid kiln pool request: {err}"),
                }),
            };
            serde_json::to_string(&resp).unwrap_or_else(|_| {
                "{\"kind\":\"error\",\"code\":\"internal\",\"message\":\"encode error\"}".to_owned()
            })
        } else {
            let resp = match serde_json::from_value::<DaemonHookRpcRequest>(value) {
                Ok(req) => self.handle_hook_request(req).await,
                Err(err) => DaemonHookRpcResponse::Error {
                    message: format!("invalid RPC request JSON: {err}"),
                },
            };
            serde_json::to_string(&resp).unwrap_or_else(|_| {
                "{\"status\":\"error\",\"message\":\"encode error\"}".to_owned()
            })
        }
    }

    async fn build_pool_status_json(&self, now_secs: u64) -> serde_json::Value {
        let quarantined = self.all_quarantined_set().await;
        let (builder_id, owner_id, lending_cap, credit_ledger, kiln_active_codes) = {
            let state = self.pool_state.lock().await;
            let snap = state.status_snapshot();
            let active = state.enrollment().active_code_count(now_secs);
            (
                snap.builder_id,
                snap.owner_id,
                snap.lending_cap,
                snap.credit_ledger,
                active,
            )
        };
        let (active_peers, hook_active_codes) = {
            let guard = self.runtime.lock().await;
            let peers: Vec<serde_json::Value> = guard
                .peers
                .values()
                .map(|peer| {
                    let ep_str = peer
                        .endpoint_id
                        .map(|ep| ep.to_string())
                        .unwrap_or_else(|| peer.builder_uri.clone());
                    serde_json::json!({
                        "builder_id": peer.builder_id,
                        "owner_id": peer.owner_id,
                        "endpoint_id": ep_str,
                        "quarantined": quarantined.contains(&peer.builder_id),
                        "reachable": peer.reachable,
                    })
                })
                .collect();
            let hook_active = guard
                .hook_link_codes
                .values()
                .filter(|rec| {
                    !rec.revoked && rec.redeemed_by.is_none() && now_secs <= rec.expires_at_unix
                })
                .count();
            (peers, hook_active)
        };
        let listen_addrs: Vec<String> = self
            .endpoint
            .bound_sockets()
            .into_iter()
            .map(|sock| sock.to_string())
            .collect();
        let quarantined_builders: Vec<String> = quarantined.into_iter().collect();
        serde_json::json!({
            "kind": "pool_status",
            "builder_id": builder_id,
            "owner_id": owner_id,
            "endpoint_id": self.endpoint.id().to_string(),
            "listen_addrs": listen_addrs,
            "executor": self.config.executor_kind.as_str(),
            "active_peers": active_peers,
            "quarantined_builders": quarantined_builders,
            "lending_cap": {
                "cpus": lending_cap.cpus,
                "memory_mib": lending_cap.memory_mib,
                "max_jobs": lending_cap.max_jobs,
                "systemd_cpu_quota_percent": lending_cap.systemd_cpu_quota_percent,
            },
            "credit_ledger": credit_ledger,
            "active_link_codes": kiln_active_codes.saturating_add(hook_active_codes),
        })
    }

    async fn handle_kiln_request(&self, req: DaemonKilnSocketRequest) -> serde_json::Value {
        let now_secs = self.clock.now_secs();
        match req {
            DaemonKilnSocketRequest::PoolStatus => self.build_pool_status_json(now_secs).await,
            DaemonKilnSocketRequest::ProbePeers => {
                let _ = self.probe_peers().await;
                self.build_pool_status_json(self.clock.now_secs()).await
            }
            DaemonKilnSocketRequest::QuarantineList => {
                let quarantined_builders: Vec<String> =
                    self.all_quarantined_set().await.into_iter().collect();
                serde_json::json!({
                    "kind": "quarantine_list",
                    "quarantined_builders": quarantined_builders,
                })
            }
            DaemonKilnSocketRequest::LinkCreate {
                member_id,
                device_key,
            } => {
                let nonce = match read_system_entropy_32() {
                    Ok(n) => n,
                    Err(err) => {
                        return serde_json::json!({
                            "kind": "error",
                            "code": "entropy_unavailable",
                            "message": err.to_string(),
                        });
                    }
                };
                let mut state = self.pool_state.lock().await;
                if state.enrollment().is_revoked(&member_id, &device_key) {
                    return serde_json::json!({
                        "kind": "error",
                        "code": "member_revoked",
                        "message": format!("member '{member_id}' or device '{device_key}' is revoked"),
                    });
                }
                if !state.enrollment().has_enrolled_devices(&member_id)
                    && let Err(err) = state.enroll_bootstrap_device(&member_id, &device_key)
                {
                    return serde_json::json!({
                        "kind": "error",
                        "code": link_code_error_code(err),
                        "message": err.to_string(),
                    });
                }
                if !state
                    .enrollment()
                    .is_device_authorized(&member_id, &device_key)
                {
                    return serde_json::json!({
                        "kind": "error",
                        "code": "unauthorized_device",
                        "message": format!(
                            "device '{device_key}' is not enrolled for member '{member_id}'"
                        ),
                    });
                }
                match state.issue_link_code(&member_id, &device_key, &nonce, now_secs) {
                    Ok(code) => serde_json::json!({
                        "kind": "link_created",
                        "token": code.token,
                        "member_id": code.member_id,
                        "issuer_device_key": code.issuer_device_key,
                        "issued_at_secs": code.issued_at_secs,
                        "expires_at_secs": code.expires_at_secs,
                    }),
                    Err(err) => serde_json::json!({
                        "kind": "error",
                        "code": link_code_error_code(err),
                        "message": err.to_string(),
                    }),
                }
            }
            DaemonKilnSocketRequest::LinkRedeem { code, device_key } => {
                let mut state = self.pool_state.lock().await;
                match state.redeem_link_code(&code, &device_key, now_secs) {
                    Ok(member_id) => serde_json::json!({
                        "kind": "link_redeemed",
                        "member_id": member_id,
                        "device_key": device_key,
                        "authorized": true,
                    }),
                    Err(err) => serde_json::json!({
                        "kind": "error",
                        "code": link_code_error_code(err),
                        "message": err.to_string(),
                    }),
                }
            }
            DaemonKilnSocketRequest::LinkRevoke {
                member_id,
                device_key,
            } => {
                let mut state = self.pool_state.lock().await;
                let scope = if let Some(ref dev) = device_key {
                    state.revoke_device(&member_id, dev);
                    "device"
                } else {
                    state.revoke_member(&member_id);
                    "member"
                };
                serde_json::json!({
                    "kind": "link_revoked",
                    "member_id": member_id,
                    "device_key": device_key,
                    "scope": scope,
                })
            }
            DaemonKilnSocketRequest::BuildDispatch {
                drv_hash,
                drv_path,
                nar_input_bytes,
                include_nar_bytes,
            } => {
                self.handle_kiln_build_dispatch(
                    &drv_hash,
                    &drv_path,
                    &nar_input_bytes,
                    include_nar_bytes,
                )
                .await
            }
            DaemonKilnSocketRequest::Shutdown => {
                self.shutdown_flag.store(true, Ordering::Release);
                self.shutdown_notify.notify_waiters();
                serde_json::json!({
                    "kind": "shutting_down",
                    "shutting_down": true,
                })
            }
        }
    }

    async fn handle_kiln_build_dispatch(
        &self,
        drv_hash: &str,
        drv_path: &str,
        nar_input_bytes: &[u8],
        include_nar_bytes: bool,
    ) -> serde_json::Value {
        let resolved_hash = if drv_hash.is_empty() {
            if !nar_input_bytes.is_empty() {
                blake3_hash_hex(nar_input_bytes)
            } else {
                blake3_hash_hex(drv_path.as_bytes())
            }
        } else {
            drv_hash.to_owned()
        };
        let trusted_only = self.config.admission_mode == P2pPoolAdmissionMode::TrustedFleet;
        let required = match self.config.admission_mode {
            P2pPoolAdmissionMode::Quorum => usize::from(self.config.quorum_min_builders.max(2)),
            P2pPoolAdmissionMode::TrustedFleet | P2pPoolAdmissionMode::ReplayVerified => 1,
        };

        let mut candidates = self.eligible_live_iroh_peers(None, &[], trusted_only).await;
        let distinct_owners = candidates
            .iter()
            .map(|p| p.owner_id.as_str())
            .collect::<BTreeSet<_>>()
            .len();
        if distinct_owners < required {
            let _ = self.probe_peers().await;
            candidates = self.eligible_live_iroh_peers(None, &[], trusted_only).await;
        }

        if self.config.admission_mode == P2pPoolAdmissionMode::Quorum {
            match self
                .coordinator
                .dispatch_quorum_build_with_min(
                    &candidates,
                    &resolved_hash,
                    drv_path,
                    nar_input_bytes,
                    required,
                )
                .await
            {
                Ok(res) => {
                    let members: Vec<String> =
                        candidates.iter().map(|p| p.owner_id.clone()).collect();
                    self.sync_coordinator_into_pool_state(members).await;
                    let nar_bytes_len = res.artifact.nar_bytes.len();
                    let mut obj = serde_json::json!({
                        "kind": "build_dispatched",
                        "drv_hash": resolved_hash,
                        "drv_path": drv_path,
                        "output_path": res.artifact.output_path,
                        "blake3_digest": res.blake3_digest,
                        "verified_builders": res.verified_builders,
                        "nar_bytes_len": nar_bytes_len,
                    });
                    if include_nar_bytes && let Some(map) = obj.as_object_mut() {
                        map.insert(
                            "nar_bytes".to_owned(),
                            serde_json::json!(res.artifact.nar_bytes),
                        );
                    }
                    obj
                }
                Err(P2pPoolError::EquivocationDetected {
                    builder_a,
                    builder_b,
                }) => {
                    self.sync_coordinator_into_pool_state(Vec::new()).await;
                    serde_json::json!({
                        "kind": "error",
                        "code": "equivocation_detected",
                        "message": format!(
                            "bit-for-bit equivocation detected between '{builder_a}' and '{builder_b}'; both quarantined"
                        ),
                        "quarantined_builders": vec![builder_a, builder_b],
                    })
                }
                Err(P2pPoolError::QuarantinedBuilder { builder_id }) => {
                    self.sync_coordinator_into_pool_state(Vec::new()).await;
                    serde_json::json!({
                        "kind": "error",
                        "code": "quarantined_builder",
                        "message": format!("builder '{builder_id}' is quarantined and blocked from dispatch"),
                    })
                }
                Err(P2pPoolError::InsufficientDistinctOwners {
                    required,
                    available,
                }) => {
                    let quarantined = self.all_quarantined_set().await;
                    let code = if !quarantined.is_empty() && available < required {
                        "quarantined_builder"
                    } else {
                        "insufficient_peers"
                    };
                    serde_json::json!({
                        "kind": "error",
                        "code": code,
                        "message": format!(
                            "insufficient distinct-owner builders: required {required}, available {available}"
                        ),
                    })
                }
                Err(err) => serde_json::json!({
                    "kind": "error",
                    "code": "dispatch_failed",
                    "message": err.to_string(),
                }),
            }
        } else {
            let Some(peer) = candidates.first() else {
                return serde_json::json!({
                    "kind": "error",
                    "code": "insufficient_peers",
                    "message": "no eligible reachable Iroh builder peer available",
                });
            };
            match self
                .coordinator
                .client()
                .build_dispatch(&peer.target, &resolved_hash, drv_path, nar_input_bytes)
                .await
            {
                Ok(artifact) => {
                    let computed = blake3_hash_hex(&artifact.nar_bytes);
                    if computed != artifact.blake3_digest {
                        return serde_json::json!({
                            "kind": "error",
                            "code": "digest_mismatch",
                            "message": format!(
                                "builder '{}' returned NAR digest mismatch: claimed {}, computed {}",
                                peer.builder_id, artifact.blake3_digest, computed
                            ),
                        });
                    }
                    {
                        let mut state = self.pool_state.lock().await;
                        let req_owner = state.owner_id().to_owned();
                        state.record_completed_build(&req_owner, &peer.owner_id, 1, 1_000);
                    }
                    let nar_bytes_len = artifact.nar_bytes.len();
                    let mut obj = serde_json::json!({
                        "kind": "build_dispatched",
                        "drv_hash": resolved_hash,
                        "drv_path": drv_path,
                        "output_path": artifact.output_path,
                        "blake3_digest": artifact.blake3_digest,
                        "verified_builders": vec![peer.builder_id.clone()],
                        "nar_bytes_len": nar_bytes_len,
                    });
                    if include_nar_bytes && let Some(map) = obj.as_object_mut() {
                        map.insert(
                            "nar_bytes".to_owned(),
                            serde_json::json!(artifact.nar_bytes),
                        );
                    }
                    obj
                }
                Err(err) => serde_json::json!({
                    "kind": "error",
                    "code": "dispatch_failed",
                    "message": err.to_string(),
                }),
            }
        }
    }
}
