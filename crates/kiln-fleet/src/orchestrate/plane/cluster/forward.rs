//! Cryptographically authenticated, single-hop, replay-protected follower-to-leader
//! HTTP forwarding.
//!
//! When a Raft follower receives a mutating API request that fails local
//! admission with `503 fleet_cluster_not_leader`, it forwards the request once
//! over HTTP/1.1 to the active leader's configured peer API URL (`--cluster-peer-api`),
//! carrying the original caller's authenticated peer identity (`peer_machine` and
//! optional Tailscale `user_login`), `Authorization`, and `Content-Type` under a
//! derived-subkey BLAKE3 MAC bound to the forwarding node, intended target node,
//! timestamp, hop, random nonce, method, path, query, body digest, authorization
//! digest, and content type.
//!
//! The leader verifies the MAC, peer membership, hop count (`1`), replay window
//! (`±30s`), and bounded per-leader nonce replay cache BEFORE Tailscale/loopback
//! IP fallback, failing closed with `403 fleet_cluster_forward_auth` on any
//! invalid, replayed, or spoofed forward header.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use super::ClusterCoordinator;
use super::wire::ClusterKey;

/// Domain separation label for follower-to-leader HTTP forwarding MACs.
/// Strictly distinct from Raft TCP peer frame MACs (also uses a derived subkey).
pub const FORWARD_MAC_DOMAIN: &[u8] = b"kiln.fleet.cluster.http_forward.v1";

/// Lowercase header prefix checked case-insensitively on incoming requests.
pub const FORWARD_HEADER_PREFIX: &str = "x-kiln-cluster-forward-";

/// Forwarding HTTP header names.
pub const HEADER_FORWARD_HOP: &str = "X-Kiln-Cluster-Forward-Hop";
pub const HEADER_FORWARD_NODE: &str = "X-Kiln-Cluster-Forward-Node";
pub const HEADER_FORWARD_TS: &str = "X-Kiln-Cluster-Forward-Ts";
pub const HEADER_FORWARD_NONCE: &str = "X-Kiln-Cluster-Forward-Nonce";
pub const HEADER_FORWARD_PEER: &str = "X-Kiln-Cluster-Forward-Peer";
pub const HEADER_FORWARD_USER: &str = "X-Kiln-Cluster-Forward-User";
pub const HEADER_FORWARD_MAC: &str = "X-Kiln-Cluster-Forward-Mac";

/// Single-hop marker value enforced on both sender and receiver.
pub const FORWARD_HOP_VALUE: &str = "1";

/// Raw random byte length of `X-Kiln-Cluster-Forward-Nonce` (32 lowercase hex chars).
pub const FORWARD_NONCE_BYTES: usize = 16;
/// Lowercase hex length of `X-Kiln-Cluster-Forward-Nonce`.
pub const FORWARD_NONCE_HEX_LEN: usize = FORWARD_NONCE_BYTES * 2;

/// Maximum clock skew / replay window in milliseconds (`±30s`).
pub const FORWARD_MAX_SKEW_MS: u64 = 30_000;

/// Maximum number of active nonces retained in the leader's replay cache.
pub const MAX_FORWARD_REPLAY_ENTRIES: usize = 4_096;

/// Bounded TCP connect timeout for follower-to-leader HTTP forwarding.
pub const FORWARD_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Bounded overall wall-clock deadline waiting for the leader's HTTP response.
pub const FORWARD_TOTAL_TIMEOUT: Duration = Duration::from_secs(15);
/// Bounded TCP write timeout sending the forwarded request to the leader.
pub const FORWARD_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum HTTP response size accepted from the leader (`4 MiB`).
pub const MAX_FORWARD_RESPONSE_BYTES: usize = 4 * 1_024 * 1_024;
const READ_CHUNK_BYTES: usize = 8 * 1_024;

/// Inputs covered by the derived-subkey BLAKE3 forwarding MAC.
#[derive(Clone, Copy, Debug)]
pub struct ForwardMacInput<'a> {
    pub forwarding_node_id: &'a str,
    pub target_node_id: &'a str,
    pub ts_ms: u64,
    pub hop: &'a str,
    pub nonce: &'a str,
    pub peer_machine: &'a str,
    pub peer_user_login: Option<&'a str>,
    pub method: &'a str,
    pub path: &'a str,
    pub query: Option<&'a str>,
    pub body: &'a [u8],
    pub authorization: Option<&'a str>,
    pub content_type: Option<&'a str>,
}

/// Verified forwarding metadata extracted by the leader before principal routing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedForward {
    pub forwarding_node_id: String,
    pub ts_ms: u64,
    pub nonce: String,
    pub peer_machine: String,
    pub peer_user_login: Option<String>,
}

/// Structured forwarding transport outcome distinguishing safe pre-send failures
/// from indeterminate post-send failures (where the leader may have committed).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ForwardError {
    /// Failed before any request bytes were written to the leader TCP stream.
    /// Safe to return the follower's original `503 fleet_cluster_not_leader`.
    PreSend(String),
    /// Failed after request bytes started writing to the leader TCP stream.
    /// The leader may already have committed; return `502`/`504` with
    /// `fleet_cluster_forward_indeterminate` so clients do not blindly retry.
    PostSendIndeterminate { status: u16, reason: String },
}

/// Bounded in-memory replay cache rejecting duplicate `(forwarding_node_id, nonce)`
/// pairs within `FORWARD_MAX_SKEW_MS`. Populated only after MAC verification passes.
#[derive(Debug, Default)]
pub(super) struct ForwardReplayCache {
    seen: BTreeMap<(String, String), u64>,
}

impl ForwardReplayCache {
    /// Record `(forwarding_node_id, nonce)` at `ts_ms` against current `now_ms`.
    /// Fails closed on duplicate nonces or if the bounded cache is saturated
    /// with unexpired entries.
    pub(super) fn check_and_insert(
        &mut self,
        forwarding_node_id: &str,
        nonce: &str,
        ts_ms: u64,
        now_ms: u64,
    ) -> Result<(), String> {
        let key = (forwarding_node_id.to_owned(), nonce.to_owned());
        if let Some(&prev_ts) = self.seen.get(&key) {
            if now_ms.abs_diff(prev_ts) <= FORWARD_MAX_SKEW_MS {
                return Err("replayed cluster forwarding nonce".to_owned());
            }
            self.seen.remove(&key);
        }
        if self.seen.len() >= MAX_FORWARD_REPLAY_ENTRIES {
            self.seen
                .retain(|_, seen_ts| now_ms.abs_diff(*seen_ts) <= FORWARD_MAX_SKEW_MS);
        }
        if self.seen.len() >= MAX_FORWARD_REPLAY_ENTRIES {
            return Err("cluster forwarding replay cache saturated".to_owned());
        }
        self.seen.insert(key, ts_ms);
        Ok(())
    }
}

