//! Bounded ephemeral P2P worker presence over `iroh-gossip` and `iroh-smol-kv`.
//!
//! # Authority Boundary (`r[kiln.n0.chaos_p2p.gossip_presence.no_fenced_authority]`)
//!
//! This module carries **strictly non-authoritative**, TTL-bounded worker
//! liveness, capability, and cache-warmth hints. Authoritative fenced claims,
//! leases, and work ownership stay exclusively in Kiln's durable SQLite
//! authority. Keys or records targeting reserved authority namespaces
//! (`claim/`, `fence/`, `claims/`, `fences/`, `lease/`, `leases/`) are
//! rejected fail-closed both before signing/broadcasting and when reading from
//! the replicated store.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use iroh::address_lookup::MemoryLookup;
use iroh::endpoint::presets;
use iroh::protocol::Router;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey, Watcher};
use iroh_gossip::{Gossip, TopicId};
use iroh_smol_kv::{Client as KvClient, Config as KvConfig, ExpiryConfig, WriteScope};
use iroh_tickets::Ticket;
use iroh_tickets::endpoint::EndpointTicket;
use serde::{Deserialize, Serialize};

/// Maximum distinct peer scopes retained in a bounded ephemeral presence view.
pub const MAX_PRESENCE_PEERS: usize = 256;
/// Maximum byte length of a presence key.
pub const MAX_PRESENCE_KEY_BYTES: usize = 128;
/// Maximum serialized byte length of a `PresenceRecord` value.
pub const MAX_PRESENCE_VALUE_BYTES: usize = 2048;
/// Minimum allowed presence TTL in milliseconds (`> 0`).
pub const MIN_PRESENCE_TTL_MS: u64 = 1;
/// Default ephemeral presence TTL in milliseconds (30 seconds).
pub const DEFAULT_PRESENCE_TTL_MS: u64 = 30_000;
/// Maximum allowed ephemeral presence TTL in milliseconds (5 minutes).
pub const MAX_PRESENCE_TTL_MS: u64 = 300_000;
/// Maximum capability entries per `PresenceRecord`.
pub const MAX_PRESENCE_CAPABILITIES: usize = 32;
/// Maximum byte length of a single capability string.
pub const MAX_CAPABILITY_BYTES: usize = 64;
/// Maximum cache-hint entries per `PresenceRecord`.
pub const MAX_CACHE_HINTS: usize = 32;
/// Maximum byte length of a single cache-hint string.
pub const MAX_CACHE_HINT_BYTES: usize = 128;
/// Maximum byte length of a `worker_id`.
pub const MAX_WORKER_ID_BYTES: usize = 128;
/// Maximum byte length of an encoded bootstrap ticket string.
pub const MAX_BOOTSTRAP_TICKET_BYTES: usize = 4096;
/// Maximum bounded byte length for redacted transport diagnostics.
pub const MAX_TRANSPORT_DETAIL_BYTES: usize = 192;
/// Maximum anti-entropy sync interval accepted in configuration (1 hour).
pub const MAX_ANTI_ENTROPY_INTERVAL_MS: u64 = 3_600_000;
/// Bounded timeout waiting for local endpoint address initialization.
pub const ENDPOINT_ADDR_INIT_TIMEOUT: Duration = Duration::from_secs(5);
/// Default 32-byte `iroh-gossip` topic identifier for Kiln ephemeral presence.
pub const DEFAULT_PRESENCE_TOPIC_BYTES: [u8; 32] = *b"kiln.swarm.ephemeral-presence.v1";
/// Reserved authority namespaces that P2P gossip presence must never carry.
pub const RESERVED_AUTHORITY_NAMESPACES: &[&str] =
    &["claim", "claims", "fence", "fences", "lease", "leases"];

/// Structured fail-closed error for ephemeral gossip presence operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GossipPresenceError {
    EmptyKey,
    KeyTooLong { len: usize, max: usize },
    InvalidKeyFormat { reason: &'static str },
    ReservedAuthorityNamespace { namespace: String },
    ValueTooLarge { len: usize, max: usize },
    InvalidRecord { reason: &'static str },
    TtlOutOfRange { ttl_ms: u64, min: u64, max: u64 },
    MalformedTicket,
    PeerCapacityExceeded { max: usize },
    Encoding { reason: &'static str },
    Transport { detail: String },
}

impl fmt::Display for GossipPresenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyKey => write!(f, "presence key must not be empty"),
            Self::KeyTooLong { len, max } => {
                write!(f, "presence key length {len} exceeds max {max} bytes")
            }
            Self::InvalidKeyFormat { reason } => write!(f, "invalid presence key: {reason}"),
            Self::ReservedAuthorityNamespace { namespace } => write!(
                f,
                "reserved authority namespace '{namespace}' is forbidden in ephemeral gossip presence"
            ),
            Self::ValueTooLarge { len, max } => {
                write!(f, "presence value length {len} exceeds max {max} bytes")
            }
            Self::InvalidRecord { reason } => write!(f, "invalid presence record: {reason}"),
            Self::TtlOutOfRange { ttl_ms, min, max } => {
                write!(
                    f,
                    "presence ttl_ms {ttl_ms} is outside allowed range {min}..={max}"
                )
            }
            Self::MalformedTicket => write!(f, "malformed endpoint bootstrap ticket [REDACTED]"),
            Self::PeerCapacityExceeded { max } => {
                write!(f, "ephemeral presence peer capacity {max} exceeded")
            }
            Self::Encoding { reason } => write!(f, "presence encoding error: {reason}"),
            Self::Transport { detail } => write!(f, "ephemeral presence transport error: {detail}"),
        }
    }
}

impl std::error::Error for GossipPresenceError {}

