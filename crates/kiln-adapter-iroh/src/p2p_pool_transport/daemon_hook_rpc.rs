use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;

use iroh::{EndpointId, RelayUrl};
use onix_fleet_wire_core::hex::blake3_hash_hex;

use crate::nat_dialer::{DEVICE_LINK_CODE_TTL_SECS, LinkCodeError};

use super::daemon_config::{
    P2pPoolAdmissionMode, build_peer_dial_target, default_local_system, read_system_entropy_32,
};
use super::daemon_runtime::{
    DaemonHookRpcRequest, DaemonHookRpcResponse, DaemonPeerEntry, DaemonShared, HookLinkCodeRecord,
    StoredHookAttestation,
};
use super::protocol::{P2pPoolError, parse_blake3_hex};
use super::state::RegisteredPeerRecord;

impl DaemonShared {
    pub(super) async fn handle_hook_request(
        &self,
        req: DaemonHookRpcRequest,
    ) -> DaemonHookRpcResponse {
        let now_secs = self.clock.now_secs();
        match req {
            DaemonHookRpcRequest::Status => {
                let quarantined = self.all_quarantined_set().await;
                let (credit_ledger, kiln_active_codes, kiln_total_codes) = {
                    let state = self.pool_state.lock().await;
                    let snap = state.status_snapshot();
                    let active = state.enrollment().active_code_count(now_secs);
                    let total = state.enrollment().total_code_count();
                    (snap.credit_ledger, active, total)
                };
                let (peers_json, reachable_peers, hook_active_codes, hook_total_codes, speed) = {
                    let guard = self.runtime.lock().await;
                    let mut reachable_list = Vec::new();
                    let peers_vec: Vec<serde_json::Value> = guard
                        .peers
                        .values()
                        .map(|p| {
                            let ep_str = p.endpoint_id.map(|ep| ep.to_string());
                            if p.reachable {
                                reachable_list.push(p.builder_id.clone());
                            }
                            serde_json::json!({
                                "worker_id": p.builder_id,
                                "owner_member": p.owner_id,
                                "pools": p.pools.iter().cloned().collect::<Vec<_>>(),
                                "systems": p.systems.iter().cloned().collect::<Vec<_>>(),
                                "features": p.features.iter().cloned().collect::<Vec<_>>(),
                                "speed_milli": p.speed_milli,
                                "physical_cores": p.physical_cores,
                                "free_slots": p.free_slots,
                                "builder_uri": p.builder_uri,
                                "ed25519_pubkey_hex": p.ed25519_pubkey_hex,
                                "quarantined": quarantined.contains(&p.builder_id),
                                "endpoint_id": ep_str,
                                "reachable": p.reachable,
                            })
                        })
                        .collect();
                    let active = guard
                        .hook_link_codes
                        .values()
                        .filter(|rec| {
                            !rec.revoked
                                && rec.redeemed_by.is_none()
                                && now_secs <= rec.expires_at_unix
                        })
                        .count();
                    (
                        peers_vec,
                        reachable_list,
                        active,
                        guard.hook_link_codes.len(),
                        guard.local_speed_milli,
                    )
                };
                let credits: BTreeMap<String, i64> = credit_ledger
                    .into_iter()
                    .map(|(member, bal)| (format!("{member}@{}", self.config.pool), bal))
                    .collect();
                let listen_addrs: Vec<String> = self
                    .endpoint
                    .bound_sockets()
                    .into_iter()
                    .map(|sock| sock.to_string())
                    .collect();
                let lend_json = self.config.lend.as_ref().map(|l| {
                    serde_json::json!({
                        "cpus": u32::from(l.cpus),
                        "memory": l.memory,
                        "jobs": u32::from(l.jobs),
                    })
                });
                DaemonHookRpcResponse::Ok {
                    payload: serde_json::json!({
                        "socket_path": self.config.socket_path.display().to_string(),
                        "group": self.config.group,
                        "pool": self.config.pool,
                        "relay": self.config.relay_url,
                        "admission_mode": self.config.admission_mode.as_str(),
                        "executor": self.config.executor_kind.as_str(),
                        "quorum_min_builders": self.config.quorum_min_builders,
                        "trusted_builder_keys": self.config.trusted_builder_keys.iter().cloned().collect::<Vec<_>>(),
                        "lend": lend_json,
                        "local_speed_milli": speed,
                        "peers": peers_json,
                        "quarantined": quarantined.into_iter().collect::<Vec<_>>(),
                        "active_link_codes": kiln_active_codes.saturating_add(hook_active_codes),
                        "total_link_codes": kiln_total_codes.saturating_add(hook_total_codes),
                        "credits": credits,
                        "endpoint_id": self.endpoint.id().to_string(),
                        "listen_addrs": listen_addrs,
                        "reachable_peers": reachable_peers,
                    }),
                }
            }
            DaemonHookRpcRequest::HookRoute {
                client_id: _,
                member: _,
                pool,
                system,
                drv_path,
                required_features,
                quorum_required,
            } => {
                self.handle_hook_route(pool, system, drv_path, required_features, quorum_required)
                    .await
            }
            DaemonHookRpcRequest::QuarantinePeers { peers, reason } => {
                let mut endpoints_to_evict = Vec::new();
                {
                    let mut guard = self.runtime.lock().await;
                    for peer_id in &peers {
                        if !peer_id.is_empty() {
                            guard.manual_quarantined.insert(peer_id.clone());
                            for entry in guard.peers.values() {
                                if entry.builder_id == *peer_id
                                    && let Some(ep) = entry.endpoint_id
                                {
                                    endpoints_to_evict.push(ep);
                                }
                            }
                        }
                    }
                }
                for ep in endpoints_to_evict {
                    self.coordinator.client().dialer().evict_peer(ep).await;
                }
                let quarantined: Vec<String> =
                    self.all_quarantined_set().await.into_iter().collect();
                DaemonHookRpcResponse::Ok {
                    payload: serde_json::json!({
                        "reason": reason,
                        "quarantined": quarantined,
                    }),
                }
            }
            DaemonHookRpcRequest::RecordAdmissionSuccess {
                drv_path,
                workers,
                member,
                pool: _,
                cpu_secs,
            } => {
                let mut owner_speeds = Vec::new();
                {
                    let mut guard = self.runtime.lock().await;
                    {
                        let entry = guard.built_by.entry(drv_path).or_default();
                        for worker_id in &workers {
                            entry.insert(worker_id.clone());
                        }
                    }
                    for worker_id in &workers {
                        if let Some(peer) =
                            guard.peers.values().find(|p| p.builder_id == *worker_id)
                        {
                            owner_speeds.push((peer.owner_id.clone(), peer.speed_milli));
                        }
                    }
                }
                if !owner_speeds.is_empty() {
                    let mut state = self.pool_state.lock().await;
                    for (owner, speed) in owner_speeds {
                        state.record_completed_build(&member, &owner, cpu_secs, speed);
                    }
                }
                DaemonHookRpcResponse::Ok {
                    payload: serde_json::json!({ "recorded_workers": workers }),
                }
            }
            DaemonHookRpcRequest::RegisterPeer {
                worker_id,
                owner_member,
                pools,
                systems,
                features,
                speed_milli,
                physical_cores,
                free_slots,
                builder_uri,
                ed25519_pubkey_hex,
            } => {
                if worker_id.trim().is_empty() || owner_member.trim().is_empty() {
                    return DaemonHookRpcResponse::Error {
                        message: "worker_id and owner_member must be non-empty".to_owned(),
                    };
                }
                let pool_set: BTreeSet<String> = if pools.is_empty() {
                    BTreeSet::from([self.config.pool.clone()])
                } else {
                    pools.into_iter().collect()
                };
                let system_set: BTreeSet<String> = if systems.is_empty() {
                    BTreeSet::from([default_local_system().to_owned()])
                } else {
                    systems.into_iter().collect()
                };
                let primary_sys = system_set
                    .iter()
                    .next()
                    .cloned()
                    .unwrap_or_else(|| default_local_system().to_owned());
                let resolved_uri =
                    builder_uri.unwrap_or_else(|| format!("iroh://{worker_id} {primary_sys}"));

                let parsed_ep = ed25519_pubkey_hex
                    .as_deref()
                    .and_then(|hex| hex.parse::<EndpointId>().ok());
                let key = parsed_ep
                    .map(|ep| ep.to_string())
                    .unwrap_or_else(|| worker_id.clone());
                let relay_parsed = self
                    .config
                    .relay_url
                    .as_deref()
                    .and_then(|raw| raw.parse::<RelayUrl>().ok());
                let target = parsed_ep
                    .and_then(|ep| build_peer_dial_target(ep, None, relay_parsed.as_ref()));

                let peer_count = {
                    let mut guard = self.runtime.lock().await;
                    guard.peers.insert(
                        key.clone(),
                        DaemonPeerEntry {
                            key,
                            builder_id: worker_id.clone(),
                            owner_id: owner_member.clone(),
                            endpoint_id: parsed_ep,
                            target,
                            pools: pool_set,
                            systems: system_set,
                            features: features.into_iter().collect(),
                            speed_milli: speed_milli.max(1),
                            physical_cores: physical_cores.max(1),
                            free_slots,
                            builder_uri: resolved_uri,
                            ed25519_pubkey_hex,
                            reachable: false,
                        },
                    );
                    guard.peers.len()
                };
                if let Some(ep) = parsed_ep {
                    self.pool_state
                        .lock()
                        .await
                        .register_peer(RegisteredPeerRecord {
                            builder_id: worker_id.clone(),
                            owner_id: owner_member,
                            endpoint_id: ep,
                        });
                }
                DaemonHookRpcResponse::Ok {
                    payload: serde_json::json!({
                        "worker_id": worker_id,
                        "peer_count": peer_count,
                    }),
                }
            }
            DaemonHookRpcRequest::RecordResult {
                drv_path,
                builder_key_id,
                output_digest_hex,
                signature_hex: _,
                signature_verified,
                drv_hash_hex,
            } => {
                if parse_blake3_hex(&output_digest_hex.to_ascii_lowercase()).is_none() {
                    return DaemonHookRpcResponse::Error {
                        message: "invalid output_digest_hex: expected 64 hex chars".to_owned(),
                    };
                }
                let resolved_drv_hash = match drv_hash_hex {
                    Some(h) => {
                        let lower = h.to_ascii_lowercase();
                        if parse_blake3_hex(&lower).is_none() {
                            return DaemonHookRpcResponse::Error {
                                message: "invalid drv_hash_hex: expected 64 hex chars".to_owned(),
                            };
                        }
                        lower
                    }
                    None => blake3_hash_hex(drv_path.as_bytes()),
                };
                let count = {
                    let mut guard = self.runtime.lock().await;
                    let list = guard.hook_results.entry(drv_path).or_default();
                    list.push(StoredHookAttestation {
                        builder_key_id,
                        drv_hash_hex: resolved_drv_hash,
                        output_digest_hex: output_digest_hex.to_ascii_lowercase(),
                        signature_verified: signature_verified.unwrap_or(false),
                    });
                    list.len()
                };
                DaemonHookRpcResponse::Ok {
                    payload: serde_json::json!({ "attestation_count": count }),
                }
            }
            DaemonHookRpcRequest::LinkCreate { pool, ttl_secs } => {
                let ttl = ttl_secs
                    .unwrap_or(DEVICE_LINK_CODE_TTL_SECS)
                    .clamp(1, DEVICE_LINK_CODE_TTL_SECS);
                let nonce = match read_system_entropy_32() {
                    Ok(n) => n,
                    Err(err) => {
                        return DaemonHookRpcResponse::Error {
                            message: format!("failed to generate secure link code: {err}"),
                        };
                    }
                };
                let digest = blake3_hash_hex(&nonce);
                let short: String = digest.chars().take(32).collect();
                let code = format!("mantle-link-{short}");
                let record = HookLinkCodeRecord {
                    code: code.clone(),
                    pool: pool.unwrap_or_else(|| self.config.pool.clone()),
                    created_at_unix: now_secs,
                    expires_at_unix: now_secs.saturating_add(ttl),
                    redeemed_by: None,
                    revoked: false,
                };
                self.runtime
                    .lock()
                    .await
                    .hook_link_codes
                    .insert(code, record.clone());
                match serde_json::to_value(&record) {
                    Ok(payload) => DaemonHookRpcResponse::Ok { payload },
                    Err(err) => DaemonHookRpcResponse::Error {
                        message: format!("serialization error: {err}"),
                    },
                }
            }
            DaemonHookRpcRequest::LinkRedeem { code, peer } => {
                if peer.trim().is_empty() {
                    return DaemonHookRpcResponse::Error {
                        message: "peer identifier must be non-empty".to_owned(),
                    };
                }
                let mut guard = self.runtime.lock().await;
                let Some(record) = guard.hook_link_codes.get_mut(&code) else {
                    return DaemonHookRpcResponse::Error {
                        message: "link code not found".to_owned(),
                    };
                };
                if record.revoked {
                    return DaemonHookRpcResponse::Error {
                        message: "link code revoked".to_owned(),
                    };
                }
                if record.redeemed_by.is_some() {
                    return DaemonHookRpcResponse::Error {
                        message: "link code already redeemed (single-use)".to_owned(),
                    };
                }
                if now_secs > record.expires_at_unix {
                    return DaemonHookRpcResponse::Error {
                        message: "link code expired".to_owned(),
                    };
                }
                record.redeemed_by = Some(peer);
                let updated = record.clone();
                match serde_json::to_value(&updated) {
                    Ok(payload) => DaemonHookRpcResponse::Ok { payload },
                    Err(err) => DaemonHookRpcResponse::Error {
                        message: format!("serialization error: {err}"),
                    },
                }
            }
            DaemonHookRpcRequest::LinkRevoke { code } => {
                let mut guard = self.runtime.lock().await;
                let Some(record) = guard.hook_link_codes.get_mut(&code) else {
                    return DaemonHookRpcResponse::Error {
                        message: "link code not found".to_owned(),
                    };
                };
                record.revoked = true;
                let updated = record.clone();
                match serde_json::to_value(&updated) {
                    Ok(payload) => DaemonHookRpcResponse::Ok { payload },
                    Err(err) => DaemonHookRpcResponse::Error {
                        message: format!("serialization error: {err}"),
                    },
                }
            }
            DaemonHookRpcRequest::ObserveSpeed { sample_speed_milli } => {
                let updated = {
                    let mut guard = self.runtime.lock().await;
                    let clamped = sample_speed_milli.max(1);
                    guard.local_speed_milli = guard
                        .local_speed_milli
                        .saturating_mul(3)
                        .saturating_add(clamped)
                        / 4;
                    guard.local_speed_milli
                };
                DaemonHookRpcResponse::Ok {
                    payload: serde_json::json!({ "local_speed_milli": updated }),
                }
            }
            DaemonHookRpcRequest::Shutdown => {
                self.shutdown_flag.store(true, Ordering::Release);
                self.shutdown_notify.notify_waiters();
                DaemonHookRpcResponse::Ok {
                    payload: serde_json::json!({ "shutting_down": true }),
                }
            }
        }
    }