fn update_len_prefixed(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(&len.to_be_bytes());
    hasher.update(bytes);
}

fn update_opt_len_prefixed(hasher: &mut blake3::Hasher, value: Option<&str>) {
    match value {
        None => {
            hasher.update(&[0_u8]);
        }
        Some(text) => {
            hasher.update(&[1_u8]);
            update_len_prefixed(hasher, text.as_bytes());
        }
    }
}

fn update_opt_hashed(hasher: &mut blake3::Hasher, value: Option<&str>) {
    match value {
        None => {
            hasher.update(&[0_u8]);
        }
        Some(text) => {
            hasher.update(&[1_u8]);
            let digest = blake3::hash(text.as_bytes());
            update_len_prefixed(hasher, digest.as_bytes());
        }
    }
}

/// Compute the derived-subkey BLAKE3 MAC over length-prefixed
/// `(domain, forwarding_node_id, target_node_id, ts_ms, hop, nonce, peer_machine,
/// peer_user_login_opt, method, path, query_opt, blake3(body),
/// authorization_opt_digest, content_type_opt)`.
#[must_use]
pub fn compute_forward_mac(key: &ClusterKey, input: &ForwardMacInput<'_>) -> blake3::Hash {
    let mut hasher = key.http_forward_hasher();
    update_len_prefixed(&mut hasher, FORWARD_MAC_DOMAIN);
    update_len_prefixed(&mut hasher, input.forwarding_node_id.as_bytes());
    update_len_prefixed(&mut hasher, input.target_node_id.as_bytes());
    hasher.update(&input.ts_ms.to_be_bytes());
    update_len_prefixed(&mut hasher, input.hop.as_bytes());
    update_len_prefixed(&mut hasher, input.nonce.as_bytes());
    update_len_prefixed(&mut hasher, input.peer_machine.as_bytes());
    update_opt_len_prefixed(&mut hasher, input.peer_user_login);
    update_len_prefixed(&mut hasher, input.method.as_bytes());
    update_len_prefixed(&mut hasher, input.path.as_bytes());
    update_opt_len_prefixed(&mut hasher, input.query);
    let body_hash = blake3::hash(input.body);
    update_len_prefixed(&mut hasher, body_hash.as_bytes());
    update_opt_hashed(&mut hasher, input.authorization);
    update_opt_len_prefixed(&mut hasher, input.content_type);
    hasher.finalize()
}

/// Return `true` if any `X-Kiln-Cluster-Forward-*` header (case-insensitive)
/// is present on `request`.
#[must_use]
pub fn has_any_forward_header(request: &crate::http::Request) -> bool {
    request.headers.iter().any(|(name, _)| {
        name.get(..FORWARD_HEADER_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(FORWARD_HEADER_PREFIX))
    })
}

/// Return `true` if `X-Kiln-Cluster-Forward-Hop` (case-insensitive) is present.
#[must_use]
pub fn has_forward_hop_header(request: &crate::http::Request) -> bool {
    request
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case(HEADER_FORWARD_HOP))
}

fn is_valid_lowercase_hex(text: &str, expected_len: usize) -> bool {
    text.len() == expected_len
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn parse_lowercase_hex_mac(hex: &str) -> Option<blake3::Hash> {
    if !is_valid_lowercase_hex(hex, blake3::OUT_LEN.saturating_mul(2)) {
        return None;
    }
    let nibble = |byte: u8| -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            _ => None,
        }
    };
    let (pairs, rest) = hex.as_bytes().as_chunks::<2>();
    if !rest.is_empty() || pairs.len() != blake3::OUT_LEN {
        return None;
    }
    let mut bytes = [0_u8; blake3::OUT_LEN];
    for (slot, [hi, lo]) in bytes.iter_mut().zip(pairs.iter()) {
        *slot = (nibble(*hi)? << 4) | nibble(*lo)?;
    }
    Some(blake3::Hash::from_bytes(bytes))
}

fn generate_forward_nonce() -> Result<String, ForwardError> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut raw = [0_u8; FORWARD_NONCE_BYTES];
    getrandom::fill(&mut raw)
        .map_err(|err| ForwardError::PreSend(format!("cannot generate forwarding nonce: {err}")))?;
    let mut out = String::with_capacity(FORWARD_NONCE_HEX_LEN);
    for byte in raw {
        for nibble in [byte >> 4, byte & 0x0F] {
            out.push(char::from(
                HEX.get(usize::from(nibble)).copied().unwrap_or(b'0'),
            ));
        }
    }
    Ok(out)
}

fn set_unique_header<'a>(
    slot: &mut Option<&'a str>,
    value: &'a str,
    header_name: &str,
) -> Result<(), String> {
    if slot.replace(value).is_some() {
        return Err(format!("duplicate {header_name} header"));
    }
    Ok(())
}

fn extract_unique_content_type(request: &crate::http::Request) -> Result<Option<&str>, String> {
    let mut found: Option<&str> = None;
    for value in request.header_values("content-type") {
        if found.replace(value).is_some() {
            return Err("duplicate Content-Type header on forwarded request".to_owned());
        }
    }
    Ok(found)
}

fn effective_authorization(request: &crate::http::Request) -> Option<&str> {
    request
        .authorization
        .as_deref()
        .or_else(|| request.header("authorization"))
}

