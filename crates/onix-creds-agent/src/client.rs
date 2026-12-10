//! Async HTTP client for Kiln's Secret Authority (`POST /v1/secrets/fetch`)
//! with automatic failover across endpoints and fail-closed fallback to the
//! AEAD-encrypted `OfflineCache` ONLY when upstream is unreachable.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tracing::{debug, warn};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::core::cache::{
    CacheError, CachePutParams, NONCE_LEN, OfflineCache, SealingKey, SecretBytes,
};
use crate::core::mapping::CredentialMapping;

/// Default per-endpoint HTTP request timeout.
pub const DEFAULT_UPSTREAM_TIMEOUT: Duration = Duration::from_secs(5);

/// Clock abstraction enabling deterministic TTL testing.
pub trait Clock: fmt::Debug + Send + Sync {
    /// Returns the current wall-clock time in milliseconds since UNIX epoch.
    fn now_ms(&self) -> u64;
}

/// Real system wall clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }
}

/// Controllable atomic clock for deterministic tests.
#[derive(Debug)]
pub struct ManualClock {
    now_ms: AtomicU64,
}

impl ManualClock {
    /// Creates a `ManualClock` initialized to `initial_ms`.
    pub fn new(initial_ms: u64) -> Self {
        Self {
            now_ms: AtomicU64::new(initial_ms),
        }
    }

    /// Advances the clock forward by `delta_ms` milliseconds.
    pub fn advance_ms(&self, delta_ms: u64) {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

/// JSON request payload sent to Kiln's `POST /v1/secrets/fetch` endpoint.
///
/// Mirrors `kiln-fleet`'s `FetchSecretBody` (`#[serde(deny_unknown_fields)]`):
/// `id` is the canonical `kiln-secrets-core` `SecretId` (`<scope>/<artifact>/<file>`,
/// where `<scope>` is `shared` or `machine:<name>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FetchRequestPayload {
    pub id: String,
    pub unit: String,
    pub machine: String,
}

/// JSON response payload returned by Kiln's `POST /v1/secrets/fetch` endpoint.
///
/// Redacted in `Debug` and zeroized on drop so base64 plaintext never lingers.
#[derive(Clone, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct FetchResponsePayload {
    pub version: u64,
    pub plaintext_b64: String,
    pub lease_secs: u64,
    pub allow_offline_cache: bool,
}

impl fmt::Debug for FetchResponsePayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FetchResponsePayload")
            .field("version", &self.version)
            .field("plaintext_b64", &"[REDACTED]")
            .field("lease_secs", &self.lease_secs)
            .field("allow_offline_cache", &self.allow_offline_cache)
            .finish()
    }
}

/// Indicates whether a served secret came live from Kiln or from the local AEAD cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchSource {
    Upstream,
    OfflineCache,
}

impl fmt::Display for FetchSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Upstream => f.write_str("upstream"),
            Self::OfflineCache => f.write_str("offline_cache"),
        }
    }
}

/// Fetched secret ready to be streamed to a requesting systemd unit.
#[derive(Debug, Clone)]
pub struct FetchedSecret {
    pub secret_id: String,
    pub version: u64,
    pub plaintext: SecretBytes,
    pub source: FetchSource,
}

/// Errors produced by `KilnSecretClient`.
#[derive(Debug)]
pub enum ClientError {
    HttpClientBuild(String),
    UpstreamDenied {
        status: u16,
    },
    UpstreamUnreachableAndCacheMiss {
        upstream_err: String,
        cache_err: CacheError,
    },
    InvalidResponsePayload(String),
    RngFailure(String),
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HttpClientBuild(msg) => write!(f, "failed to construct HTTP client: {msg}"),
            Self::UpstreamDenied { status } => {
                write!(f, "kiln secret authority denied request (HTTP {status})")
            }
            Self::UpstreamUnreachableAndCacheMiss {
                upstream_err,
                cache_err,
            } => write!(
                f,
                "kiln secret authority unreachable ({upstream_err}) and offline cache failed ({cache_err})"
            ),
            Self::InvalidResponsePayload(msg) => {
                write!(f, "invalid kiln secret response payload: {msg}")
            }
            Self::RngFailure(msg) => write!(f, "cryptographic RNG failure: {msg}"),
        }
    }
}

impl std::error::Error for ClientError {}

