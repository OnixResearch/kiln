//! Symlink-safe Ed25519 allowlist and Iroh secret-key loaders.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use iroh::{EndpointId, SecretKey};
use onix_fleet_wire_core::{decode_hex_32_lower, encode_hex_lower, parse_ed25519_public_key_hex};
use serde::Deserialize;

use crate::host::{write_atomic_new_secret_symlink_safe, write_atomic_secret_symlink_safe};
use crate::protocol::{
    FORBIDDEN_RESCUE_HTTP_PORT, MAX_ALLOWLIST_FILE_BYTES, MAX_ALLOWLIST_PEERS,
    RESCUE_ALLOWLIST_V1_SCHEMA, RESCUE_ALPN_STR, RESCUE_TRANSPORT_POLICY_IROH_ONLY, RescueError,
};

const MAX_ALLOWLIST_PEERS_USIZE: usize = 256;
const MAX_SECRET_KEY_FILE_BYTES: u64 = 128;

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum AllowlistDocument {
    Array(Vec<String>),
    Object(AllowlistObject),
    RescueV1(RescueAllowlistV1),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AllowlistObject {
    allowed_peers: Vec<String>,
}

/// Strictly-typed `onix.rescue-allowlist.v1` JSON document emitted by `onixos-rescue-sync.nu`.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RescueAllowlistV1 {
    pub schema: String,
    pub host: String,
    pub alpn: String,
    pub udp_port: u16,
    pub transport_policy: String,
    pub unauthenticated_http_forbidden: bool,
    pub allowed_endpoint_ids: Vec<String>,
    pub source_binary: String,
    pub binary_sha256: String,
    pub fleet_registry_sha256: String,
    pub synced_at_utc: String,
}

impl RescueAllowlistV1 {
    /// Fail-closed validation of all transport and schema invariants for `onix.rescue-allowlist.v1`.
    ///
    /// # Errors
    /// Returns [`RescueError::InvalidAllowlist`] if any invariant is violated.
    pub fn validate(&self) -> Result<(), RescueError> {
        if self.schema != RESCUE_ALLOWLIST_V1_SCHEMA {
            return Err(RescueError::InvalidAllowlist {
                reason: format!(
                    "unsupported allowlist schema '{}': expected '{RESCUE_ALLOWLIST_V1_SCHEMA}'",
                    self.schema
                ),
            });
        }
        if self.host.trim().is_empty() {
            return Err(RescueError::InvalidAllowlist {
                reason: "allowlist host must not be empty".to_owned(),
            });
        }
        if self.alpn != RESCUE_ALPN_STR {
            return Err(RescueError::InvalidAllowlist {
                reason: format!(
                    "unsupported allowlist alpn '{}': expected '{RESCUE_ALPN_STR}'",
                    self.alpn
                ),
            });
        }
        if self.udp_port == 0 || self.udp_port == FORBIDDEN_RESCUE_HTTP_PORT {
            return Err(RescueError::InvalidAllowlist {
                reason: format!(
                    "allowlist udp_port {} is forbidden (must be non-zero and not {FORBIDDEN_RESCUE_HTTP_PORT})",
                    self.udp_port
                ),
            });
        }
        if self.transport_policy != RESCUE_TRANSPORT_POLICY_IROH_ONLY {
            return Err(RescueError::InvalidAllowlist {
                reason: format!(
                    "unsupported allowlist transport_policy '{}': expected '{RESCUE_TRANSPORT_POLICY_IROH_ONLY}'",
                    self.transport_policy
                ),
            });
        }
        if !self.unauthenticated_http_forbidden {
            return Err(RescueError::InvalidAllowlist {
                reason: "allowlist unauthenticated_http_forbidden must be true".to_owned(),
            });
        }
        Ok(())
    }
}