/// Verify incoming `X-Kiln-Cluster-Forward-*` headers against a live cluster
/// coordinator, including constant-time MAC verification and bounded nonce
/// replay protection. Fails closed on any missing, malformed, unknown-node,
/// self-node, wrong-target, expired/future, replayed, or unauthenticated header.
///
/// # Errors
/// Returns a concise authentication failure diagnostic for `403 fleet_cluster_forward_auth`.
pub fn verify_forwarded_request(
    cluster: Option<&ClusterCoordinator>,
    request: &crate::http::Request,
    now_ms: u64,
) -> Result<VerifiedForward, String> {
    let cluster = cluster.ok_or_else(|| {
        "cluster forwarding headers are not accepted when cluster mode is disabled".to_owned()
    })?;
    let verified = verify_forwarded_headers(
        cluster.cluster_key(),
        cluster.node_id(),
        |node_id| cluster.has_peer(node_id),
        request,
        now_ms,
    )?;
    // Record the nonce ONLY after MAC verification passes so unauthenticated
    // callers cannot fill or probe the replay cache.
    cluster.record_forward_nonce(
        &verified.forwarding_node_id,
        &verified.nonce,
        verified.ts_ms,
        now_ms,
    )?;
    Ok(verified)
}

/// Pure cryptographic verification of `X-Kiln-Cluster-Forward-*` headers
/// against `(key, local_node_id, has_peer)` without touching the replay cache.
///
/// # Errors
/// Returns a concise authentication failure diagnostic.
pub fn verify_forwarded_headers(
    cluster_key: &ClusterKey,
    local_node_id: &str,
    has_peer: impl Fn(&str) -> bool,
    request: &crate::http::Request,
    now_ms: u64,
) -> Result<VerifiedForward, String> {
    let mut hop: Option<&str> = None;
    let mut node_id: Option<&str> = None;
    let mut ts_raw: Option<&str> = None;
    let mut nonce_raw: Option<&str> = None;
    let mut peer_machine: Option<&str> = None;
    let mut peer_user_login: Option<&str> = None;
    let mut mac_hex: Option<&str> = None;

    for (name, value) in &request.headers {
        let is_forward = name
            .get(..FORWARD_HEADER_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(FORWARD_HEADER_PREFIX));
        if !is_forward {
            continue;
        }
        if name.eq_ignore_ascii_case(HEADER_FORWARD_HOP) {
            set_unique_header(&mut hop, value.as_str(), HEADER_FORWARD_HOP)?;
        } else if name.eq_ignore_ascii_case(HEADER_FORWARD_NODE) {
            set_unique_header(&mut node_id, value.as_str(), HEADER_FORWARD_NODE)?;
        } else if name.eq_ignore_ascii_case(HEADER_FORWARD_TS) {
            set_unique_header(&mut ts_raw, value.as_str(), HEADER_FORWARD_TS)?;
        } else if name.eq_ignore_ascii_case(HEADER_FORWARD_NONCE) {
            set_unique_header(&mut nonce_raw, value.as_str(), HEADER_FORWARD_NONCE)?;
        } else if name.eq_ignore_ascii_case(HEADER_FORWARD_PEER) {
            set_unique_header(&mut peer_machine, value.as_str(), HEADER_FORWARD_PEER)?;
        } else if name.eq_ignore_ascii_case(HEADER_FORWARD_USER) {
            set_unique_header(&mut peer_user_login, value.as_str(), HEADER_FORWARD_USER)?;
        } else if name.eq_ignore_ascii_case(HEADER_FORWARD_MAC) {
            set_unique_header(&mut mac_hex, value.as_str(), HEADER_FORWARD_MAC)?;
        } else {
            return Err(format!("unrecognized cluster forwarding header {name:?}"));
        }
    }

    let hop = hop.ok_or_else(|| format!("missing {HEADER_FORWARD_HOP} header"))?;
    if hop != FORWARD_HOP_VALUE {
        return Err(format!(
            "invalid {HEADER_FORWARD_HOP} value {hop:?}; expected {FORWARD_HOP_VALUE:?}"
        ));
    }

    let forwarding_node_id = node_id
        .filter(|id| !id.is_empty())
        .ok_or_else(|| format!("missing {HEADER_FORWARD_NODE} header"))?;
    if forwarding_node_id == local_node_id || !has_peer(forwarding_node_id) {
        return Err(format!(
            "forwarding node {forwarding_node_id:?} is not a configured remote cluster peer"
        ));
    }

    let ts_text = ts_raw.ok_or_else(|| format!("missing {HEADER_FORWARD_TS} header"))?;
    let ts_ms = ts_text
        .parse::<u64>()
        .map_err(|_| format!("invalid {HEADER_FORWARD_TS} timestamp"))?;
    if now_ms.abs_diff(ts_ms) > FORWARD_MAX_SKEW_MS {
        return Err(format!(
            "forwarded request timestamp {ts_ms} outside {FORWARD_MAX_SKEW_MS}ms window"
        ));
    }

    let nonce = nonce_raw.ok_or_else(|| format!("missing {HEADER_FORWARD_NONCE} header"))?;
    if !is_valid_lowercase_hex(nonce, FORWARD_NONCE_HEX_LEN) {
        return Err(format!(
            "malformed {HEADER_FORWARD_NONCE} (expected {FORWARD_NONCE_HEX_LEN} lowercase hex chars)"
        ));
    }

    let peer_machine =
        peer_machine.ok_or_else(|| format!("missing {HEADER_FORWARD_PEER} header"))?;
    let provided_hex = mac_hex.ok_or_else(|| format!("missing {HEADER_FORWARD_MAC} header"))?;
    let provided_mac = parse_lowercase_hex_mac(provided_hex)
        .ok_or_else(|| format!("malformed {HEADER_FORWARD_MAC} digest"))?;

    let content_type = extract_unique_content_type(request)?;
    let authorization = effective_authorization(request);

    let expected_mac = compute_forward_mac(
        cluster_key,
        &ForwardMacInput {
            forwarding_node_id,
            target_node_id: local_node_id,
            ts_ms,
            hop,
            nonce,
            peer_machine,
            peer_user_login,
            method: &request.method,
            path: &request.path,
            query: request.query.as_deref(),
            body: &request.body,
            authorization,
            content_type,
        },
    );
    // `blake3::Hash::eq` is constant-time.
    if expected_mac != provided_mac {
        return Err("cluster forwarding MAC verification failed".to_owned());
    }

    Ok(VerifiedForward {
        forwarding_node_id: forwarding_node_id.to_owned(),
        ts_ms,
        nonce: nonce.to_owned(),
        peer_machine: peer_machine.to_owned(),
        peer_user_login: peer_user_login.map(str::to_owned),
    })
}