/// Async secret fetcher backed by Kiln's HTTP API and a local AEAD-encrypted `OfflineCache`.
pub struct KilnSecretClient {
    http: reqwest::Client,
    endpoints: Vec<String>,
    machine_name: String,
    sealing_key: SealingKey,
    cache_path: PathBuf,
    cache: Arc<Mutex<OfflineCache>>,
    clock: Arc<dyn Clock>,
    bearer_token: Option<SecretBytes>,
}

impl fmt::Debug for KilnSecretClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KilnSecretClient")
            .field("endpoints", &self.endpoints)
            .field("machine_name", &self.machine_name)
            .field("cache_path", &self.cache_path)
            .field("has_bearer_token", &self.bearer_token.is_some())
            .finish()
    }
}

impl KilnSecretClient {
    /// Creates a new `KilnSecretClient` using the real system clock and loading
    /// any existing encrypted offline cache from `cache_path`.
    pub fn new(
        machine_name: String,
        endpoints: Vec<String>,
        cache_path: PathBuf,
        sealing_key: SealingKey,
    ) -> Result<Self, ClientError> {
        Self::with_options(
            machine_name,
            endpoints,
            cache_path,
            sealing_key,
            Arc::new(SystemClock),
            DEFAULT_UPSTREAM_TIMEOUT,
            None,
        )
    }

    /// Creates a `KilnSecretClient` with custom clock, timeout, and optional bearer token.
    pub fn with_options(
        machine_name: String,
        endpoints: Vec<String>,
        cache_path: PathBuf,
        sealing_key: SealingKey,
        clock: Arc<dyn Clock>,
        timeout: Duration,
        bearer_token: Option<SecretBytes>,
    ) -> Result<Self, ClientError> {
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| ClientError::HttpClientBuild(err.to_string()))?;

        let initial_cache = load_cache_from_disk(&cache_path);