    async fn handle_hook_route(
        &self,
        pool: String,
        system: String,
        drv_path: String,
        required_features: Vec<String>,
        quorum_required: u8,
    ) -> DaemonHookRpcResponse {
        let target_pool = if pool.is_empty() {
            self.config.pool.clone()
        } else {
            pool
        };
        let drv_hash_hex = blake3_hash_hex(drv_path.as_bytes());
        let trusted_only = self.config.admission_mode == P2pPoolAdmissionMode::TrustedFleet;
        let required = match self.config.admission_mode {
            P2pPoolAdmissionMode::Quorum => {
                usize::from(quorum_required.max(self.config.quorum_min_builders).max(2))
            }
            P2pPoolAdmissionMode::TrustedFleet | P2pPoolAdmissionMode::ReplayVerified => 1,
        };

        let mut live_candidates = self
            .eligible_live_iroh_peers(Some(&system), &required_features, trusted_only)
            .await;
        let distinct_live_owners = live_candidates
            .iter()
            .map(|p| p.owner_id.as_str())
            .collect::<BTreeSet<_>>()
            .len();
        if distinct_live_owners < required {
            let _ = self.probe_peers().await;
            live_candidates = self
                .eligible_live_iroh_peers(Some(&system), &required_features, trusted_only)
                .await;
        }

        let distinct_live_owners = live_candidates
            .iter()
            .map(|p| p.owner_id.as_str())
            .collect::<BTreeSet<_>>()
            .len();

        // Path 1: Live Iroh QUIC dispatch when sufficient distinct-owner peers are reachable.
        if distinct_live_owners >= required {
            match self.config.admission_mode {
                P2pPoolAdmissionMode::Quorum => {
                    match self
                        .coordinator
                        .dispatch_quorum_build_with_min(
                            &live_candidates,
                            &drv_hash_hex,
                            &drv_path,
                            &[],
                            required,
                        )
                        .await
                    {
                        Ok(res) => {
                            let members: Vec<String> =
                                live_candidates.iter().map(|p| p.owner_id.clone()).collect();
                            self.sync_coordinator_into_pool_state(members).await;
                            let quarantined: Vec<String> =
                                self.all_quarantined_set().await.into_iter().collect();
                            let primary_uri = self
                                .primary_builder_uri_for(&res.verified_builders, &system)
                                .await;
                            let attestations: Vec<serde_json::Value> = res
                                .verified_builders
                                .iter()
                                .map(|builder_id| {
                                    serde_json::json!({
                                        "builder_key_id": builder_id,
                                        "drv_hash_hex": drv_hash_hex,
                                        "output_digest_hex": res.blake3_digest,
                                        "signature_verified": true,
                                    })
                                })
                                .collect();
                            return DaemonHookRpcResponse::Ok {
                                payload: serde_json::json!({
                                    "verdict": "place",
                                    "workers": res.verified_builders,
                                    "builder_uri": primary_uri,
                                    "pool": target_pool,
                                    "drv_hash_hex": drv_hash_hex,
                                    "quarantined": quarantined,
                                    "attestations": attestations,
                                }),
                            };
                        }
                        Err(P2pPoolError::EquivocationDetected { .. }) => {
                            self.sync_coordinator_into_pool_state(Vec::new()).await;
                            let quarantined: Vec<String> =
                                self.all_quarantined_set().await.into_iter().collect();
                            return DaemonHookRpcResponse::Ok {
                                payload: serde_json::json!({
                                    "verdict": "equivocation_quarantined",
                                    "workers": Vec::<String>::new(),
                                    "builder_uri": serde_json::Value::Null,
                                    "pool": serde_json::Value::Null,
                                    "drv_hash_hex": drv_hash_hex,
                                    "quarantined": quarantined,
                                    "attestations": Vec::<serde_json::Value>::new(),
                                }),
                            };
                        }
                        Err(_) => {
                            // Fail-open to local build on transient transport/execution failure
                            // so `nix-daemon` can build locally without breaking.
                            self.sync_coordinator_into_pool_state(Vec::new()).await;
                            let quarantined: Vec<String> =
                                self.all_quarantined_set().await.into_iter().collect();
                            return DaemonHookRpcResponse::Ok {
                                payload: serde_json::json!({
                                    "verdict": "nobody",
                                    "workers": Vec::<String>::new(),
                                    "builder_uri": serde_json::Value::Null,
                                    "pool": serde_json::Value::Null,
                                    "drv_hash_hex": drv_hash_hex,
                                    "quarantined": quarantined,
                                    "attestations": Vec::<serde_json::Value>::new(),
                                }),
                            };
                        }
                    }
                }
                P2pPoolAdmissionMode::TrustedFleet | P2pPoolAdmissionMode::ReplayVerified => {
                    if let Some(peer) = live_candidates.first()
                        && let Ok(artifact) = self
                            .coordinator
                            .client()
                            .build_dispatch(&peer.target, &drv_hash_hex, &drv_path, &[])
                            .await
                        && blake3_hash_hex(&artifact.nar_bytes) == artifact.blake3_digest
                    {
                        {
                            let mut state = self.pool_state.lock().await;
                            let req_owner = state.owner_id().to_owned();
                            state.record_completed_build(&req_owner, &peer.owner_id, 1, 1_000);
                        }
                        let builder_key = if trusted_only
                            && !self.config.trusted_builder_keys.contains(&peer.builder_id)
                        {
                            peer.target.peer_id().to_string()
                        } else {
                            peer.builder_id.clone()
                        };
                        let workers = vec![peer.builder_id.clone()];
                        let primary_uri = self.primary_builder_uri_for(&workers, &system).await;
                        let quarantined: Vec<String> =
                            self.all_quarantined_set().await.into_iter().collect();
                        return DaemonHookRpcResponse::Ok {
                            payload: serde_json::json!({
                                "verdict": "place",
                                "workers": workers,
                                "builder_uri": primary_uri,
                                "pool": target_pool,
                                "drv_hash_hex": drv_hash_hex,
                                "quarantined": quarantined,
                                "attestations": [{
                                    "builder_key_id": builder_key,
                                    "drv_hash_hex": drv_hash_hex,
                                    "output_digest_hex": artifact.blake3_digest,
                                    "signature_verified": true,
                                }],
                            }),
                        };
                    }
                }
            }
        }

        // Path 2: Manually registered peers + pre-recorded attestations (`register-peer`/`record-result`).
        let quarantined = self.all_quarantined_set().await;
        let (fallback_workers, fallback_uri, stored_attestations) = {
            let guard = self.runtime.lock().await;
            let atts: Vec<serde_json::Value> = guard
                .hook_results
                .get(&drv_path)
                .map(|list| {
                    list.iter()
                        .map(|att| {
                            serde_json::json!({
                                "builder_key_id": att.builder_key_id,
                                "drv_hash_hex": att.drv_hash_hex,
                                "output_digest_hex": att.output_digest_hex,
                                "signature_verified": att.signature_verified,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if atts.is_empty() {
                (Vec::new(), None, atts)
            } else {
                let mut seen_owners = BTreeSet::new();
                let mut chosen = Vec::new();
                let mut primary = None;
                for peer in guard.peers.values() {
                    if quarantined.contains(&peer.builder_id)
                        || peer.free_slots == 0
                        || !peer.pools.contains(&target_pool)
                        || !peer.systems.contains(&system)
                        || !required_features.iter().all(|f| peer.features.contains(f))
                    {
                        continue;
                    }
                    if seen_owners.insert(peer.owner_id.clone()) {
                        if primary.is_none() {
                            primary = Some(peer.builder_uri.clone());
                        }
                        chosen.push(peer.builder_id.clone());
                        if chosen.len() >= required {
                            break;
                        }
                    }
                }
                (chosen, primary, atts)
            }
        };

        let quarantined_vec: Vec<String> = quarantined.into_iter().collect();
        if fallback_workers.len() >= required {
            DaemonHookRpcResponse::Ok {
                payload: serde_json::json!({
                    "verdict": "place",
                    "workers": fallback_workers,
                    "builder_uri": fallback_uri,
                    "pool": target_pool,
                    "drv_hash_hex": drv_hash_hex,
                    "quarantined": quarantined_vec,
                    "attestations": stored_attestations,
                }),
            }
        } else {
            // Clean decline when insufficient distinct-owner peers are available so
            // `nix-daemon` falls back to building locally without breaking.
            DaemonHookRpcResponse::Ok {
                payload: serde_json::json!({
                    "verdict": "nobody",
                    "workers": Vec::<String>::new(),
                    "builder_uri": serde_json::Value::Null,
                    "pool": serde_json::Value::Null,
                    "drv_hash_hex": drv_hash_hex,
                    "quarantined": quarantined_vec,
                    "attestations": stored_attestations,
                }),
            }
        }
    }

    async fn primary_builder_uri_for(&self, workers: &[String], system: &str) -> Option<String> {
        let first = workers.first()?;
        let guard = self.runtime.lock().await;
        if let Some(peer) = guard.peers.values().find(|p| p.builder_id == *first) {
            return Some(peer.builder_uri.clone());
        }
        Some(format!("iroh://{first} {system}"))
    }
}

pub(super) fn link_code_error_code(err: LinkCodeError) -> &'static str {
    match err {
        LinkCodeError::EmptyIdentity => "empty_identity",
        LinkCodeError::UnknownCode => "unknown_code",
        LinkCodeError::Expired => "expired",
        LinkCodeError::AlreadyRedeemed => "already_redeemed",
        LinkCodeError::MemberRevoked => "member_revoked",
        LinkCodeError::DeviceLimitExceeded => "device_limit_exceeded",
    }
}