fn ensure_no_control_chars(value: &str, label: &str) -> Result<(), ForwardError> {
    if value.bytes().any(|byte| byte.is_ascii_control()) {
        return Err(ForwardError::PreSend(format!(
            "{label} contains illegal control characters"
        )));
    }
    Ok(())
}

struct OutboundForwardSpec<'a> {
    cluster_key: &'a ClusterKey,
    forwarding_node_id: &'a str,
    target_node_id: &'a str,
    leader_authority: &'a str,
    peer_machine: &'a str,
    peer_user_login: Option<&'a str>,
    request: &'a crate::http::Request,
    now_ms: u64,
    nonce: &'a str,
}

/// Build the authenticated HTTP/1.1 request head to forward `request` from
/// `forwarding_node_id` to `target_node_id` at `leader_authority`.
fn build_forwarded_head(spec: &OutboundForwardSpec<'_>) -> Result<String, ForwardError> {
    ensure_no_control_chars(spec.forwarding_node_id, "forwarding node id")?;
    ensure_no_control_chars(spec.target_node_id, "target node id")?;
    ensure_no_control_chars(spec.leader_authority, "leader authority")?;
    ensure_no_control_chars(spec.peer_machine, "forwarded peer machine")?;
    if let Some(user) = spec.peer_user_login {
        ensure_no_control_chars(user, "forwarded peer user login")?;
    }
    ensure_no_control_chars(&spec.request.method, "request method")?;
    ensure_no_control_chars(&spec.request.path, "request path")?;
    if let Some(query) = spec.request.query.as_deref() {
        ensure_no_control_chars(query, "request query")?;
    }
    let authorization = effective_authorization(spec.request);
    if let Some(auth) = authorization {
        ensure_no_control_chars(auth, "Authorization header")?;
    }
    let content_type = extract_unique_content_type(spec.request).map_err(ForwardError::PreSend)?;
    if let Some(ct) = content_type {
        ensure_no_control_chars(ct, "Content-Type header")?;
    }

    let mac = compute_forward_mac(
        spec.cluster_key,
        &ForwardMacInput {
            forwarding_node_id: spec.forwarding_node_id,
            target_node_id: spec.target_node_id,
            ts_ms: spec.now_ms,
            hop: FORWARD_HOP_VALUE,
            nonce: spec.nonce,
            peer_machine: spec.peer_machine,
            peer_user_login: spec.peer_user_login,
            method: &spec.request.method,
            path: &spec.request.path,
            query: spec.request.query.as_deref(),
            body: &spec.request.body,
            authorization,
            content_type,
        },
    );
    let mac_hex = mac.to_hex();

    let target = match spec.request.query.as_deref() {
        Some(query) => format!("{}?{query}", spec.request.path),
        None => spec.request.path.clone(),
    };
    let mut head = format!(
        "{} {target} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\
         {HEADER_FORWARD_HOP}: {FORWARD_HOP_VALUE}\r\n\
         {HEADER_FORWARD_NODE}: {}\r\n\
         {HEADER_FORWARD_TS}: {}\r\n\
         {HEADER_FORWARD_NONCE}: {}\r\n\
         {HEADER_FORWARD_PEER}: {}\r\n",
        spec.request.method,
        spec.leader_authority,
        spec.forwarding_node_id,
        spec.now_ms,
        spec.nonce,
        spec.peer_machine,
    );
    if let Some(user) = spec.peer_user_login {
        head.push_str(&format!("{HEADER_FORWARD_USER}: {user}\r\n"));
    }
    head.push_str(&format!("{HEADER_FORWARD_MAC}: {mac_hex}\r\n"));
    if let Some(auth) = authorization {
        head.push_str(&format!("Authorization: {auth}\r\n"));
    }
    if let Some(ct) = content_type {
        head.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    if !spec.request.body.is_empty()
        || matches!(spec.request.method.as_str(), "POST" | "PUT" | "PATCH")
    {
        head.push_str(&format!("Content-Length: {}\r\n", spec.request.body.len()));
    }
    head.push_str("\r\n");
    Ok(head)
}

fn resolve_leader_socket_addr(authority: &str) -> Result<SocketAddr, ForwardError> {
    if let Ok(addr) = authority.parse::<SocketAddr>() {
        return Ok(addr);
    }
    authority
        .to_socket_addrs()
        .map_err(|err| ForwardError::PreSend(format!("cannot resolve leader {authority}: {err}")))?
        .next()
        .ok_or_else(|| ForwardError::PreSend(format!("leader {authority} resolved empty")))
}

fn read_response_bounded(
    stream: &mut TcpStream,
    authority: &str,
    deadline: Instant,
) -> Result<Vec<u8>, ForwardError> {
    let mut raw = Vec::new();
    let mut chunk = [0_u8; READ_CHUNK_BYTES];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ForwardError::PostSendIndeterminate {
                status: 504,
                reason: format!(
                    "forwarded request to leader {authority} exceeded total response deadline"
                ),
            });
        }
        stream.set_read_timeout(Some(remaining)).map_err(|err| {
            ForwardError::PostSendIndeterminate {
                status: 502,
                reason: format!("set leader read timeout: {err}"),
            }
        })?;
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(raw),
            Ok(read_len) => {
                let slice = chunk.get(..read_len).unwrap_or_default();
                if raw.len().saturating_add(slice.len()) > MAX_FORWARD_RESPONSE_BYTES {
                    return Err(ForwardError::PostSendIndeterminate {
                        status: 502,
                        reason: format!(
                            "forwarded leader response exceeded {MAX_FORWARD_RESPONSE_BYTES}-byte bound"
                        ),
                    });
                }
                raw.extend_from_slice(slice);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                return Err(ForwardError::PostSendIndeterminate {
                    status: 504,
                    reason: format!("timed out reading forwarded response from leader {authority}"),
                });
            }
            Err(err) => {
                return Err(ForwardError::PostSendIndeterminate {
                    status: 502,
                    reason: format!(
                        "cannot read forwarded response from leader {authority}: {err}"
                    ),
                });
            }
        }
    }
}

/// Bounded timeout closing an ephemeral Iroh forwarding client endpoint.
const FORWARD_IROH_CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

