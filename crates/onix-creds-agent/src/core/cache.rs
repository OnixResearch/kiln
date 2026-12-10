//! AEAD-encrypted offline secret cache (`AES-256-GCM`) with strict TTL,
//! `allow_offline_cache` enforcement, AAD metadata binding, and automatic
//! zeroization of key material and plaintext secrets.
//!
//! Pure functional core: zero I/O, zero `std::os::unix`.

use std::collections::BTreeMap;
use std::fmt;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// Length in bytes of an AES-256-GCM sealing key.
pub const SEALING_KEY_LEN: usize = 32;

/// Length in bytes of an AES-256-GCM nonce.
pub const NONCE_LEN: usize = 12;

/// A 32-byte host sealing key used to encrypt and authenticate offline cache entries.
///
/// Automatically zeroized on drop and redacted in `Debug` output.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SealingKey([u8; SEALING_KEY_LEN]);

impl fmt::Debug for SealingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SealingKey([REDACTED; 32 bytes])")
    }
}

impl SealingKey {
    /// Creates a `SealingKey` from a 32-byte array.
    pub fn from_bytes(bytes: [u8; SEALING_KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// Parses a `SealingKey` from either:
    /// - exactly 32 raw bytes, OR
    /// - 64 ASCII hex characters (with optional surrounding whitespace/newlines).
    pub fn from_raw_or_hex(raw: &[u8]) -> Result<Self, CacheError> {
        if raw.len() == SEALING_KEY_LEN {
            let mut key = [0u8; SEALING_KEY_LEN];
            key.copy_from_slice(raw);
            return Ok(Self(key));
        }

        if let Ok(text) = std::str::from_utf8(raw) {
            let trimmed = text.trim();
            if trimmed.len() == SEALING_KEY_LEN * 2 {
                let mut key = [0u8; SEALING_KEY_LEN];
                let mut bytes = trimmed.bytes();
                for slot in &mut key {
                    let (Some(hi_b), Some(lo_b)) = (bytes.next(), bytes.next()) else {
                        key.zeroize();
                        return Err(CacheError::InvalidSealingKey);
                    };
                    let (Some(hi), Some(lo)) = (hex_nibble(hi_b), hex_nibble(lo_b)) else {
                        key.zeroize();
                        return Err(CacheError::InvalidSealingKey);
                    };
                    *slot = (hi << 4) | lo;
                }
                return Ok(Self(key));
            }
        }

        Err(CacheError::InvalidSealingKey)
    }

    fn as_bytes(&self) -> &[u8; SEALING_KEY_LEN] {
        &self.0
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Sensitive plaintext bytes that are automatically zeroized on drop and
/// strictly redacted in `Debug` output so secret bytes can never leak into logs.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct SecretBytes(Vec<u8>);

impl SecretBytes {
    /// Wraps raw secret bytes for zeroization-on-drop protection.
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// Returns a read-only view of the plaintext bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Returns the length of the plaintext in bytes.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns `true` if the secret is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretBytes([REDACTED; {} bytes])", self.0.len())
    }
}

/// Errors produced by `OfflineCache` operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheError {
    InvalidSealingKey,
    NotFound,
    OfflineCacheDisabled,
    Expired { expires_ms: u64, now_ms: u64 },
    EncryptionFailed,
    DecryptionFailed,
    Serialization(String),
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSealingKey => {
                write!(f, "sealing key must be 32 raw bytes or 64 hex characters")
            }
            Self::NotFound => write!(f, "secret not present in offline cache"),
            Self::OfflineCacheDisabled => {
                write!(f, "offline caching is disabled for this secret")
            }
            Self::Expired { expires_ms, now_ms } => {
                write!(
                    f,
                    "cached secret expired (expires_ms={expires_ms}, now_ms={now_ms})"
                )
            }
            Self::EncryptionFailed => write!(f, "AEAD encryption failed"),
            Self::DecryptionFailed => write!(f, "AEAD decryption or authentication failed"),
            Self::Serialization(msg) => write!(f, "offline cache serialization error: {msg}"),
        }
    }
}

impl std::error::Error for CacheError {}

mod base64_vec {
    use super::*;

    pub fn serialize<S>(bytes: &Vec<u8>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&BASE64_STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let encoded = String::deserialize(deserializer)?;
        BASE64_STANDARD
            .decode(encoded.as_bytes())
            .map_err(serde::de::Error::custom)
    }
}

mod base64_nonce {
    use super::*;