/// Coarse ephemeral worker availability state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerLiveness {
    Online,
    Busy,
    Draining,
}

/// Ephemeral worker liveness, capability, and cache-warmth presence hint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresenceRecord {
    pub worker_id: String,
    pub status: WorkerLiveness,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub cache_hints: Vec<String>,
    pub observed_at_ms: u64,
    pub ttl_ms: u64,
}

impl PresenceRecord {
    /// Validate all bounds, TTL constraints, and non-authority invariants.
    ///
    /// # Errors
    /// Returns [`GossipPresenceError`] if any field exceeds bounds, carries a
    /// reserved claim/fence namespace, has an out-of-range TTL, or overflows.
    pub fn validate(&self) -> Result<(), GossipPresenceError> {
        validate_bounded_text(&self.worker_id, MAX_WORKER_ID_BYTES, "worker_id")?;
        if let Some(ns) = detect_reserved_authority_token(&self.worker_id) {
            return Err(GossipPresenceError::ReservedAuthorityNamespace { namespace: ns });
        }

        if self.capabilities.len() > MAX_PRESENCE_CAPABILITIES {
            return Err(GossipPresenceError::InvalidRecord {
                reason: "too many capabilities",
            });
        }
        for cap in &self.capabilities {
            validate_bounded_text(cap, MAX_CAPABILITY_BYTES, "capability")?;
            if let Some(ns) = detect_reserved_authority_token(cap) {
                return Err(GossipPresenceError::ReservedAuthorityNamespace { namespace: ns });
            }
        }

        if self.cache_hints.len() > MAX_CACHE_HINTS {
            return Err(GossipPresenceError::InvalidRecord {
                reason: "too many cache_hints",
            });
        }
        for hint in &self.cache_hints {
            validate_bounded_text(hint, MAX_CACHE_HINT_BYTES, "cache_hint")?;
            if let Some(ns) = detect_reserved_authority_token(hint) {
                return Err(GossipPresenceError::ReservedAuthorityNamespace { namespace: ns });
            }
        }

        if self.observed_at_ms == 0 {
            return Err(GossipPresenceError::InvalidRecord {
                reason: "observed_at_ms must be greater than zero",
            });
        }

        validate_ttl_ms(self.ttl_ms)?;

        if self.observed_at_ms.checked_add(self.ttl_ms).is_none() {
            return Err(GossipPresenceError::InvalidRecord {
                reason: "observed_at_ms + ttl_ms overflows u64",
            });
        }

        Ok(())
    }

    /// Return the Unix-millisecond expiration timestamp, if representable.
    #[must_use]
    pub const fn expires_at_ms(&self) -> Option<u64> {
        self.observed_at_ms.checked_add(self.ttl_ms)
    }

    /// Return `true` if the record is expired (or malformed/overflowing) at `now_ms`.
    #[must_use]
    pub fn is_expired(&self, now_ms: u64) -> bool {
        self.expires_at_ms()
            .is_none_or(|expires_at| now_ms >= expires_at)
    }

    /// Validate and serialize to bounded JSON bytes (`<= MAX_PRESENCE_VALUE_BYTES`).
    ///
    /// # Errors
    /// Returns [`GossipPresenceError`] when validation fails or encoded bytes
    /// exceed [`MAX_PRESENCE_VALUE_BYTES`].
    pub fn to_bounded_bytes(&self) -> Result<Vec<u8>, GossipPresenceError> {
        self.validate()?;
        let encoded = serde_json::to_vec(self).map_err(|_| GossipPresenceError::Encoding {
            reason: "failed to serialize PresenceRecord",
        })?;
        if encoded.len() > MAX_PRESENCE_VALUE_BYTES {
            return Err(GossipPresenceError::ValueTooLarge {
                len: encoded.len(),
                max: MAX_PRESENCE_VALUE_BYTES,
            });
        }
        Ok(encoded)
    }

    /// Parse and validate a `PresenceRecord` from bounded JSON bytes.
    ///
    /// # Errors
    /// Returns [`GossipPresenceError`] if the byte slice exceeds
    /// [`MAX_PRESENCE_VALUE_BYTES`], fails JSON decoding, or violates record
    /// invariants.
    pub fn from_bounded_bytes(bytes: &[u8]) -> Result<Self, GossipPresenceError> {
        if bytes.len() > MAX_PRESENCE_VALUE_BYTES {
            return Err(GossipPresenceError::ValueTooLarge {
                len: bytes.len(),
                max: MAX_PRESENCE_VALUE_BYTES,
            });
        }
        let record: Self =
            serde_json::from_slice(bytes).map_err(|_| GossipPresenceError::Encoding {
                reason: "failed to decode PresenceRecord",
            })?;
        record.validate()?;
        Ok(record)
    }
}

/// Validate a presence TTL in milliseconds against `MIN_PRESENCE_TTL_MS..=MAX_PRESENCE_TTL_MS`.
///
/// # Errors
/// Returns [`GossipPresenceError::TtlOutOfRange`] when out of bounds.
pub fn validate_ttl_ms(ttl_ms: u64) -> Result<(), GossipPresenceError> {
    if !(MIN_PRESENCE_TTL_MS..=MAX_PRESENCE_TTL_MS).contains(&ttl_ms) {
        return Err(GossipPresenceError::TtlOutOfRange {
            ttl_ms,
            min: MIN_PRESENCE_TTL_MS,
            max: MAX_PRESENCE_TTL_MS,
        });
    }
    Ok(())
}