/// Parse and validate an Ed25519 peer allowlist JSON document fail-closed.
///
/// Accepts:
/// - a JSON array of canonical lowercase 64-hex Ed25519 public keys,
/// - `{"allowed_peers": ["<64-hex>", ...]}`, or
/// - a strict `onix.rescue-allowlist.v1` document emitted by `onixos-rescue-sync.nu`.
///
/// Rejects empty lists, oversized lists, unknown object fields, violated v1 invariants,
/// uppercase/non-64-hex strings, and invalid curve points.
///
/// # Errors
/// Returns [`RescueError::EmptyAllowlist`] or [`RescueError::InvalidAllowlist`].
pub fn parse_allowlist_json(raw: &str) -> Result<BTreeSet<EndpointId>, RescueError> {
    let raw_len = u64::try_from(raw.len()).map_err(|_| RescueError::InvalidAllowlist {
        reason: "allowlist length exceeds u64".to_owned(),
    })?;
    if raw_len > MAX_ALLOWLIST_FILE_BYTES {
        return Err(RescueError::InputTooLarge {
            path: "allowlist.json".to_owned(),
            max: MAX_ALLOWLIST_FILE_BYTES,
        });
    }
    let doc: AllowlistDocument =
        serde_json::from_str(raw).map_err(|err| RescueError::InvalidAllowlist {
            reason: format!("malformed allowlist JSON: {err}"),
        })?;
    let entries = match doc {
        AllowlistDocument::Array(list) => list,
        AllowlistDocument::Object(obj) => obj.allowed_peers,
        AllowlistDocument::RescueV1(v1) => {
            v1.validate()?;
            v1.allowed_endpoint_ids
        }
    };
    if entries.is_empty() {
        return Err(RescueError::EmptyAllowlist);
    }
    let count = u64::try_from(entries.len()).map_err(|_| RescueError::InvalidAllowlist {
        reason: "allowlist entry count exceeds u64".to_owned(),
    })?;
    if count > MAX_ALLOWLIST_PEERS {
        return Err(RescueError::InvalidAllowlist {
            reason: format!("allowlist peer count {count} exceeds maximum {MAX_ALLOWLIST_PEERS}"),
        });
    }

    let mut allowed = BTreeSet::new();
    for entry in &entries {
        let verifying_key = parse_ed25519_public_key_hex(entry, "allowlist").map_err(|err| {
            RescueError::InvalidAllowlist {
                reason: err.to_string(),
            }
        })?;
        let peer_id = EndpointId::from_bytes(verifying_key.as_bytes()).map_err(|err| {
            RescueError::InvalidAllowlist {
                reason: format!("invalid Iroh EndpointId bytes: {err}"),
            }
        })?;
        if allowed.len() >= MAX_ALLOWLIST_PEERS_USIZE && !allowed.contains(&peer_id) {
            return Err(RescueError::InvalidAllowlist {
                reason: format!("allowlist exceeds maximum {MAX_ALLOWLIST_PEERS} peers"),
            });
        }
        let _inserted = allowed.insert(peer_id);
    }

    if allowed.is_empty() {
        return Err(RescueError::EmptyAllowlist);
    }
    Ok(allowed)
}

/// Load and validate `/var/lib/onixos-rescue/allowlist.json` symlink-safely and boundedly.
///
/// # Errors
/// Returns [`RescueError`] if the path is a symlink, non-regular, oversized, unreadable,
/// empty, or contains invalid keys.
pub fn load_allowlist_from_file(path: &Path) -> Result<BTreeSet<EndpointId>, RescueError> {
    let raw = read_regular_bytes_bounded(path, MAX_ALLOWLIST_FILE_BYTES)?;
    let text = String::from_utf8(raw).map_err(|err| RescueError::InvalidAllowlist {
        reason: format!("allowlist '{}' is not valid UTF-8: {err}", path.display()),
    })?;
    parse_allowlist_json(&text)
}