async fn forward_over_iroh(
    secret_key: iroh::SecretKey,
    target: iroh::EndpointAddr,
    socket_addr: SocketAddr,
    head: String,
    body: Vec<u8>,
    authority: String,
) -> Result<Vec<u8>, ForwardError> {
    let client = crate::service::net::IrohFleetClient::bind_direct_for(secret_key, socket_addr)
        .await
        .map_err(|err| {
            ForwardError::PreSend(format!("cannot bind iroh forwarding client: {err}"))
        })?;
    let outcome = client
        .exchange_raw_http(
            target,
            head.as_bytes(),
            &body,
            crate::service::net::IrohRawHttpBounds {
                connect_timeout: FORWARD_CONNECT_TIMEOUT,
                write_timeout: FORWARD_WRITE_TIMEOUT,
                read_timeout: FORWARD_TOTAL_TIMEOUT,
                max_response_bytes: MAX_FORWARD_RESPONSE_BYTES,
            },
        )
        .await;
    if tokio::time::timeout(FORWARD_IROH_CLOSE_TIMEOUT, client.close())
        .await
        .is_err()
    {
        // Best-effort graceful close; never delay returning the outcome.
    }
    outcome.map_err(|err| match err {
        crate::service::net::IrohRawHttpError::PreSend(reason) => {
            ForwardError::PreSend(format!("cannot connect to leader {authority}: {reason}"))
        }
        crate::service::net::IrohRawHttpError::PostSendTimeout(reason) => {
            ForwardError::PostSendIndeterminate {
                status: 504,
                reason: format!("leader {authority}: {reason}"),
            }
        }
        crate::service::net::IrohRawHttpError::PostSendIo(reason) => {
            ForwardError::PostSendIndeterminate {
                status: 502,
                reason: format!("leader {authority}: {reason}"),
            }
        }
    })
}

fn forward_to_leader_iroh(
    cluster: &ClusterCoordinator,
    leader_id: &str,
    leader_url: &str,
    peer_machine: &str,
    peer_user_login: Option<&str>,
    request: &crate::http::Request,
    now_ms: u64,
) -> Result<Vec<u8>, ForwardError> {
    let (endpoint_id, socket_addr) = crate::service::net::parse_iroh_endpoint_url(leader_url)
        .map_err(|err| {
            ForwardError::PreSend(format!("invalid leader iroh url {leader_url:?}: {err}"))
        })?;
    let target = crate::service::net::endpoint_addr_from_parts(endpoint_id, socket_addr)
        .map_err(ForwardError::PreSend)?;
    let authority = format!("{}@{socket_addr}", endpoint_id.to_hex());
    let nonce = generate_forward_nonce()?;
    let head = build_forwarded_head(&OutboundForwardSpec {
        cluster_key: cluster.cluster_key(),
        forwarding_node_id: cluster.node_id(),
        target_node_id: leader_id,
        leader_authority: &authority,
        peer_machine,
        peer_user_login,
        request,
        now_ms,
        nonce: &nonce,
    })?;
    let secret_key = crate::service::net::load_or_generate_secret_key(
        cluster.iroh_secret_key_path(),
    )
    .map_err(|err| ForwardError::PreSend(format!("cannot load iroh forwarding key: {err}")))?;
    let body = request.body.clone();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let handle = cluster.runtime_handle();
    handle.spawn(async move {
        let outcome =
            forward_over_iroh(secret_key, target, socket_addr, head, body, authority).await;
        if tx.send(outcome).is_err() {
            // Caller already dropped its receiver.
        }
    });
    rx.recv().map_err(|_| ForwardError::PostSendIndeterminate {
        status: 502,
        reason: "iroh forwarding task terminated unexpectedly".to_owned(),
    })?
}

fn forward_to_leader_http(
    cluster: &ClusterCoordinator,
    leader_id: &str,
    leader_url: &str,
    peer_machine: &str,
    peer_user_login: Option<&str>,
    request: &crate::http::Request,
    now_ms: u64,
) -> Result<Vec<u8>, ForwardError> {
    let authority = leader_url
        .strip_prefix("http://")
        .ok_or_else(|| {
            ForwardError::PreSend(format!(
                "leader url {leader_url:?} must start with http:// or iroh://"
            ))
        })?
        .trim_end_matches('/');
    let nonce = generate_forward_nonce()?;
    let head = build_forwarded_head(&OutboundForwardSpec {
        cluster_key: cluster.cluster_key(),
        forwarding_node_id: cluster.node_id(),
        target_node_id: leader_id,
        leader_authority: authority,
        peer_machine,
        peer_user_login,
        request,
        now_ms,
        nonce: &nonce,
    })?;

    let address = resolve_leader_socket_addr(authority)?;
    let mut stream =
        TcpStream::connect_timeout(&address, FORWARD_CONNECT_TIMEOUT).map_err(|err| {
            ForwardError::PreSend(format!("cannot connect to leader {authority}: {err}"))
        })?;
    let _ = stream.set_nodelay(true);
    stream
        .set_write_timeout(Some(FORWARD_WRITE_TIMEOUT))
        .map_err(|err| ForwardError::PreSend(format!("set leader write timeout: {err}")))?;

    if let Err(err) = stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(&request.body))
        .and_then(|()| stream.flush())
    {
        let status = if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) {
            504
        } else {
            502
        };
        return Err(ForwardError::PostSendIndeterminate {
            status,
            reason: format!("cannot write forwarded request to leader {authority}: {err}"),
        });
    }

    let deadline = Instant::now()
        .checked_add(FORWARD_TOTAL_TIMEOUT)
        .ok_or_else(|| ForwardError::PostSendIndeterminate {
            status: 504,
            reason: "forward deadline clock overflow".to_owned(),
        })?;
    read_response_bounded(&mut stream, authority, deadline)
}