/// Validate a presence key and reject reserved authoritative claim/fence namespaces.
///
/// # Errors
/// Returns [`GossipPresenceError`] for empty, oversized, malformed, or reserved
/// `claim/` / `fence/` / `lease/` namespace keys.
pub fn validate_presence_key(key: &str) -> Result<(), GossipPresenceError> {
    if key.is_empty() {
        return Err(GossipPresenceError::EmptyKey);
    }
    if key.len() > MAX_PRESENCE_KEY_BYTES {
        return Err(GossipPresenceError::KeyTooLong {
            len: key.len(),
            max: MAX_PRESENCE_KEY_BYTES,
        });
    }
    if key
        .chars()
        .any(|ch| ch.is_control() || ch.is_ascii_whitespace())
    {
        return Err(GossipPresenceError::InvalidKeyFormat {
            reason: "key must not contain control or whitespace characters",
        });
    }
    if key.starts_with('/') || key.ends_with('/') || key.contains("//") {
        return Err(GossipPresenceError::InvalidKeyFormat {
            reason: "key must not have leading, trailing, or empty path segments",
        });
    }

    for segment in key.split('/') {
        if let Some(ns) = detect_reserved_authority_segment(segment) {
            return Err(GossipPresenceError::ReservedAuthorityNamespace { namespace: ns });
        }
    }

    Ok(())
}

/// Validate raw presence key bytes before UTF-8 decoding.
///
/// # Errors
/// Returns [`GossipPresenceError`] if oversized, non-UTF-8, malformed, or
/// targeting a reserved authority namespace.
pub fn validate_presence_key_bytes(key: &[u8]) -> Result<&str, GossipPresenceError> {
    if key.len() > MAX_PRESENCE_KEY_BYTES {
        return Err(GossipPresenceError::KeyTooLong {
            len: key.len(),
            max: MAX_PRESENCE_KEY_BYTES,
        });
    }
    let key_str = std::str::from_utf8(key).map_err(|_| GossipPresenceError::InvalidKeyFormat {
        reason: "key must be valid UTF-8",
    })?;
    validate_presence_key(key_str)?;
    Ok(key_str)
}

fn validate_bounded_text(
    value: &str,
    max_bytes: usize,
    field: &'static str,
) -> Result<(), GossipPresenceError> {
    if value.is_empty() || value.trim().is_empty() {
        return Err(GossipPresenceError::InvalidRecord {
            reason: match field {
                "worker_id" => "worker_id must not be empty",
                "capability" => "capability must not be empty",
                _ => "cache_hint must not be empty",
            },
        });
    }
    if value.len() > max_bytes {
        return Err(GossipPresenceError::InvalidRecord {
            reason: match field {
                "worker_id" => "worker_id exceeds byte limit",
                "capability" => "capability exceeds byte limit",
                _ => "cache_hint exceeds byte limit",
            },
        });
    }
    if value.chars().any(char::is_control) {
        return Err(GossipPresenceError::InvalidRecord {
            reason: "record text must not contain control characters",
        });
    }
    Ok(())
}

fn detect_reserved_authority_segment(segment: &str) -> Option<String> {
    let lower = segment.to_ascii_lowercase();
    for &ns in RESERVED_AUTHORITY_NAMESPACES {
        if lower == ns
            || lower.starts_with(&format!("{ns}:"))
            || lower.starts_with(&format!("{ns}."))
        {
            return Some(format!("{ns}/"));
        }
    }
    None
}

fn detect_reserved_authority_token(token: &str) -> Option<String> {
    let lower = token.trim().to_ascii_lowercase();
    for segment in lower.split('/') {
        if let Some(ns) = detect_reserved_authority_segment(segment) {
            return Some(ns);
        }
    }
    None
}

/// Redacted bootstrap ticket wrapper around [`iroh_tickets::endpoint::EndpointTicket`].
///
/// Its [`fmt::Debug`] implementation redacts raw ticket material, IP addresses,
/// and relay URLs so diagnostics never leak connection tokens.
#[derive(Clone, PartialEq, Eq)]
pub struct BootstrapTicket {
    inner: EndpointTicket,
}

impl fmt::Debug for BootstrapTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BootstrapTicket")
            .field(
                "endpoint_id",
                &format_args!("{}", self.endpoint_id().fmt_short()),
            )
            .field("addr_count", &self.inner.endpoint_addr().addrs.len())
            .field("ticket", &"[REDACTED]")
            .finish()
    }
}

impl BootstrapTicket {
    /// Construct a bootstrap ticket from an [`EndpointAddr`].
    #[must_use]
    pub fn from_endpoint_addr(addr: EndpointAddr) -> Self {
        Self {
            inner: EndpointTicket::new(addr),
        }
    }

    /// Wrap an existing [`EndpointTicket`].
    #[must_use]
    pub const fn from_ticket(ticket: EndpointTicket) -> Self {
        Self { inner: ticket }
    }

    /// Parse and validate an encoded [`EndpointTicket`] string.
    ///
    /// # Errors
    /// Returns [`GossipPresenceError::MalformedTicket`] without echoing the
    /// raw input if the ticket is empty, oversized, contains whitespace/control
    /// characters, or fails decoding.
    pub fn parse(raw: &str) -> Result<Self, GossipPresenceError> {
        if raw.is_empty()
            || raw.len() > MAX_BOOTSTRAP_TICKET_BYTES
            || raw.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return Err(GossipPresenceError::MalformedTicket);
        }
        let inner =
            EndpointTicket::decode_string(raw).map_err(|_| GossipPresenceError::MalformedTicket)?;
        Ok(Self { inner })
    }

    /// Encode the underlying [`EndpointTicket`] to its canonical string form.
    #[must_use]
    pub fn to_ticket_string(&self) -> String {
        Ticket::encode_string(&self.inner)
    }

    /// Return the target [`EndpointId`].
    #[must_use]
    pub fn endpoint_id(&self) -> EndpointId {
        self.inner.endpoint_addr().id
    }

    /// Return the target [`EndpointAddr`].
    #[must_use]
    pub fn endpoint_addr(&self) -> &EndpointAddr {
        self.inner.endpoint_addr()
    }

    /// Extract the inner [`EndpointTicket`].
    #[must_use]
    pub fn into_endpoint_ticket(self) -> EndpointTicket {
        self.inner
    }
}