        Ok(Self {
            http,
            endpoints,
            machine_name,
            sealing_key,
            cache_path,
            cache: Arc::new(Mutex::new(initial_cache)),
            clock,
            bearer_token,
        })
    }

    /// Fetches a secret for `mapping` from Kiln's Secret Authority, falling back
    /// to the AEAD-encrypted `OfflineCache` ONLY when all upstream endpoints are
    /// unreachable AND the cached secret has `allow_offline_cache == true` and an
    /// unexpired lease.
    pub async fn fetch(&self, mapping: &CredentialMapping) -> Result<FetchedSecret, ClientError> {
        let secret_id = mapping.secret_id();
        let payload = FetchRequestPayload {
            id: secret_id.clone(),
            unit: mapping.unit.clone(),
            machine: self.machine_name.clone(),
        };

        let mut last_unreachable_err = String::from("no HTTP endpoints configured");

        for endpoint in &self.endpoints {
            if !endpoint.starts_with("http://") && !endpoint.starts_with("https://") {
                continue;
            }
            let url = format!("{}/v1/secrets/fetch", endpoint.trim_end_matches('/'));
            let mut req = self.http.post(&url).json(&payload);
            if let Some(ref token) = self.bearer_token
                && let Ok(token_str) = std::str::from_utf8(token.as_bytes())
            {
                req = req.bearer_auth(token_str);
            }

            match req.send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        let parsed: FetchResponsePayload = resp
                            .json()
                            .await
                            .map_err(|err| ClientError::InvalidResponsePayload(err.to_string()))?;
                        let decoded = BASE64_STANDARD
                            .decode(parsed.plaintext_b64.as_bytes())
                            .map_err(|err| {
                                ClientError::InvalidResponsePayload(format!(
                                    "invalid base64 plaintext: {err}"
                                ))
                            })?;
                        let plaintext = SecretBytes::new(decoded);
                        let now_ms = self.clock.now_ms();
                        let expires_ms =
                            now_ms.saturating_add(parsed.lease_secs.saturating_mul(1_000));

                        self.update_cache(
                            &secret_id,
                            parsed.version,
                            expires_ms,
                            parsed.allow_offline_cache && parsed.lease_secs > 0,
                            plaintext.as_bytes(),
                        )
                        .await?;

                        return Ok(FetchedSecret {
                            secret_id,
                            version: parsed.version,
                            plaintext,
                            source: FetchSource::Upstream,
                        });
                    }

                    // Explicit authority denial (4xx): NEVER serve stale offline cache!
                    if status.is_client_error() {
                        self.evict_and_persist(&secret_id).await;
                        return Err(ClientError::UpstreamDenied {
                            status: status.as_u16(),
                        });
                    }

                    // 5xx transient server failure: try next endpoint / allow offline fallback
                    last_unreachable_err = format!("HTTP {} from {endpoint}", status.as_u16());
                    warn!(
                        endpoint = %endpoint,
                        status = status.as_u16(),
                        secret_id = %secret_id,
                        "kiln secret endpoint returned server error; trying fallback"
                    );
                }
                Err(err) => {
                    last_unreachable_err = format!("{endpoint}: {err}");
                    warn!(
                        endpoint = %endpoint,
                        secret_id = %secret_id,
                        error = %err,
                        "kiln secret endpoint unreachable; trying fallback"
                    );
                }
            }
        }

        // All upstream endpoints unreachable -> attempt fail-closed offline cache lookup
        let now_ms = self.clock.now_ms();
        let cache_guard = self.cache.lock().await;
        match cache_guard.get(&self.sealing_key, &secret_id, now_ms) {
            Ok(cached) => {
                debug!(
                    secret_id = %secret_id,
                    version = cached.version,
                    expires_ms = cached.expires_ms,
                    "serving secret from encrypted offline cache"
                );
                Ok(FetchedSecret {
                    secret_id: cached.secret_id,
                    version: cached.version,
                    plaintext: cached.plaintext,
                    source: FetchSource::OfflineCache,
                })
            }
            Err(cache_err) => Err(ClientError::UpstreamUnreachableAndCacheMiss {
                upstream_err: last_unreachable_err,
                cache_err,
            }),
        }
    }

    /// Evicts a batch of rotated secret IDs from the local encrypted offline cache.
    pub async fn invalidate_secrets(&self, secret_ids: &[String]) {
        let mut guard = self.cache.lock().await;
        let mut changed = false;
        for id in secret_ids {
            if guard.evict(id) {
                changed = true;
            }
        }
        if changed {
            persist_cache_best_effort(&self.cache_path, &guard);
        }
    }

    async fn update_cache(
        &self,
        secret_id: &str,
        version: u64,
        expires_ms: u64,
        allow_offline_cache: bool,
        plaintext: &[u8],
    ) -> Result<(), ClientError> {
        let mut guard = self.cache.lock().await;
        if !allow_offline_cache {
            if guard.evict(secret_id) {
                persist_cache_best_effort(&self.cache_path, &guard);
            }
            return Ok(());
        }

        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|err| ClientError::RngFailure(err.to_string()))?;

        if let Err(err) = guard.put(
            &self.sealing_key,
            CachePutParams {
                secret_id,
                version,
                expires_ms,
                allow_offline_cache: true,
            },
            plaintext,
            nonce,
        ) {
            warn!(
                secret_id = %secret_id,
                error = %err,
                "failed to encrypt offline cache entry; continuing with upstream response"
            );
            return Ok(());
        }

        persist_cache_best_effort(&self.cache_path, &guard);
        Ok(())
    }

    async fn evict_and_persist(&self, secret_id: &str) {
        let mut guard = self.cache.lock().await;
        if guard.evict(secret_id) {
            persist_cache_best_effort(&self.cache_path, &guard);
        }
    }
}

fn load_cache_from_disk(path: &Path) -> OfflineCache {
    match std::fs::read(path) {
        Ok(bytes) => match OfflineCache::from_json_bytes(&bytes) {
            Ok(cache) => cache,
            Err(err) => {
                warn!(
                    cache_path = %path.display(),
                    error = %err,
                    "existing offline cache unreadable; starting empty"
                );
                OfflineCache::new()
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => OfflineCache::new(),
        Err(err) => {
            warn!(
                cache_path = %path.display(),
                error = %err,
                "failed to read offline cache file; starting empty"
            );
            OfflineCache::new()
        }
    }
}

fn persist_cache_best_effort(path: &Path, cache: &OfflineCache) {
    let Ok(bytes) = cache.to_json_bytes() else {
        warn!(cache_path = %path.display(), "failed to serialize offline cache");
        return;
    };

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        warn!(
            cache_path = %path.display(),
            error = %err,
            "failed to create offline cache parent directory"
        );
        return;
    }

    let tmp_path = path.with_extension("tmp");
    if let Err(err) = std::fs::write(&tmp_path, &bytes) {
        warn!(
            cache_path = %tmp_path.display(),
            error = %err,
            "failed to write temporary offline cache file"
        );
        return;
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        warn!(
            cache_path = %path.display(),
            error = %err,
            "failed to atomically rename offline cache file"
        );
    }
}