    pub fn serialize<S>(nonce: &[u8; NONCE_LEN], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&BASE64_STANDARD.encode(nonce))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<[u8; NONCE_LEN], D::Error>
    where
        D: Deserializer<'de>,
    {
        let encoded = String::deserialize(deserializer)?;
        let decoded = BASE64_STANDARD
            .decode(encoded.as_bytes())
            .map_err(serde::de::Error::custom)?;
        let array: [u8; NONCE_LEN] = decoded
            .try_into()
            .map_err(|_| serde::de::Error::custom("nonce must be 12 bytes"))?;
        Ok(array)
    }
}

/// Encrypted entry stored in `OfflineCache` (and persisted to disk as JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedCacheEntry {
    pub secret_id: String,
    pub version: u64,
    #[serde(with = "base64_vec")]
    pub ciphertext: Vec<u8>,
    #[serde(with = "base64_nonce")]
    pub nonce: [u8; NONCE_LEN],
    pub expires_ms: u64,
    pub allow_offline_cache: bool,
}

/// Metadata parameters for inserting an entry into `OfflineCache`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CachePutParams<'a> {
    pub secret_id: &'a str,
    pub version: u64,
    pub expires_ms: u64,
    pub allow_offline_cache: bool,
}

/// Decrypted secret returned by `OfflineCache::get`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedSecret {
    pub secret_id: String,
    pub version: u64,
    pub plaintext: SecretBytes,
    pub expires_ms: u64,
}

/// AEAD-encrypted offline secret cache.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OfflineCache {
    entries: BTreeMap<String, EncryptedCacheEntry>,
}

fn build_aad(secret_id: &str, version: u64, expires_ms: u64, allow_offline_cache: bool) -> Vec<u8> {
    let allow_flag = if allow_offline_cache { 1u8 } else { 0u8 };
    format!("onix-creds-cache-v1\0{secret_id}\0{version}\0{expires_ms}\0{allow_flag}").into_bytes()
}

impl OfflineCache {
    /// Creates an empty `OfflineCache`.
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Number of encrypted entries currently held in the cache.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no entries are cached.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns a read-only reference to the raw encrypted entry (metadata + ciphertext).
    pub fn encrypted_entry(&self, secret_id: &str) -> Option<&EncryptedCacheEntry> {
        self.entries.get(secret_id)
    }

    /// Encrypts and inserts a secret into the offline cache using AES-256-GCM
    /// with metadata bound in AAD.
    ///
    /// If `params.allow_offline_cache` is `false`, any previously cached entry for
    /// `params.secret_id` is evicted and `Err(CacheError::OfflineCacheDisabled)` is returned.
    pub fn put(
        &mut self,
        key: &SealingKey,
        params: CachePutParams<'_>,
        plaintext: &[u8],
        nonce: [u8; NONCE_LEN],
    ) -> Result<(), CacheError> {
        if !params.allow_offline_cache {
            self.entries.remove(params.secret_id);
            return Err(CacheError::OfflineCacheDisabled);
        }

        let cipher = Aes256Gcm::new(key.as_bytes().into());
        let aad = build_aad(
            params.secret_id,
            params.version,
            params.expires_ms,
            params.allow_offline_cache,
        );
        let nonce_ref = Nonce::from_slice(&nonce);
        let ciphertext = cipher
            .encrypt(
                nonce_ref,
                Payload {
                    msg: plaintext,
                    aad: &aad,
                },
            )
            .map_err(|_| CacheError::EncryptionFailed)?;

        self.entries.insert(
            params.secret_id.to_owned(),
            EncryptedCacheEntry {
                secret_id: params.secret_id.to_owned(),
                version: params.version,
                ciphertext,
                nonce,
                expires_ms: params.expires_ms,
                allow_offline_cache: params.allow_offline_cache,
            },
        );
        Ok(())
    }