/// Active peer presence entry returned from queries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerPresence {
    pub peer_id: EndpointId,
    pub key: String,
    pub record: PresenceRecord,
}

/// Pure bounded in-memory directory enforcing peer caps and TTL eviction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PresenceDirectory {
    entries: BTreeMap<EndpointId, BTreeMap<String, PresenceRecord>>,
}

impl PresenceDirectory {
    /// Create an empty presence directory.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of distinct peer scopes currently retained.
    #[must_use]
    pub fn peer_count(&self) -> usize {
        self.entries.len()
    }

    /// Total number of presence records across all retained peers.
    #[must_use]
    pub fn record_count(&self) -> usize {
        self.entries.values().map(BTreeMap::len).sum()
    }

    /// Evict all records expired at `now_ms`, returning the count removed.
    pub fn evict_expired(&mut self, now_ms: u64) -> usize {
        let mut evicted = 0usize;
        self.entries.retain(|_, per_peer| {
            let before = per_peer.len();
            per_peer.retain(|_, record| !record.is_expired(now_ms));
            evicted = evicted.saturating_add(before.saturating_sub(per_peer.len()));
            !per_peer.is_empty()
        });
        evicted
    }

    /// Insert a validated, non-expired presence record, enforcing [`MAX_PRESENCE_PEERS`].
    ///
    /// # Errors
    /// Returns [`GossipPresenceError`] if the key or record is invalid, in a
    /// reserved authority namespace, already expired at `now_ms`, or inserting a
    /// new peer would exceed [`MAX_PRESENCE_PEERS`].
    pub fn insert(
        &mut self,
        peer_id: EndpointId,
        key: &str,
        record: PresenceRecord,
        now_ms: u64,
    ) -> Result<bool, GossipPresenceError> {
        validate_presence_key(key)?;
        record.validate()?;
        if record.is_expired(now_ms) {
            return Ok(false);
        }

        let _ = self.evict_expired(now_ms);
        if !self.entries.contains_key(&peer_id) && self.entries.len() >= MAX_PRESENCE_PEERS {
            return Err(GossipPresenceError::PeerCapacityExceeded {
                max: MAX_PRESENCE_PEERS,
            });
        }

        let per_peer = self.entries.entry(peer_id).or_default();
        if let Some(existing) = per_peer.get(key)
            && existing.observed_at_ms > record.observed_at_ms
        {
            return Ok(false);
        }
        per_peer.insert(key.to_owned(), record);
        Ok(true)
    }

    /// Return all non-expired entries at `now_ms`, ordered deterministically.
    #[must_use]
    pub fn active_entries(&self, now_ms: u64) -> Vec<PeerPresence> {
        let mut out = Vec::new();
        for (peer_id, per_peer) in &self.entries {
            for (key, record) in per_peer {
                if !record.is_expired(now_ms) {
                    out.push(PeerPresence {
                        peer_id: *peer_id,
                        key: key.clone(),
                        record: record.clone(),
                    });
                }
            }
        }
        out
    }
}

/// Configuration for [`EphemeralPresenceNode`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EphemeralPresenceConfig {
    /// Gossip topic identifier shared by participating peers.
    pub topic_id: TopicId,
    /// Enable n0 relays and DNS discovery (disabled for loopback/direct-only).
    pub relay_enabled: bool,
    /// Bind exclusively to `127.0.0.1:0` (useful for isolated local tests).
    pub bind_loopback_only: bool,
    /// Default presence TTL applied by convenience builders.
    pub default_ttl_ms: u64,
    /// Periodic anti-entropy republish interval for `iroh-smol-kv`.
    pub anti_entropy_interval: Duration,
    /// Fast anti-entropy interval triggered on neighbor join.
    pub fast_anti_entropy_interval: Duration,
}

impl Default for EphemeralPresenceConfig {
    fn default() -> Self {
        Self {
            topic_id: TopicId::from_bytes(DEFAULT_PRESENCE_TOPIC_BYTES),
            relay_enabled: false,
            bind_loopback_only: false,
            default_ttl_ms: DEFAULT_PRESENCE_TTL_MS,
            anti_entropy_interval: Duration::from_secs(30),
            fast_anti_entropy_interval: Duration::from_millis(250),
        }
    }
}

impl EphemeralPresenceConfig {
    /// Configuration tuned for isolated loopback multi-node tests.
    #[must_use]
    pub fn loopback_test(topic_id: TopicId) -> Self {
        Self {
            topic_id,
            relay_enabled: false,
            bind_loopback_only: true,
            default_ttl_ms: DEFAULT_PRESENCE_TTL_MS,
            anti_entropy_interval: Duration::from_millis(250),
            fast_anti_entropy_interval: Duration::from_millis(50),
        }
    }