/// Forward one request from this follower to `leader_id` at `leader_url` over
/// bounded TCP HTTP/1.1 (`Connection: close`) or authenticated Iroh QUIC
/// (`/onix/kiln-rpc/1` bidirectional stream) with a single overall deadline,
/// and parse the leader's JSON response.
///
/// # Errors
/// Returns [`ForwardError::PreSend`] if the request failed before hitting the
/// wire, or [`ForwardError::PostSendIndeterminate`] if the write or response
/// failed after bytes started hitting the wire.
pub fn forward_to_leader(
    cluster: &ClusterCoordinator,
    leader_id: &str,
    leader_url: &str,
    peer_machine: &str,
    peer_user_login: Option<&str>,
    request: &crate::http::Request,
    now_ms: u64,
) -> Result<crate::http::Response, ForwardError> {
    let raw = if leader_url.starts_with(crate::service::net::IROH_URL_SCHEME) {
        forward_to_leader_iroh(
            cluster,
            leader_id,
            leader_url,
            peer_machine,
            peer_user_login,
            request,
            now_ms,
        )?
    } else {
        forward_to_leader_http(
            cluster,
            leader_id,
            leader_url,
            peer_machine,
            peer_user_login,
            request,
            now_ms,
        )?
    };
    parse_forwarded_response(&raw).map_err(|reason| ForwardError::PostSendIndeterminate {
        status: 502,
        reason,
    })
}