    /// Retrieves and decrypts a cached secret, strictly enforcing
    /// `allow_offline_cache == true`, `now_ms < expires_ms`, and AEAD authenticity.
    pub fn get(
        &self,
        key: &SealingKey,
        secret_id: &str,
        now_ms: u64,
    ) -> Result<CachedSecret, CacheError> {
        let entry = self.entries.get(secret_id).ok_or(CacheError::NotFound)?;

        if !entry.allow_offline_cache {
            return Err(CacheError::OfflineCacheDisabled);
        }
        if entry.secret_id != secret_id {
            return Err(CacheError::DecryptionFailed);
        }
        if now_ms >= entry.expires_ms {
            return Err(CacheError::Expired {
                expires_ms: entry.expires_ms,
                now_ms,
            });
        }

        let cipher = Aes256Gcm::new(key.as_bytes().into());
        let aad = build_aad(
            &entry.secret_id,
            entry.version,
            entry.expires_ms,
            entry.allow_offline_cache,
        );
        let nonce_ref = Nonce::from_slice(&entry.nonce);
        let plaintext = cipher
            .decrypt(
                nonce_ref,
                Payload {
                    msg: &entry.ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| CacheError::DecryptionFailed)?;

        Ok(CachedSecret {
            secret_id: entry.secret_id.clone(),
            version: entry.version,
            plaintext: SecretBytes::new(plaintext),
            expires_ms: entry.expires_ms,
        })
    }

    /// Removes a specific secret from the cache. Returns `true` if an entry was removed.
    pub fn evict(&mut self, secret_id: &str) -> bool {
        self.entries.remove(secret_id).is_some()
    }

    /// Removes all entries whose lease has expired at `now_ms`.
    pub fn prune_expired(&mut self, now_ms: u64) -> usize {
        let before = self.entries.len();
        self.entries.retain(|_, entry| now_ms < entry.expires_ms);
        before.saturating_sub(self.entries.len())
    }

    /// Serializes the encrypted cache (ciphertext + metadata only) as JSON bytes.
    pub fn to_json_bytes(&self) -> Result<Vec<u8>, CacheError> {
        serde_json::to_vec_pretty(self).map_err(|err| CacheError::Serialization(err.to_string()))
    }

    /// Deserializes an encrypted cache from JSON bytes, stripping any entries
    /// with `allow_offline_cache == false` or mismatched map keys.
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, CacheError> {
        let mut cache: Self = serde_json::from_slice(bytes)
            .map_err(|err| CacheError::Serialization(err.to_string()))?;
        cache
            .entries
            .retain(|k, v| k == &v.secret_id && v.allow_offline_cache);
        Ok(cache)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key() -> SealingKey {
        SealingKey::from_bytes([0x42u8; SEALING_KEY_LEN])
    }

    fn other_key() -> SealingKey {
        SealingKey::from_bytes([0x99u8; SEALING_KEY_LEN])
    }

    #[test]
    fn encrypt_decrypt_roundtrip_and_redacted_debug() {
        let key = test_key();
        let mut cache = OfflineCache::new();
        let secret = b"super-secret-admin-token-98765";

        let put_res = cache.put(
            &key,
            CachePutParams {
                secret_id: "shared/vaultwarden/admin_token",
                version: 3,
                expires_ms: 10_000,
                allow_offline_cache: true,
            },
            secret,
            [7u8; NONCE_LEN],
        );
        assert_eq!(put_res, Ok(()));

        // Ciphertext on disk must NOT contain the plaintext
        let json = cache.to_json_bytes();
        assert!(json.is_ok());
        if let Ok(ref raw) = json {
            let text = String::from_utf8_lossy(raw);
            assert!(!text.contains("super-secret-admin-token"));
        }

        // Reload from serialized JSON and decrypt before expiry
        let reloaded = json.and_then(|b| OfflineCache::from_json_bytes(&b));
        assert!(reloaded.is_ok());
        if let Ok(loaded) = reloaded {
            let fetched = loaded.get(&key, "shared/vaultwarden/admin_token", 9_999);
            assert!(fetched.is_ok());
            if let Ok(cached) = fetched {
                assert_eq!(cached.version, 3);
                assert_eq!(cached.plaintext.as_bytes(), secret);
                let dbg_str = format!("{:?}", cached.plaintext);
                assert!(!dbg_str.contains("super-secret"));
                assert!(dbg_str.contains("REDACTED"));
            }
        }
    }

    #[test]
    fn reject_tampered_ciphertext_metadata_and_wrong_key() {
        let key = test_key();
        let mut cache = OfflineCache::new();
        let res = cache.put(
            &key,
            CachePutParams {
                secret_id: "shared/vaultwarden/admin_token",
                version: 1,
                expires_ms: 5_000,
                allow_offline_cache: true,
            },
            b"secret-value",
            [1u8; NONCE_LEN],
        );
        assert_eq!(res, Ok(()));

        // Wrong key fails authentication
        assert_eq!(
            cache.get(&other_key(), "shared/vaultwarden/admin_token", 1_000),
            Err(CacheError::DecryptionFailed)
        );

        // Tampering with ciphertext fails authentication
        let mut tampered_ct = cache.clone();
        if let Some(entry) = tampered_ct
            .entries
            .get_mut("shared/vaultwarden/admin_token")
            && let Some(first) = entry.ciphertext.first_mut()
        {
            *first ^= 0xff;
        }
        assert_eq!(
            tampered_ct.get(&key, "shared/vaultwarden/admin_token", 1_000),
            Err(CacheError::DecryptionFailed)
        );

        // Tampering with expires_ms (attempting to extend TTL!) fails AAD verification
        let mut tampered_ttl = cache.clone();
        if let Some(entry) = tampered_ttl
            .entries
            .get_mut("shared/vaultwarden/admin_token")
        {
            entry.expires_ms = 999_999_999;
        }
        assert_eq!(
            tampered_ttl.get(&key, "shared/vaultwarden/admin_token", 10_000),
            Err(CacheError::DecryptionFailed)
        );

        // Tampering with version fails AAD verification
        let mut tampered_ver = cache;
        if let Some(entry) = tampered_ver
            .entries
            .get_mut("shared/vaultwarden/admin_token")
        {
            entry.version = 2;
        }
        assert_eq!(
            tampered_ver.get(&key, "shared/vaultwarden/admin_token", 1_000),
            Err(CacheError::DecryptionFailed)
        );
    }

    #[test]
    fn reject_expired_secret_and_prune() {
        let key = test_key();
        let mut cache = OfflineCache::new();
        let res = cache.put(
            &key,
            CachePutParams {
                secret_id: "shared/app/token",
                version: 1,
                expires_ms: 2_000,
                allow_offline_cache: true,
            },
            b"ephemeral",
            [2u8; NONCE_LEN],
        );
        assert_eq!(res, Ok(()));

        // Exact boundary now_ms == expires_ms is expired
        assert_eq!(
            cache.get(&key, "shared/app/token", 2_000),
            Err(CacheError::Expired {
                expires_ms: 2_000,
                now_ms: 2_000,
            })
        );
        assert_eq!(cache.prune_expired(2_000), 1);
        assert!(cache.is_empty());
    }

    #[test]
    fn reject_allow_offline_cache_false_and_evict_previous() {
        let key = test_key();
        let mut cache = OfflineCache::new();

        // First cache while allowed
        assert_eq!(
            cache.put(
                &key,
                CachePutParams {
                    secret_id: "shared/db/root_pw",
                    version: 1,
                    expires_ms: 10_000,
                    allow_offline_cache: true,
                },
                b"old-secret",
                [3u8; NONCE_LEN],
            ),
            Ok(())
        );
        assert_eq!(cache.len(), 1);

        // Policy flips to allow_offline_cache = false -> rejected AND evicts stale entry!
        assert_eq!(
            cache.put(
                &key,
                CachePutParams {
                    secret_id: "shared/db/root_pw",
                    version: 2,
                    expires_ms: 20_000,
                    allow_offline_cache: false,
                },
                b"new-secret",
                [4u8; NONCE_LEN],
            ),
            Err(CacheError::OfflineCacheDisabled)
        );
        assert!(cache.is_empty());
        assert_eq!(
            cache.get(&key, "shared/db/root_pw", 1_000),
            Err(CacheError::NotFound)
        );

        // Defense-in-depth: even if an entry with allow_offline_cache=false existed in-memory,
        // get() refuses it!
        cache.entries.insert(
            "shared/db/root_pw".to_owned(),
            EncryptedCacheEntry {
                secret_id: "shared/db/root_pw".to_owned(),
                version: 2,
                ciphertext: vec![1, 2, 3],
                nonce: [5u8; NONCE_LEN],
                expires_ms: 99_999,
                allow_offline_cache: false,
            },
        );
        assert_eq!(
            cache.get(&key, "shared/db/root_pw", 1_000),
            Err(CacheError::OfflineCacheDisabled)
        );
    }

    #[test]
    fn sealing_key_from_hex_and_raw() {
        let hex_key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
        let parsed = SealingKey::from_raw_or_hex(hex_key.as_bytes());
        assert!(parsed.is_ok());

        let raw_key = [0xabu8; SEALING_KEY_LEN];
        assert!(SealingKey::from_raw_or_hex(&raw_key).is_ok());

        assert!(matches!(
            SealingKey::from_raw_or_hex(b"too-short"),
            Err(CacheError::InvalidSealingKey)
        ));
    }
}
