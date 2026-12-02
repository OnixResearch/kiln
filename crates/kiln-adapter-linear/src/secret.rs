//! Zeroized, redacted Linear API key handling backed by `kiln-forge-shell`.

use std::path::Path;

use kiln_forge_shell::MAX_SECRET_BYTES;
use kiln_provider_api::PortResult;
use zeroize::{Zeroize, Zeroizing};

use crate::domain;

const PREFIX: &str = "linear";

/// Owned, zeroized, redacted Linear API credential; deliberately neither `Clone` nor serializable.
#[derive(Debug)]
pub struct ResolvedSecret(kiln_forge_shell::ResolvedSecret);

impl ResolvedSecret {
    /// Validate raw API key bytes (rejecting empty, oversized, non-UTF-8, whitespace, or control bytes).
    pub fn from_bytes(bytes: Vec<u8>) -> PortResult<Self> {
        kiln_forge_shell::ResolvedSecret::from_bytes_for(PREFIX, bytes).map(Self)
    }

    /// Load a Linear API key from a local file, stripping a single trailing `\r\n` or `\n`.
    ///
    /// Never leaks secret bytes or paths in errors; fails closed on missing, unreadable,
    /// empty, oversized, or malformed keys.
    pub fn load_from_file(path: &Path) -> PortResult<Self> {
        if !path.is_absolute() {
            return Err(domain(
                "linear_secret_path",
                "secret_file",
                "Linear secret file path must be absolute",
            ));
        }
        let metadata = std::fs::metadata(path).map_err(|_| {
            domain(
                "linear_secret_unreadable",
                "secret_file",
                "Linear secret file is missing or unreadable",
            )
        })?;
        if !metadata.is_file() || metadata.len() > (MAX_SECRET_BYTES as u64 + 2) {
            return Err(domain(
                "linear_secret_bound",
                "secret_file",
                "Linear secret file is not a regular file or exceeds its byte bound",
            ));
        }
        let mut raw = Zeroizing::new(std::fs::read(path).map_err(|_| {
            domain(
                "linear_secret_unreadable",
                "secret_file",
                "Linear secret file could not be read",
            )
        })?);
        let trimmed_len = if raw.ends_with(b"\r\n") {
            raw.len().saturating_sub(2)
        } else if raw.ends_with(b"\n") {
            raw.len().saturating_sub(1)
        } else {
            raw.len()
        };
        if let Some(tail) = raw.get_mut(trimmed_len..) {
            tail.zeroize();
        }
        raw.truncate(trimmed_len);
        Self::from_bytes(std::mem::take(&mut *raw))
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    pub fn as_str(&self) -> PortResult<&str> {
        self.0.as_str_for(PREFIX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_valid_secret_file_strips_newline_and_redacts_debug() {
        let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let file = dir.path().join("linear-api-key");
        std::fs::write(&file, b"lin_api_test_secret_value_12345\n")
            .unwrap_or_else(|_| unreachable!());
        let secret = ResolvedSecret::load_from_file(&file).unwrap_or_else(|_| unreachable!());
        assert_eq!(
            secret.as_str().unwrap_or_else(|_| unreachable!()),
            "lin_api_test_secret_value_12345"
        );
        let debug = format!("{secret:?}");
        assert!(!debug.contains("lin_api_test_secret_value_12345"));
    }

    #[test]
    fn rejects_missing_empty_relative_whitespace_and_oversized_secrets() {
        let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        assert!(ResolvedSecret::load_from_file(Path::new("relative/key")).is_err());
        assert!(ResolvedSecret::load_from_file(&dir.path().join("missing")).is_err());

        let empty = dir.path().join("empty");
        std::fs::write(&empty, b"\n").unwrap_or_else(|_| unreachable!());
        assert!(ResolvedSecret::load_from_file(&empty).is_err());

        let with_space = dir.path().join("space");
        std::fs::write(&with_space, b"lin_api_bad key\n").unwrap_or_else(|_| unreachable!());
        assert!(ResolvedSecret::load_from_file(&with_space).is_err());

        let oversized = dir.path().join("oversized");
        std::fs::write(&oversized, vec![b'x'; MAX_SECRET_BYTES + 10])
            .unwrap_or_else(|_| unreachable!());
        assert!(ResolvedSecret::load_from_file(&oversized).is_err());
    }
}