fn parse_forwarded_response(bytes: &[u8]) -> Result<crate::http::Response, String> {
    let split = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| "forwarded response has no header terminator".to_owned())?;
    let head_bytes = bytes
        .get(..split)
        .ok_or_else(|| "forwarded response header slice out of bounds".to_owned())?;
    let head = std::str::from_utf8(head_bytes)
        .map_err(|_| "forwarded response head is not valid UTF-8".to_owned())?;
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| "forwarded response missing status line".to_owned())?;
    let status = status_line
        .split(' ')
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| format!("forwarded response has invalid status line {status_line:?}"))?;

    let mut content_length: Option<usize> = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let trimmed = value.trim();
            if name.eq_ignore_ascii_case("transfer-encoding")
                && trimmed.to_ascii_lowercase().contains("chunked")
            {
                return Err("forwarded response uses unsupported chunked encoding".to_owned());
            }
            if name.eq_ignore_ascii_case("content-length") {
                let parsed = trimmed
                    .parse::<usize>()
                    .map_err(|_| "forwarded response has non-numeric Content-Length".to_owned())?;
                if content_length.is_some_and(|prev| prev != parsed) {
                    return Err(
                        "forwarded response has conflicting Content-Length headers".to_owned()
                    );
                }
                content_length = Some(parsed);
            }
        }
    }

    let body = bytes
        .get(split.saturating_add(4)..)
        .ok_or_else(|| "forwarded response body slice out of bounds".to_owned())?;
    if let Some(expected) = content_length
        && body.len() != expected
    {
        return Err(format!(
            "forwarded response truncated: expected {expected} body bytes, got {}",
            body.len()
        ));
    }

    let value = if body.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(body)
            .map_err(|err| format!("forwarded response body is not JSON: {err}"))?
    };
    Ok(crate::http::Response::new(status, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_NONCE: &str = "0123456789abcdef0123456789abcdef";

    fn test_key() -> Result<ClusterKey, String> {
        ClusterKey::derive(b"cluster-forward-test-secret-0123456789").map_err(|e| e.to_string())
    }

    fn signed_request(key: &ClusterKey, input: &ForwardMacInput<'_>) -> crate::http::Request {
        let mac = compute_forward_mac(key, input).to_hex().to_string();
        let mut headers = vec![
            (
                HEADER_FORWARD_HOP.to_ascii_lowercase(),
                input.hop.to_owned(),
            ),
            (
                HEADER_FORWARD_NODE.to_ascii_lowercase(),
                input.forwarding_node_id.to_owned(),
            ),
            (
                HEADER_FORWARD_TS.to_ascii_lowercase(),
                input.ts_ms.to_string(),
            ),
            (
                HEADER_FORWARD_NONCE.to_ascii_lowercase(),
                input.nonce.to_owned(),
            ),
            (
                HEADER_FORWARD_PEER.to_ascii_lowercase(),
                input.peer_machine.to_owned(),
            ),
            (HEADER_FORWARD_MAC.to_ascii_lowercase(), mac),
        ];
        if let Some(user) = input.peer_user_login {
            headers.push((HEADER_FORWARD_USER.to_ascii_lowercase(), user.to_owned()));
        }
        if let Some(ct) = input.content_type {
            headers.push(("content-type".to_owned(), ct.to_owned()));
        }
        if let Some(auth) = input.authorization {
            headers.push(("authorization".to_owned(), auth.to_owned()));
        }
        crate::http::Request {
            method: input.method.to_owned(),
            path: input.path.to_owned(),
            query: input.query.map(str::to_owned),
            body: input.body.to_vec(),
            headers,
            authorization: input.authorization.map(str::to_owned),
            if_none_match: None,
        }
    }

    fn has_peer(id: &str) -> bool {
        matches!(id, "aspen1" | "aspen3")
    }

    #[test]
    fn valid_forwarded_request_verifies_with_and_without_optional_fields() -> Result<(), String> {
        let key = test_key()?;
        let now = 1_700_000_000_000_u64;

        let req = signed_request(
            &key,
            &ForwardMacInput {
                forwarding_node_id: "aspen1",
                target_node_id: "britton-desktop",
                ts_ms: now,
                hop: "1",
                nonce: TEST_NONCE,
                peer_machine: "britton-desktop",
                peer_user_login: Some("britton@example.com"),
                method: "POST",
                path: "/v1/claims",
                query: Some("dry_run=false"),
                body: br#"{"scope":"onix/kiln crates/kiln-fleet"}"#,
                authorization: Some("Bearer kiln_scoped_token"),
                content_type: Some("application/json"),
            },
        );
        assert!(has_any_forward_header(&req));
        assert!(has_forward_hop_header(&req));
        let verified = verify_forwarded_headers(&key, "britton-desktop", has_peer, &req, now)?;
        assert_eq!(
            verified,
            VerifiedForward {
                forwarding_node_id: "aspen1".to_owned(),
                ts_ms: now,
                nonce: TEST_NONCE.to_owned(),
                peer_machine: "britton-desktop".to_owned(),
                peer_user_login: Some("britton@example.com".to_owned()),
            }
        );

        // Bearer-only caller (empty peer_machine, no user_login, no query, no content-type).
        let bearer_req = signed_request(
            &key,
            &ForwardMacInput {
                forwarding_node_id: "aspen3",
                target_node_id: "britton-desktop",
                ts_ms: now.saturating_sub(FORWARD_MAX_SKEW_MS),
                hop: "1",
                nonce: TEST_NONCE,
                peer_machine: "",
                peer_user_login: None,
                method: "POST",
                path: "/v1/claims",
                query: None,
                body: b"{}",
                authorization: Some("Bearer kiln_only"),
                content_type: None,
            },
        );
        let verified_bearer =
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &bearer_req, now)?;
        assert_eq!(verified_bearer.peer_machine, "");
        assert_eq!(verified_bearer.peer_user_login, None);
        assert_eq!(verified_bearer.forwarding_node_id, "aspen3");

        // Exact +30s boundary is accepted.
        let future_edge = signed_request(
            &key,
            &ForwardMacInput {
                forwarding_node_id: "aspen1",
                target_node_id: "britton-desktop",
                ts_ms: now.saturating_add(FORWARD_MAX_SKEW_MS),
                hop: "1",
                nonce: TEST_NONCE,
                peer_machine: "worker-a",
                peer_user_login: None,
                method: "POST",
                path: "/v1/claims",
                query: None,
                body: b"{}",
                authorization: None,
                content_type: None,
            },
        );
        verify_forwarded_headers(&key, "britton-desktop", has_peer, &future_edge, now)?;
        Ok(())
    }

    #[test]
    fn rejects_tampered_fields_auth_stripping_and_cross_target_replay() -> Result<(), String> {
        let key = test_key()?;
        let now = 1_700_000_000_000_u64;
        let base = signed_request(
            &key,
            &ForwardMacInput {
                forwarding_node_id: "aspen1",
                target_node_id: "britton-desktop",
                ts_ms: now,
                hop: "1",
                nonce: TEST_NONCE,
                peer_machine: "britton-desktop",
                peer_user_login: Some("alice@example.com"),
                method: "POST",
                path: "/v1/claims",
                query: Some("a=1"),
                body: br#"{"x":1}"#,
                authorization: Some("Bearer kiln_downscoped"),
                content_type: Some("application/json"),
            },
        );

        // Stripping Authorization (to escalate operator peer to Admin) MUST fail MAC!
        let mut stripped_auth = base.clone();
        stripped_auth.authorization = None;
        stripped_auth
            .headers
            .retain(|(name, _)| !name.eq_ignore_ascii_case("authorization"));
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &stripped_auth, now)
                .is_err()
        );

        // Mutating Authorization MUST fail MAC.
        let mut altered_auth = base.clone();
        altered_auth.authorization = Some("Bearer kiln_other".to_owned());
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &altered_auth, now)
                .is_err()
        );

        // Mutating or duplicating Content-Type MUST fail.
        let mut altered_ct = base.clone();
        for (name, value) in &mut altered_ct.headers {
            if name == "content-type" {
                *value = "text/plain".to_owned();
            }
        }
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &altered_ct, now).is_err()
        );
        let mut dup_ct = base.clone();
        dup_ct
            .headers
            .push(("content-type".to_owned(), "application/json".to_owned()));
        assert!(verify_forwarded_headers(&key, "britton-desktop", has_peer, &dup_ct, now).is_err());

        // Cross-voter replay (verifying on `aspen3` instead of `britton-desktop`) MUST fail MAC!
        assert!(verify_forwarded_headers(&key, "aspen3", |_| true, &base, now).is_err());

        // Method / path / query / body / peer / user / node / nonce / key tampering.
        let mut bad_method = base.clone();
        bad_method.method = "PUT".to_owned();
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &bad_method, now).is_err()
        );

        let mut bad_path = base.clone();
        bad_path.path = "/v1/tokens".to_owned();
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &bad_path, now).is_err()
        );

        let mut bad_query = base.clone();
        bad_query.query = Some("a=2".to_owned());
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &bad_query, now).is_err()
        );

        let mut dropped_query = base.clone();
        dropped_query.query = None;
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &dropped_query, now)
                .is_err()
        );

        let mut bad_body = base.clone();
        bad_body.body = br#"{"x":2}"#.to_vec();
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &bad_body, now).is_err()
        );

        let mut bad_peer = base.clone();
        for (name, value) in &mut bad_peer.headers {
            if name == "x-kiln-cluster-forward-peer" {
                *value = "other-host".to_owned();
            }
        }
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &bad_peer, now).is_err()
        );

        let mut bad_user = base.clone();
        for (name, value) in &mut bad_user.headers {
            if name == "x-kiln-cluster-forward-user" {
                *value = "mallory@example.com".to_owned();
            }
        }
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &bad_user, now).is_err()
        );

        let mut bad_node = base.clone();
        for (name, value) in &mut bad_node.headers {
            if name == "x-kiln-cluster-forward-node" {
                *value = "aspen3".to_owned();
            }
        }
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &bad_node, now).is_err()
        );

        let mut bad_nonce = base.clone();
        for (name, value) in &mut bad_nonce.headers {
            if name == "x-kiln-cluster-forward-nonce" {
                *value = "fedcba9876543210fedcba9876543210".to_owned();
            }
        }
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &bad_nonce, now).is_err()
        );

        let other_key = ClusterKey::derive(b"different-cluster-secret-0123456789!!")
            .map_err(|e| e.to_string())?;
        assert!(
            verify_forwarded_headers(&other_key, "britton-desktop", has_peer, &base, now).is_err()
        );

        // Uppercase MAC hex must be rejected.
        let mut upper_mac = base;
        for (name, value) in &mut upper_mac.headers {
            if name == "x-kiln-cluster-forward-mac" {
                *value = value.to_ascii_uppercase();
            }
        }
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &upper_mac, now).is_err()
        );
        Ok(())
    }

    #[test]
    fn rejects_expired_future_unknown_self_hop_and_nonce_violations() -> Result<(), String> {
        let key = test_key()?;
        let now = 1_700_000_000_000_u64;
        let mk = |forwarding_node_id, ts_ms, hop, nonce| {
            signed_request(
                &key,
                &ForwardMacInput {
                    forwarding_node_id,
                    target_node_id: "britton-desktop",
                    ts_ms,
                    hop,
                    nonce,
                    peer_machine: "worker-a",
                    peer_user_login: None,
                    method: "POST",
                    path: "/v1/claims",
                    query: None,
                    body: b"{}",
                    authorization: None,
                    content_type: None,
                },
            )
        };

        let expired = mk(
            "aspen1",
            now.saturating_sub(FORWARD_MAX_SKEW_MS.saturating_add(1)),
            "1",
            TEST_NONCE,
        );
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &expired, now).is_err()
        );

        let future = mk(
            "aspen1",
            now.saturating_add(FORWARD_MAX_SKEW_MS.saturating_add(1)),
            "1",
            TEST_NONCE,
        );
        assert!(verify_forwarded_headers(&key, "britton-desktop", has_peer, &future, now).is_err());

        let unknown = mk("rogue-node", now, "1", TEST_NONCE);
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &unknown, now).is_err()
        );

        let self_node = mk("britton-desktop", now, "1", TEST_NONCE);
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", |_| true, &self_node, now).is_err()
        );

        for bad_hop in ["0", "2", ""] {
            let wrong_hop = mk("aspen1", now, bad_hop, TEST_NONCE);
            assert!(
                verify_forwarded_headers(&key, "britton-desktop", has_peer, &wrong_hop, now)
                    .is_err(),
                "hop={bad_hop:?} must fail"
            );
        }

        for bad_nonce in ["", "short", "0123456789ABCDEF0123456789abcdef"] {
            let wrong_nonce = mk("aspen1", now, "1", bad_nonce);
            assert!(
                verify_forwarded_headers(&key, "britton-desktop", has_peer, &wrong_nonce, now)
                    .is_err(),
                "nonce={bad_nonce:?} must fail"
            );
        }

        let mut missing_hop = mk("aspen1", now, "1", TEST_NONCE);
        missing_hop
            .headers
            .retain(|(name, _)| !name.eq_ignore_ascii_case(HEADER_FORWARD_HOP));
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &missing_hop, now).is_err()
        );

        let mut dup_peer = mk("aspen1", now, "1", TEST_NONCE);
        dup_peer.headers.push((
            HEADER_FORWARD_PEER.to_ascii_lowercase(),
            "britton-desktop".to_owned(),
        ));
        assert!(
            verify_forwarded_headers(&key, "britton-desktop", has_peer, &dup_peer, now).is_err()
        );

        let valid_req = mk("aspen1", now, "1", TEST_NONCE);
        assert!(verify_forwarded_request(None, &valid_req, now).is_err());
        Ok(())
    }

    #[test]
    fn replay_cache_rejects_duplicates_prunes_expired_and_fails_closed_when_full() {
        let mut cache = ForwardReplayCache::default();
        let now = 1_700_000_000_000_u64;

        assert!(
            cache
                .check_and_insert("aspen1", TEST_NONCE, now, now)
                .is_ok()
        );
        // Duplicate within skew window is rejected.
        assert!(
            cache
                .check_and_insert("aspen1", TEST_NONCE, now, now + 100)
                .is_err()
        );
        // Different node with same nonce is independent.
        assert!(
            cache
                .check_and_insert("aspen3", TEST_NONCE, now, now)
                .is_ok()
        );
        // Expired entry is pruned and accepted once past window.
        let after_window = now.saturating_add(FORWARD_MAX_SKEW_MS.saturating_add(1));
        assert!(
            cache
                .check_and_insert("aspen1", TEST_NONCE, after_window, after_window)
                .is_ok()
        );

        // Filling with MAX_FORWARD_REPLAY_ENTRIES unexpired nonces fails closed.
        let mut full = ForwardReplayCache::default();
        for idx in 0..MAX_FORWARD_REPLAY_ENTRIES {
            let nonce = format!("{idx:032x}");
            assert!(full.check_and_insert("aspen1", &nonce, now, now).is_ok());
        }
        assert!(
            full.check_and_insert("aspen1", "ffffffffffffffffffffffffffffffff", now, now)
                .is_err()
        );
        // Once those entries expire, pruning recovers capacity.
        assert!(
            full.check_and_insert(
                "aspen1",
                "ffffffffffffffffffffffffffffffff",
                after_window,
                after_window,
            )
            .is_ok()
        );
    }

    #[test]
    fn mac_distinguishes_none_vs_some_empty_for_optional_fields() -> Result<(), String> {
        let key = test_key()?;
        let base = ForwardMacInput {
            forwarding_node_id: "aspen1",
            target_node_id: "britton-desktop",
            ts_ms: 100,
            hop: "1",
            nonce: TEST_NONCE,
            peer_machine: "worker",
            peer_user_login: None,
            method: "POST",
            path: "/v1/claims",
            query: None,
            body: b"{}",
            authorization: None,
            content_type: None,
        };
        let mac_base = compute_forward_mac(&key, &base);
        let mac_empty_user = compute_forward_mac(
            &key,
            &ForwardMacInput {
                peer_user_login: Some(""),
                ..base
            },
        );
        let mac_empty_query = compute_forward_mac(
            &key,
            &ForwardMacInput {
                query: Some(""),
                ..base
            },
        );
        let mac_empty_auth = compute_forward_mac(
            &key,
            &ForwardMacInput {
                authorization: Some(""),
                ..base
            },
        );
        let mac_empty_ct = compute_forward_mac(
            &key,
            &ForwardMacInput {
                content_type: Some(""),
                ..base
            },
        );
        assert_ne!(mac_base, mac_empty_user);
        assert_ne!(mac_base, mac_empty_query);
        assert_ne!(mac_base, mac_empty_auth);
        assert_ne!(mac_base, mac_empty_ct);
        Ok(())
    }

    #[test]
    fn read_response_enforces_overall_deadline_against_trickling_peer() -> Result<(), String> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let server = std::thread::spawn(move || {
            if let Ok((mut conn, _)) = listener.accept() {
                let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n");
                let _ = conn.flush();
                // Trickle 1 byte every 50ms for 600ms (exceeds 150ms total deadline).
                for _ in 0..12 {
                    std::thread::sleep(Duration::from_millis(50));
                    if conn.write_all(b"{").is_err() {
                        break;
                    }
                    let _ = conn.flush();
                }
            }
        });
        let mut client = TcpStream::connect(addr).map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_millis(150);
        let outcome = read_response_bounded(&mut client, &addr.to_string(), deadline);
        drop(client);
        let _ = server.join();
        assert!(
            matches!(
                outcome,
                Err(ForwardError::PostSendIndeterminate { status: 504, .. })
            ),
            "trickling peer must hit overall 504 deadline, got: {outcome:?}"
        );
        Ok(())
    }
}
