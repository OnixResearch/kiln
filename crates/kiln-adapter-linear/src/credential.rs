//! Zeroized, redacted Linear API key handling backed by `kiln-forge-shell`.

use zeroize::Zeroize as _;

const PREFIX: &str = "linear";

/// Owned, zeroized, redacted Linear API credential; deliberately neither `Clone` nor serializable.
#[derive(Debug)]
pub struct ResolvedSecret(kiln_forge_shell::ResolvedSecret);

impl ResolvedSecret {
    /// Validate raw API key bytes (rejecting empty, oversized, non-UTF-8, whitespace, or control bytes).
    pub fn from_bytes(bytes: Vec<u8>) -> kiln_provider_api::PortResult<Self> {
        kiln_forge_shell::ResolvedSecret::from_bytes_for(PREFIX, bytes).map(Self)
    }

    /// Load a Linear API key from a local file, stripping a single trailing `\r\n` or `\n`.
    ///
    /// Never leaks secret bytes or paths in errors; fails closed on missing, unreadable,
    /// empty, oversized, or malformed keys.
    pub fn load_from_file(path: &std::path::Path) -> kiln_provider_api::PortResult<Self> {
        if !path.is_absolute() {
            return Err(crate::domain(
                "linear_secret_path",
                "secret_file",
                "Linear secret file path must be absolute",
            ));
        }
        let metadata = std::fs::metadata(path).map_err(|_| {
            crate::domain(
                "linear_secret_unreadable",
                "secret_file",
                "Linear secret file is missing or unreadable",
            )
        })?;
        let max_file_bytes = u64::try_from(kiln_forge_shell::MAX_SECRET_BYTES)
            .map_err(|_| {
                crate::domain(
                    "linear_secret_bound",
                    "secret_file",
                    "Linear secret size bound overflow",
                )
            })?
            .saturating_add(2);
        if !metadata.is_file() || metadata.len() > max_file_bytes {
            return Err(crate::domain(
                "linear_secret_bound",
                "secret_file",
                "Linear secret file is not a regular file or exceeds its byte bound",
            ));
        }
        let mut raw = zeroize::Zeroizing::new(std::fs::read(path).map_err(|_| {
            crate::domain(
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

    pub fn as_str(&self) -> kiln_provider_api::PortResult<&str> {
        self.0.as_str_for(PREFIX)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn loads_valid_secret_file_strips_newline_and_redacts_debug() {
        let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let file = dir.path().join("linear-api-key");
        std::fs::write(&file, b"lin_api_test_secret_value_12345\n")
            .unwrap_or_else(|_| unreachable!());
        let secret =
            super::ResolvedSecret::load_from_file(&file).unwrap_or_else(|_| unreachable!());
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
        assert!(
            super::ResolvedSecret::load_from_file(std::path::Path::new("relative/key")).is_err()
        );
        assert!(super::ResolvedSecret::load_from_file(&dir.path().join("missing")).is_err());

        let empty = dir.path().join("empty");
        std::fs::write(&empty, b"\n").unwrap_or_else(|_| unreachable!());
        assert!(super::ResolvedSecret::load_from_file(&empty).is_err());

        let with_space = dir.path().join("space");
        std::fs::write(&with_space, b"lin_api_bad key\n").unwrap_or_else(|_| unreachable!());
        assert!(super::ResolvedSecret::load_from_file(&with_space).is_err());

        let oversized = dir.path().join("oversized");
        std::fs::write(
            &oversized,
            vec![b'x'; kiln_forge_shell::MAX_SECRET_BYTES + 10],
        )
        .unwrap_or_else(|_| unreachable!());
        assert!(super::ResolvedSecret::load_from_file(&oversized).is_err());
    }
}