    /// Validate configuration bounds without performing any I/O.
    ///
    /// # Errors
    /// Returns [`GossipPresenceError`] if TTL or anti-entropy intervals are out
    /// of bounds.
    pub fn validate(&self) -> Result<(), GossipPresenceError> {
        validate_ttl_ms(self.default_ttl_ms)?;
        let max_interval = Duration::from_millis(MAX_ANTI_ENTROPY_INTERVAL_MS);
        if self.anti_entropy_interval.is_zero() || self.anti_entropy_interval > max_interval {
            return Err(GossipPresenceError::InvalidRecord {
                reason: "anti_entropy_interval out of range",
            });
        }
        if self.fast_anti_entropy_interval.is_zero()
            || self.fast_anti_entropy_interval > max_interval
        {
            return Err(GossipPresenceError::InvalidRecord {
                reason: "fast_anti_entropy_interval out of range",
            });
        }
        Ok(())
    }
}

/// Ephemeral P2P presence node running `iroh::Endpoint` + `iroh_gossip::Gossip`
/// + `iroh_smol_kv::Client` over `iroh::protocol::Router`.
pub struct EphemeralPresenceNode {
    endpoint: Endpoint,
    router: Router,
    #[allow(dead_code)]
    gossip: Gossip,
    kv: KvClient,
    write_scope: WriteScope,
    address_lookup: MemoryLookup,
    config: EphemeralPresenceConfig,
}

impl fmt::Debug for EphemeralPresenceNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EphemeralPresenceNode")
            .field(
                "endpoint_id",
                &format_args!("{}", self.endpoint.id().fmt_short()),
            )
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl EphemeralPresenceNode {
    /// Bind a new node with a freshly generated Ed25519 [`SecretKey`].
    ///
    /// # Errors
    /// Returns [`GossipPresenceError`] if config/bootstrap limits are invalid or
    /// endpoint/gossip initialization fails.
    pub async fn bind(
        config: EphemeralPresenceConfig,
        bootstrap: &[BootstrapTicket],
    ) -> Result<Self, GossipPresenceError> {
        let secret_key = SecretKey::generate();
        Self::bind_with_secret_key(secret_key, config, bootstrap).await
    }

    /// Bind a new node using an explicit Ed25519 [`SecretKey`].
    ///
    /// # Errors
    /// Returns [`GossipPresenceError`] if config/bootstrap limits are invalid or
    /// endpoint/gossip initialization fails.
    pub async fn bind_with_secret_key(
        secret_key: SecretKey,
        config: EphemeralPresenceConfig,
        bootstrap: &[BootstrapTicket],
    ) -> Result<Self, GossipPresenceError> {
        config.validate()?;
        if bootstrap.len() > MAX_PRESENCE_PEERS {
            return Err(GossipPresenceError::PeerCapacityExceeded {
                max: MAX_PRESENCE_PEERS,
            });
        }

        let address_lookup = MemoryLookup::new();
        let mut bootstrap_ids = BTreeSet::new();
        for ticket in bootstrap {
            address_lookup.add_endpoint_info(ticket.endpoint_addr().clone());
            bootstrap_ids.insert(ticket.endpoint_id());
        }

        let mut builder = if config.relay_enabled {
            Endpoint::builder(presets::N0)
        } else {
            Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled)
        };
        builder = builder
            .secret_key(secret_key.clone())
            .address_lookup(address_lookup.clone());

        if config.bind_loopback_only {
            let loopback_v4 = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
            builder = builder
                .bind_addr(loopback_v4)
                .map_err(|err| redacted_transport_error("bind_addr failed", &err))?;
        }

        let endpoint = builder
            .bind()
            .await
            .map_err(|err| redacted_transport_error("endpoint bind failed", &err))?;

        let mut addr_watcher = endpoint.watch_addr();
        tokio::time::timeout(ENDPOINT_ADDR_INIT_TIMEOUT, async {
            loop {
                if !addr_watcher.get().addrs.is_empty() {
                    return Ok::<(), GossipPresenceError>(());
                }
                if addr_watcher.updated().await.is_err() {
                    return Err(GossipPresenceError::Transport {
                        detail: "endpoint address watcher closed before initialization".to_owned(),
                    });
                }
            }
        })
        .await
        .map_err(|_| GossipPresenceError::Transport {
            detail: "timed out waiting for endpoint address initialization".to_owned(),
        })??;

        let gossip = Gossip::builder().spawn(endpoint.clone());
        let router = Router::builder(endpoint.clone())
            .accept(iroh_gossip::ALPN, gossip.clone())
            .spawn();

        let bootstrap_vec: Vec<EndpointId> = bootstrap_ids.into_iter().collect();
        let topic = gossip
            .subscribe(config.topic_id, bootstrap_vec)
            .await
            .map_err(|err| redacted_transport_error("gossip subscribe failed", &err))?;

        let kv_config = KvConfig {
            anti_entropy_interval: config.anti_entropy_interval,
            fast_anti_entropy_interval: config.fast_anti_entropy_interval,
            expiry: Some(ExpiryConfig {
                horizon: Duration::from_millis(MAX_PRESENCE_TTL_MS),
                check_interval: Duration::from_secs(30),
            }),
        };
        let kv = KvClient::local(topic, kv_config);
        let write_scope = kv.write(secret_key);

        Ok(Self {
            endpoint,
            router,
            gossip,
            kv,
            write_scope,
            address_lookup,
            config,
        })
    }

    /// Return this node's Ed25519 [`EndpointId`].
    #[must_use]
    pub fn endpoint_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    /// Build a [`BootstrapTicket`] for peers to dial this node.
    #[must_use]
    pub fn bootstrap_ticket(&self) -> BootstrapTicket {
        BootstrapTicket::from_endpoint_addr(self.endpoint.addr())
    }

    /// Register a peer's [`BootstrapTicket`] and join it on the gossip topic.
    ///
    /// # Errors
    /// Returns [`GossipPresenceError::Transport`] if the gossip actor rejects
    /// the join request.
    pub async fn join_peer(&self, ticket: &BootstrapTicket) -> Result<(), GossipPresenceError> {
        self.address_lookup
            .add_endpoint_info(ticket.endpoint_addr().clone());
        self.kv
            .join_peers([ticket.endpoint_id()])
            .await
            .map_err(|err| redacted_transport_error("join_peers failed", &err))
    }

    /// Validate, sign, and broadcast an ephemeral presence record under `key`.
    ///
    /// # Errors
    /// Returns [`GossipPresenceError`] if `key` or `record` is invalid, targets
    /// a reserved authority namespace (`claim/` / `fence/`), exceeds byte
    /// limits, or gossip publication fails.
    pub async fn publish(
        &self,
        key: &str,
        record: &PresenceRecord,
    ) -> Result<(), GossipPresenceError> {
        validate_presence_key(key)?;
        let payload = record.to_bounded_bytes()?;
        self.write_scope
            .put(key.to_owned(), payload)
            .await
            .map_err(|err| redacted_transport_error("kv put failed", &err))
    }

    /// Query a single peer's active record for `key` at current wall-clock time.
    ///
    /// # Errors
    /// Returns [`GossipPresenceError`] if `key` is invalid or reserved, the
    /// stored value is malformed, or the local KV actor failed.
    pub async fn get_active(
        &self,
        peer: EndpointId,
        key: &str,
    ) -> Result<Option<PresenceRecord>, GossipPresenceError> {
        self.get_active_at(peer, key, current_unix_ms()).await
    }

    /// Query a single peer's active record for `key` evaluated against `now_ms`.
    ///
    /// # Errors
    /// Returns [`GossipPresenceError`] if `key` is invalid or reserved, the
    /// stored value is malformed, or the local KV actor failed.
    pub async fn get_active_at(
        &self,
        peer: EndpointId,
        key: &str,
        now_ms: u64,
    ) -> Result<Option<PresenceRecord>, GossipPresenceError> {
        validate_presence_key(key)?;
        let maybe_bytes = self
            .kv
            .get(peer, key.to_owned())
            .await
            .map_err(|err| redacted_transport_error("kv get failed", &err))?;
        let Some(bytes) = maybe_bytes else {
            return Ok(None);
        };
        let record = PresenceRecord::from_bounded_bytes(&bytes)?;
        if record.is_expired(now_ms) {
            Ok(None)
        } else {
            Ok(Some(record))
        }
    }

    /// Query all valid, non-expired peer presence records at current wall-clock time.
    ///
    /// Any malformed, expired, oversized, or reserved-authority-namespace entry
    /// received over gossip is excluded fail-closed.
    ///
    /// # Errors
    /// Returns [`GossipPresenceError::Transport`] if querying the local KV actor fails.
    pub async fn active_records(&self) -> Result<Vec<PeerPresence>, GossipPresenceError> {
        self.active_records_at(current_unix_ms()).await
    }

    /// Query all valid, non-expired peer presence records evaluated against `now_ms`.
    ///
    /// # Errors
    /// Returns [`GossipPresenceError::Transport`] if querying the local KV actor fails.
    pub async fn active_records_at(
        &self,
        now_ms: u64,
    ) -> Result<Vec<PeerPresence>, GossipPresenceError> {
        let raw_entries: Vec<_> = self
            .kv
            .iter()
            .collect()
            .await
            .map_err(|err| redacted_transport_error("kv iter failed", &err))?;

        let mut directory = PresenceDirectory::new();
        for (peer_id, key_bytes, val_bytes) in raw_entries {
            let Ok(key_str) = validate_presence_key_bytes(&key_bytes) else {
                continue;
            };
            let Ok(record) = PresenceRecord::from_bounded_bytes(&val_bytes) else {
                continue;
            };
            let _ = directory.insert(peer_id, key_str, record, now_ms);
        }
        Ok(directory.active_entries(now_ms))
    }

    /// Gracefully shut down the KV actor, gossip instance, and router.
    ///
    /// # Errors
    /// Returns [`GossipPresenceError::Transport`] if router shutdown fails.
    pub async fn shutdown(self) -> Result<(), GossipPresenceError> {
        let _ = self.kv.shutdown().await;
        self.router
            .shutdown()
            .await
            .map_err(|err| redacted_transport_error("router shutdown failed", &err))
    }
}