/// Parse an Iroh Ed25519 secret key from either 32 raw bytes or canonical lowercase 64-hex.
///
/// # Errors
/// Returns [`RescueError::InvalidSecretKey`] on wrong length or invalid hex.
pub fn parse_secret_key_bytes(raw: &[u8]) -> Result<SecretKey, RescueError> {
    if raw.len() == 32 {
        let bytes: [u8; 32] = raw.try_into().map_err(|_| RescueError::InvalidSecretKey {
            reason: "secret key byte length conversion failed".to_owned(),
        })?;
        let key_bytes = zeroize::Zeroizing::new(bytes);
        return Ok(SecretKey::from_bytes(&key_bytes));
    }
    let text = std::str::from_utf8(raw).map_err(|_| RescueError::InvalidSecretKey {
        reason: "secret key must be 32 raw bytes or canonical lowercase 64-hex".to_owned(),
    })?;
    let trimmed = text.trim();
    let Some(bytes) = decode_hex_32_lower(trimmed) else {
        return Err(RescueError::InvalidSecretKey {
            reason: "secret key must be 32 raw bytes or canonical lowercase 64-hex".to_owned(),
        });
    };
    let key_bytes = zeroize::Zeroizing::new(bytes);
    Ok(SecretKey::from_bytes(&key_bytes))
}

/// Load an Iroh Ed25519 secret key from disk symlink-safely and boundedly.
///
/// # Errors
/// Returns [`RescueError`] if the path is a symlink, non-regular, oversized, unreadable,
/// or malformed.
pub fn load_secret_key_from_file(path: &Path) -> Result<SecretKey, RescueError> {
    let raw = zeroize::Zeroizing::new(read_regular_bytes_bounded(path, MAX_SECRET_KEY_FILE_BYTES)?);
    parse_secret_key_bytes(raw.as_slice())
}

/// Generate a fresh Ed25519 Iroh secret key via OS CSPRNG and persist it atomically with
/// owner-only `0o600` permissions as canonical lowercase 64-hex (plus trailing newline) to `path`.
///
/// Refuses symlinks and non-regular paths (even when `force` is `true`) and refuses to
/// overwrite an existing file unless `force` is `true`. Returns only the derived public
/// [`EndpointId`].
///
/// # Errors
/// Returns [`RescueError::InvalidRequest`] on empty path, [`RescueError::SymlinkRejected`]
/// on symlink/non-regular target or parent, or [`RescueError::Io`] if the file already
/// exists without `force` or on I/O failure.
pub fn generate_and_write_secret_key(path: &Path, force: bool) -> Result<EndpointId, RescueError> {
    if path.as_os_str().is_empty() {
        return Err(RescueError::InvalidRequest {
            reason: "secret key output path must not be empty".to_owned(),
        });
    }
    let path_str = path.display().to_string();
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(RescueError::SymlinkRejected { path: path_str });
            }
            if !force {
                return Err(RescueError::Io {
                    path: path_str,
                    detail: "secret key file already exists; pass --force to overwrite".to_owned(),
                });
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(RescueError::Io {
                path: path_str,
                detail: err.to_string(),
            });
        }
    }

    let secret_key = SecretKey::generate();
    let endpoint_id = secret_key.public();
    let raw_key_bytes = zeroize::Zeroizing::new(secret_key.to_bytes());
    let hex_encoded = zeroize::Zeroizing::new(encode_hex_lower(raw_key_bytes.as_slice()));
    let payload = zeroize::Zeroizing::new(format!("{}\n", hex_encoded.as_str()));

    if force {
        write_atomic_secret_symlink_safe(path, payload.as_bytes())?;
    } else {
        write_atomic_new_secret_symlink_safe(path, payload.as_bytes())?;
    }
    Ok(endpoint_id)
}

