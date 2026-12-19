//! Symlink-safe Ed25519 allowlist and Iroh secret-key loaders.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use iroh::{EndpointId, SecretKey};
use onix_fleet_wire_core::{decode_hex_32_lower, parse_ed25519_public_key_hex};
use serde::Deserialize;

use crate::protocol::{MAX_ALLOWLIST_FILE_BYTES, MAX_ALLOWLIST_PEERS, RescueError};

const MAX_ALLOWLIST_PEERS_USIZE: usize = 256;
const MAX_SECRET_KEY_FILE_BYTES: u64 = 128;

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum AllowlistDocument {
    Array(Vec<String>),
    Object(AllowlistObject),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AllowlistObject {
    allowed_peers: Vec<String>,
}

/// Parse and validate an Ed25519 peer allowlist JSON document fail-closed.
///
/// Accepts either a JSON array of canonical lowercase 64-hex Ed25519 public keys
/// or `{"allowed_peers": ["<64-hex>", ...]}`. Rejects empty lists, oversized lists,
/// unknown object fields, uppercase/non-64-hex strings, and invalid curve points.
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
        return Ok(SecretKey::from_bytes(&bytes));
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
    Ok(SecretKey::from_bytes(&bytes))
}

/// Load an Iroh Ed25519 secret key from disk symlink-safely and boundedly.
///
/// # Errors
/// Returns [`RescueError`] if the path is a symlink, non-regular, oversized, unreadable,
/// or malformed.
pub fn load_secret_key_from_file(path: &Path) -> Result<SecretKey, RescueError> {
    let raw = read_regular_bytes_bounded(path, MAX_SECRET_KEY_FILE_BYTES)?;
    parse_secret_key_bytes(&raw)
}

pub(crate) fn read_regular_bytes_bounded(
    path: &Path,
    max_bytes: u64,
) -> Result<Vec<u8>, RescueError> {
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
}