/// Return the current system time in milliseconds since Unix epoch (saturating to `>= 1`).
#[must_use]
pub fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1, |duration| {
            u64::try_from(duration.as_millis())
                .unwrap_or(u64::MAX)
                .max(1)
        })
}

fn redacted_transport_error(prefix: &str, err: &dyn fmt::Display) -> GossipPresenceError {
    let raw = format!("{prefix}: {err}");
    let sanitized: String = raw
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_TRANSPORT_DETAIL_BYTES)
        .collect();
    if sanitized.contains("endpoint") && sanitized.len() > prefix.len().saturating_add(32) {
        return GossipPresenceError::Transport {
            detail: format!("{prefix} [REDACTED]"),
        };
    }
    GossipPresenceError::Transport { detail: sanitized }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_record(worker_id: &str, observed_at_ms: u64, ttl_ms: u64) -> PresenceRecord {
        PresenceRecord {
            worker_id: worker_id.to_owned(),
            status: WorkerLiveness::Online,
            capabilities: vec!["rust".to_owned(), "nix".to_owned()],
            cache_hints: vec!["store:warm".to_owned()],
            observed_at_ms,
            ttl_ms,
        }
    }

    fn test_topic(tag: u8) -> TopicId {
        let mut bytes = DEFAULT_PRESENCE_TOPIC_BYTES;
        if let Some(last) = bytes.last_mut() {
            *last = tag;
        }
        TopicId::from_bytes(bytes)
    }

    #[test]
    fn presence_record_validation_rejects_oversized_and_bad_ttl() {
        let valid = sample_record("worker-1", 1_000, DEFAULT_PRESENCE_TTL_MS);
        assert!(valid.validate().is_ok());

        let zero_ttl = sample_record("worker-1", 1_000, 0);
        assert_eq!(
            zero_ttl.validate(),
            Err(GossipPresenceError::TtlOutOfRange {
                ttl_ms: 0,
                min: MIN_PRESENCE_TTL_MS,
                max: MAX_PRESENCE_TTL_MS,
            })
        );

        let excessive_ttl = sample_record("worker-1", 1_000, MAX_PRESENCE_TTL_MS + 1);
        assert_eq!(
            excessive_ttl.validate(),
            Err(GossipPresenceError::TtlOutOfRange {
                ttl_ms: MAX_PRESENCE_TTL_MS + 1,
                min: MIN_PRESENCE_TTL_MS,
                max: MAX_PRESENCE_TTL_MS,
            })
        );

        let oversized_key = "k".repeat(MAX_PRESENCE_KEY_BYTES + 1);
        assert_eq!(
            validate_presence_key(&oversized_key),
            Err(GossipPresenceError::KeyTooLong {
                len: MAX_PRESENCE_KEY_BYTES + 1,
                max: MAX_PRESENCE_KEY_BYTES,
            })
        );

        let mut oversized_value = sample_record("worker-1", 1_000, DEFAULT_PRESENCE_TTL_MS);
        oversized_value.cache_hints = vec!["x".repeat(MAX_CACHE_HINT_BYTES); 20];
        assert!(matches!(
            oversized_value.to_bounded_bytes(),
            Err(GossipPresenceError::ValueTooLarge { .. })
        ));
        assert!(matches!(
            PresenceRecord::from_bounded_bytes(&vec![b'a'; MAX_PRESENCE_VALUE_BYTES + 1]),
            Err(GossipPresenceError::ValueTooLarge { .. })
        ));
    }

    #[test]
    fn reserved_claim_and_fence_namespaces_fail_closed() {
        for forbidden in [
            "claim/OnixResearch/kiln",
            "CLAIM/OnixResearch/kiln",
            "fence/42",
            "claims/open",
            "fences/active",
            "lease/worker-1",
            "worker/claim/1",
            "claim",
            "fence",
        ] {
            assert!(
                matches!(
                    validate_presence_key(forbidden),
                    Err(GossipPresenceError::ReservedAuthorityNamespace { .. })
                ),
                "expected reserved rejection for {forbidden}"
            );
        }

        assert!(validate_presence_key("worker/aspen-1/liveness").is_ok());
        assert!(validate_presence_key("cache/nix-store/warm").is_ok());

        let mut bad_cap = sample_record("worker-1", 1_000, DEFAULT_PRESENCE_TTL_MS);
        bad_cap.capabilities = vec!["claim:grant".to_owned()];
        assert!(matches!(
            bad_cap.validate(),
            Err(GossipPresenceError::ReservedAuthorityNamespace { .. })
        ));

        let mut bad_hint = sample_record("worker-1", 1_000, DEFAULT_PRESENCE_TTL_MS);
        bad_hint.cache_hints = vec!["fence/99".to_owned()];
        assert!(matches!(
            bad_hint.validate(),
            Err(GossipPresenceError::ReservedAuthorityNamespace { .. })
        ));
    }

    #[test]
    fn bootstrap_ticket_roundtrips_and_redacts_debug() -> Result<(), GossipPresenceError> {
        let key = SecretKey::generate();
        let addr = EndpointAddr::from_parts(
            key.public(),
            [iroh::TransportAddr::Ip(SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::LOCALHOST,
                4242,
            )))],
        );
        let ticket = BootstrapTicket::from_endpoint_addr(addr);
        let encoded = ticket.to_ticket_string();
        assert!(encoded.starts_with("endpoint"));

        let decoded = BootstrapTicket::parse(&encoded)?;
        assert_eq!(decoded, ticket);

        let debug_str = format!("{decoded:?}");
        assert!(debug_str.contains("[REDACTED]"));
        assert!(!debug_str.contains(&encoded));
        assert!(!debug_str.contains("127.0.0.1"));
        assert!(!debug_str.contains("4242"));

        for malformed in [
            "",
            "not-a-ticket",
            "endpoint!!!",
            "endpointaaaaaa",
            "endpoint abc",
        ] {
            let err = BootstrapTicket::parse(malformed);
            assert_eq!(err, Err(GossipPresenceError::MalformedTicket));
            if let Err(err) = err {
                let diag = format!("{err}");
                assert!(!diag.contains(malformed) || malformed.is_empty());
            }
        }
        Ok(())
    }

    #[test]
    fn presence_directory_enforces_ttl_eviction_and_peer_cap() -> Result<(), GossipPresenceError> {
        let mut dir = PresenceDirectory::new();
        let now = 10_000;
        let peer_a = SecretKey::generate().public();
        let inserted = dir.insert(peer_a, "worker/a", sample_record("a", now, 500), now)?;
        assert!(inserted);
        assert_eq!(dir.active_entries(now + 499).len(), 1);
        assert_eq!(dir.active_entries(now + 500).len(), 0);
        assert_eq!(dir.evict_expired(now + 500), 1);
        assert_eq!(dir.peer_count(), 0);

        for idx in 0..MAX_PRESENCE_PEERS {
            let peer = SecretKey::generate().public();
            let ok = dir.insert(
                peer,
                &format!("worker/{idx}"),
                sample_record(&format!("w-{idx}"), now, DEFAULT_PRESENCE_TTL_MS),
                now,
            )?;
            assert!(ok);
        }
        let overflow_peer = SecretKey::generate().public();
        let overflow_err = dir.insert(
            overflow_peer,
            "worker/overflow",
            sample_record("overflow", now, DEFAULT_PRESENCE_TTL_MS),
            now,
        );
        assert_eq!(
            overflow_err,
            Err(GossipPresenceError::PeerCapacityExceeded {
                max: MAX_PRESENCE_PEERS
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn two_loopback_nodes_sync_signed_presence_and_evict_ttl()
    -> Result<(), GossipPresenceError> {
        let topic = test_topic(1);
        let node_a =
            EphemeralPresenceNode::bind(EphemeralPresenceConfig::loopback_test(topic), &[]).await?;
        let ticket_a = node_a.bootstrap_ticket();
        let reparsed_ticket = BootstrapTicket::parse(&ticket_a.to_ticket_string())?;
        assert!(format!("{reparsed_ticket:?}").contains("[REDACTED]"));

        let node_b = EphemeralPresenceNode::bind(
            EphemeralPresenceConfig::loopback_test(topic),
            &[reparsed_ticket],
        )
        .await?;

        let now = current_unix_ms();
        let record_a = sample_record("worker-alpha", now, 600);
        let record_b = sample_record("worker-beta", now, DEFAULT_PRESENCE_TTL_MS);
        node_a.publish("worker/alpha", &record_a).await?;
        node_b.publish("worker/beta", &record_b).await?;

        let synced = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let records_on_b = node_b.active_records().await?;
                let records_on_a = node_a.active_records().await?;
                let b_has_a = records_on_b.iter().any(|entry| {
                    entry.peer_id == node_a.endpoint_id() && entry.key == "worker/alpha"
                });
                let a_has_b = records_on_a.iter().any(|entry| {
                    entry.peer_id == node_b.endpoint_id() && entry.key == "worker/beta"
                });
                if b_has_a && a_has_b {
                    return Ok::<_, GossipPresenceError>((records_on_a, records_on_b));
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .map_err(|_| GossipPresenceError::Transport {
            detail: "timed out waiting for two-node presence sync".to_owned(),
        })??;

        assert!(synced.1.iter().any(|entry| entry.record == record_a));
        assert!(synced.0.iter().any(|entry| entry.record == record_b));

        let fetched = node_b
            .get_active(node_a.endpoint_id(), "worker/alpha")
            .await?;
        assert_eq!(fetched, Some(record_a.clone()));

        // Wait until worker-alpha's 600ms TTL has elapsed and verify eviction.
        let elapsed = current_unix_ms().saturating_sub(now);
        if elapsed < 650 {
            tokio::time::sleep(Duration::from_millis(650 - elapsed)).await;
        }

        let after_expiry = node_b.active_records().await?;
        assert!(
            !after_expiry
                .iter()
                .any(|entry| entry.peer_id == node_a.endpoint_id() && entry.key == "worker/alpha")
        );
        assert_eq!(
            node_b
                .get_active(node_a.endpoint_id(), "worker/alpha")
                .await?,
            None
        );
        assert!(
            after_expiry
                .iter()
                .any(|entry| entry.peer_id == node_b.endpoint_id() && entry.key == "worker/beta")
        );

        node_b.shutdown().await?;
        node_a.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn rogue_claim_namespace_gossip_entry_is_rejected_and_isolated()
    -> Result<(), GossipPresenceError> {
        let topic = test_topic(2);
        let honest =
            EphemeralPresenceNode::bind(EphemeralPresenceConfig::loopback_test(topic), &[]).await?;
        let honest_ticket = honest.bootstrap_ticket();

        let rogue = EphemeralPresenceNode::bind(
            EphemeralPresenceConfig::loopback_test(topic),
            &[honest_ticket],
        )
        .await?;

        // Honest publish refuses reserved claim/ and fence/ namespaces fail-closed.
        let rec = sample_record("rogue-worker", current_unix_ms(), DEFAULT_PRESENCE_TTL_MS);
        assert!(matches!(
            honest.publish("claim/OnixResearch/kiln", &rec).await,
            Err(GossipPresenceError::ReservedAuthorityNamespace { .. })
        ));
        assert!(matches!(
            honest.publish("fence/99", &rec).await,
            Err(GossipPresenceError::ReservedAuthorityNamespace { .. })
        ));

        // Simulate a rogue peer bypassing client validation to inject a signed
        // claim/ entry directly into iroh-smol-kv over the wire, alongside one
        // legitimate presence entry so we prove sync actually occurred.
        rogue
            .write_scope
            .put("claim/OnixResearch/kiln", rec.to_bounded_bytes()?)
            .await
            .map_err(|err| redacted_transport_error("rogue put failed", &err))?;
        rogue.publish("worker/rogue-ok", &rec).await?;

        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let entries = honest.active_records().await?;
                if entries.iter().any(|entry| {
                    entry.peer_id == rogue.endpoint_id() && entry.key == "worker/rogue-ok"
                }) {
                    break Ok::<_, GossipPresenceError>(());
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .map_err(|_| GossipPresenceError::Transport {
            detail: "timed out waiting for rogue node sync".to_owned(),
        })??;

        let active = honest.active_records().await?;
        assert!(
            !active
                .iter()
                .any(|entry| entry.key.starts_with("claim/") || entry.key.starts_with("fence/"))
        );
        assert!(matches!(
            honest
                .get_active(rogue.endpoint_id(), "claim/OnixResearch/kiln")
                .await,
            Err(GossipPresenceError::ReservedAuthorityNamespace { .. })
        ));

        rogue.shutdown().await?;
        honest.shutdown().await?;
        Ok(())
    }
}