/// Read up to `max_bytes` from a symlink-safe regular file, failing closed on symlinks,
/// non-regular files, or oversized files.
///
/// # Errors
/// Returns [`RescueError::SymlinkRejected`], [`RescueError::InputTooLarge`], or [`RescueError::Io`].
pub fn read_regular_bytes_bounded(path: &Path, max_bytes: u64) -> Result<Vec<u8>, RescueError> {
    let path_str = path.display().to_string();
    let pre_meta = fs::symlink_metadata(path).map_err(|err| RescueError::Io {
        path: path_str.clone(),
        detail: err.to_string(),
    })?;
    if pre_meta.file_type().is_symlink() || !pre_meta.is_file() {
        return Err(RescueError::SymlinkRejected { path: path_str });
    }
    let file = File::open(path).map_err(|err| RescueError::Io {
        path: path_str.clone(),
        detail: err.to_string(),
    })?;
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|err| RescueError::Io {
            path: path_str.clone(),
            detail: err.to_string(),
        })?;
    let read_len = u64::try_from(buf.len()).map_err(|_| RescueError::InputTooLarge {
        path: path_str.clone(),
        max: max_bytes,
    })?;
    if read_len > max_bytes {
        return Err(RescueError::InputTooLarge {
            path: path_str,
            max: max_bytes,
        });
    }
    let post_meta = fs::symlink_metadata(path).map_err(|err| RescueError::Io {
        path: path_str.clone(),
        detail: err.to_string(),
    })?;
    if post_meta.file_type().is_symlink() || !post_meta.is_file() {
        return Err(RescueError::SymlinkRejected { path: path_str });
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

    struct ScopedDir(PathBuf);

    impl ScopedDir {
        fn new(tag: &str) -> Result<Self, RescueError> {
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "onixos-rescue-allowlist-{tag}-{}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&path).map_err(|err| RescueError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            })?;
            Ok(Self(path))
        }
    }

    impl Drop for ScopedDir {
        fn drop(&mut self) {
            let _removed = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn allowlist_accepts_valid_keys_and_rejects_empty_uppercase_and_non_hex()
    -> Result<(), RescueError> {
        let sk_a = SecretKey::from_bytes(&[7u8; 32]);
        let hex_a = sk_a.public().to_string();

        let parsed_arr = parse_allowlist_json(&format!(r#"["{hex_a}"]"#))?;
        assert_eq!(parsed_arr.len(), 1);
        assert!(parsed_arr.contains(&sk_a.public()));

        let parsed_obj = parse_allowlist_json(&format!(r#"{{"allowed_peers":["{hex_a}"]}}"#))?;
        assert_eq!(parsed_obj, parsed_arr);

        assert_eq!(parse_allowlist_json("[]"), Err(RescueError::EmptyAllowlist));
        assert_eq!(
            parse_allowlist_json(r#"{"allowed_peers":[]}"#),
            Err(RescueError::EmptyAllowlist)
        );
        assert!(matches!(
            parse_allowlist_json(&format!(r#"["{}"]"#, hex_a.to_ascii_uppercase())),
            Err(RescueError::InvalidAllowlist { .. })
        ));
        assert!(matches!(
            parse_allowlist_json(r#"["not-a-64-hex-key"]"#),
            Err(RescueError::InvalidAllowlist { .. })
        ));
        assert!(matches!(
            parse_allowlist_json(&format!(
                r#"{{"allowed_peers":["{hex_a}"],"unexpected":true}}"#
            )),
            Err(RescueError::InvalidAllowlist { .. })
        ));
        Ok(())
    }

    #[test]
    fn allowlist_and_secret_key_loaders_reject_symlinks_fail_closed() -> Result<(), RescueError> {
        let dir = ScopedDir::new("symlink")?;
        let sk = SecretKey::from_bytes(&[9u8; 32]);
        let hex_pub = sk.public().to_string();

        let real_allowlist = dir.0.join("real-allowlist.json");
        fs::write(&real_allowlist, format!(r#"["{hex_pub}"]"#)).map_err(|err| RescueError::Io {
            path: real_allowlist.display().to_string(),
            detail: err.to_string(),
        })?;
        let symlink_allowlist = dir.0.join("allowlist-link.json");
        let status = Command::new("ln")
            .arg("-s")
            .arg(&real_allowlist)
            .arg(&symlink_allowlist)
            .status()
            .map_err(|err| RescueError::Io {
                path: symlink_allowlist.display().to_string(),
                detail: err.to_string(),
            })?;
        assert!(status.success());

        assert!(load_allowlist_from_file(&real_allowlist).is_ok());
        assert!(matches!(
            load_allowlist_from_file(&symlink_allowlist),
            Err(RescueError::SymlinkRejected { .. })
        ));

        let real_key = dir.0.join("secret.key");
        fs::write(&real_key, [9u8; 32]).map_err(|err| RescueError::Io {
            path: real_key.display().to_string(),
            detail: err.to_string(),
        })?;
        let symlink_key = dir.0.join("secret-link.key");
        let status_k = Command::new("ln")
            .arg("-s")
            .arg(&real_key)
            .arg(&symlink_key)
            .status()
            .map_err(|err| RescueError::Io {
                path: symlink_key.display().to_string(),
                detail: err.to_string(),
            })?;
        assert!(status_k.success());

        assert_eq!(load_secret_key_from_file(&real_key)?.public(), sk.public());
        assert!(matches!(
            load_secret_key_from_file(&symlink_key),
            Err(RescueError::SymlinkRejected { .. })
        ));
        Ok(())
    }

    struct V1Fixture {
        schema: String,
        host: String,
        alpn: String,
        udp_port: u16,
        transport_policy: String,
        unauthenticated_http_forbidden: bool,
        peers_json: String,
        extra_field: String,
    }

    impl V1Fixture {
        fn valid(peers_json: String) -> Self {
            Self {
                schema: RESCUE_ALLOWLIST_V1_SCHEMA.to_owned(),
                host: "aspen1".to_owned(),
                alpn: RESCUE_ALPN_STR.to_owned(),
                udp_port: 9429,
                transport_policy: RESCUE_TRANSPORT_POLICY_IROH_ONLY.to_owned(),
                unauthenticated_http_forbidden: true,
                peers_json,
                extra_field: String::new(),
            }
        }

        fn to_json(&self) -> String {
            format!(
                r#"{{
  "schema": "{}",
  "host": "{}",
  "alpn": "{}",
  "udp_port": {},
  "transport_policy": "{}",
  "unauthenticated_http_forbidden": {},
  "allowed_endpoint_ids": {},
  "source_binary": "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-onixos-rescue/bin/onixos-rescue",
  "binary_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "fleet_registry_sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "synced_at_utc": "2026-12-20T12:00:00Z"{}
}}"#,
                self.schema,
                self.host,
                self.alpn,
                self.udp_port,
                self.transport_policy,
                self.unauthenticated_http_forbidden,
                self.peers_json,
                self.extra_field
            )
        }
    }

    #[test]
    fn allowlist_v1_accepts_valid_sync_document_and_rejects_violations_fail_closed()
    -> Result<(), RescueError> {
        let sk_a = SecretKey::from_bytes(&[11u8; 32]);
        let sk_b = SecretKey::from_bytes(&[12u8; 32]);
        let hex_a = sk_a.public().to_string();
        let hex_b = sk_b.public().to_string();
        let peers = format!(r#"["{hex_a}", "{hex_b}"]"#);

        let valid = V1Fixture::valid(peers.clone());
        let parsed = parse_allowlist_json(&valid.to_json())?;
        assert_eq!(parsed.len(), 2);
        assert!(parsed.contains(&sk_a.public()));
        assert!(parsed.contains(&sk_b.public()));

        let mut bad_schema = V1Fixture::valid(peers.clone());
        bad_schema.schema = "onix.rescue-allowlist.v2".to_owned();
        assert!(matches!(
            parse_allowlist_json(&bad_schema.to_json()),
            Err(RescueError::InvalidAllowlist { .. })
        ));

        let mut empty_host = V1Fixture::valid(peers.clone());
        empty_host.host = "   ".to_owned();
        assert!(matches!(
            parse_allowlist_json(&empty_host.to_json()),
            Err(RescueError::InvalidAllowlist { .. })
        ));

        let mut bad_alpn = V1Fixture::valid(peers.clone());
        bad_alpn.alpn = "/onix/rescue/2".to_owned();
        assert!(matches!(
            parse_allowlist_json(&bad_alpn.to_json()),
            Err(RescueError::InvalidAllowlist { .. })
        ));

        let mut zero_port = V1Fixture::valid(peers.clone());
        zero_port.udp_port = 0;
        assert!(matches!(
            parse_allowlist_json(&zero_port.to_json()),
            Err(RescueError::InvalidAllowlist { .. })
        ));

        let mut forbidden_http_port = V1Fixture::valid(peers.clone());
        forbidden_http_port.udp_port = FORBIDDEN_RESCUE_HTTP_PORT;
        assert!(matches!(
            parse_allowlist_json(&forbidden_http_port.to_json()),
            Err(RescueError::InvalidAllowlist { .. })
        ));

        let mut bad_policy = V1Fixture::valid(peers.clone());
        bad_policy.transport_policy = "http_fallback".to_owned();
        assert!(matches!(
            parse_allowlist_json(&bad_policy.to_json()),
            Err(RescueError::InvalidAllowlist { .. })
        ));

        let mut http_allowed = V1Fixture::valid(peers.clone());
        http_allowed.unauthenticated_http_forbidden = false;
        assert!(matches!(
            parse_allowlist_json(&http_allowed.to_json()),
            Err(RescueError::InvalidAllowlist { .. })
        ));

        let mut unknown_field = V1Fixture::valid(peers);
        unknown_field.extra_field = r#", "unexpected": true"#.to_owned();
        assert!(matches!(
            parse_allowlist_json(&unknown_field.to_json()),
            Err(RescueError::InvalidAllowlist { .. })
        ));

        let empty_peers = V1Fixture::valid("[]".to_owned());
        assert_eq!(
            parse_allowlist_json(&empty_peers.to_json()),
            Err(RescueError::EmptyAllowlist)
        );
        Ok(())
    }

    #[test]
    fn keygen_writes_reloadable_key_refuses_overwrite_without_force_and_rejects_symlinks()
    -> Result<(), RescueError> {
        let dir = ScopedDir::new("keygen")?;
        let key_path = dir.0.join("state").join("iroh-secret.key");

        let endpoint_id = generate_and_write_secret_key(&key_path, false)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&key_path)
                .map_err(|err| RescueError::Io {
                    path: key_path.display().to_string(),
                    detail: err.to_string(),
                })?
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(
                mode, 0o600,
                "secret key must be written with 0o600 permissions"
            );
        }
        let loaded = load_secret_key_from_file(&key_path)?;
        assert_eq!(loaded.public(), endpoint_id);
        let raw_text = fs::read_to_string(&key_path).map_err(|err| RescueError::Io {
            path: key_path.display().to_string(),
            detail: err.to_string(),
        })?;
        assert_eq!(raw_text.trim().len(), 64);
        assert_ne!(raw_text.trim(), endpoint_id.to_string());

        // Refuses overwrite without --force and preserves the original secret key.
        assert!(matches!(
            generate_and_write_secret_key(&key_path, false),
            Err(RescueError::Io { .. })
        ));
        assert_eq!(load_secret_key_from_file(&key_path)?.public(), endpoint_id);

        // Overwrites atomically when --force is true and still enforces 0o600 permissions.
        let rotated_id = generate_and_write_secret_key(&key_path, true)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&key_path)
                .map_err(|err| RescueError::Io {
                    path: key_path.display().to_string(),
                    detail: err.to_string(),
                })?
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(
                mode, 0o600,
                "rotated secret key must preserve 0o600 permissions"
            );
        }
        let reloaded = load_secret_key_from_file(&key_path)?;
        assert_eq!(reloaded.public(), rotated_id);
        assert_ne!(rotated_id, endpoint_id);

        // Refuses symlinks even when --force is true.
        let symlink_path = dir.0.join("secret-link.key");
        let status = Command::new("ln")
            .arg("-s")
            .arg(&key_path)
            .arg(&symlink_path)
            .status()
            .map_err(|err| RescueError::Io {
                path: symlink_path.display().to_string(),
                detail: err.to_string(),
            })?;
        assert!(status.success());
        assert!(matches!(
            generate_and_write_secret_key(&symlink_path, false),
            Err(RescueError::SymlinkRejected { .. })
        ));
        assert!(matches!(
            generate_and_write_secret_key(&symlink_path, true),
            Err(RescueError::SymlinkRejected { .. })
        ));
        Ok(())
    }
}
