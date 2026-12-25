//! Strict fail-closed canonical store path validation
//! (`/(mantle|nix)/store/<32-nixbase32>-<name>`).

use core::fmt;

use serde::{Deserialize, Serialize};

/// Canonical Mantle store root directory (without trailing slash).
pub const MANTLE_STORE_ROOT: &str = "/mantle/store";
/// Canonical Nix store root directory (without trailing slash).
pub const NIX_STORE_ROOT: &str = "/nix/store";
/// Canonical Mantle store root prefix.
pub const MANTLE_STORE_PREFIX: &str = "/mantle/store/";
/// Canonical Nix store root prefix.
pub const NIX_STORE_PREFIX: &str = "/nix/store/";
/// Exact character length of a Nix base32 store path hash prefix.
pub const NIX_STORE_HASH_LEN: usize = 32;
/// Maximum byte length admitted for a canonical store path.
pub const MAX_STORE_PATH_BYTES: usize = 512;

const MAX_STORE_PATH_BYTES_U64: u64 = 512;

/// Strip an admitted canonical store prefix (`/mantle/store/` or `/nix/store/`).
#[must_use]
pub fn strip_canonical_store_prefix(path: &str) -> Option<&str> {
    path.strip_prefix(MANTLE_STORE_PREFIX)
        .or_else(|| path.strip_prefix(NIX_STORE_PREFIX))
}

/// Return `true` when `path` names a store entry or subpath strictly under an
/// admitted canonical store root (`/mantle/store/<entry>...` or
/// `/nix/store/<entry>...`), rejecting bare store roots, empty trailing
/// prefixes, double leading slashes, and lookalike prefixes such as
/// `/nix/store-evil/...`.
#[must_use]
pub fn is_canonical_store_path_or_subpath(path: &str) -> bool {
    strip_canonical_store_prefix(path)
        .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'))
}

/// Return `true` when `path` is an admitted canonical store root itself
/// (`/mantle/store` or `/nix/store`) or any path beneath it
/// (`/mantle/store/...` or `/nix/store/...`).
///
/// Intended for fail-closed negative/forbidden guards rejecting mutable work
/// roots or warm pool directories inside immutable stores.
#[must_use]
pub fn is_canonical_store_root_or_subpath(path: &str) -> bool {
    path == MANTLE_STORE_ROOT
        || path == NIX_STORE_ROOT
        || strip_canonical_store_prefix(path).is_some()
}

/// Fail-closed validation errors for Nix store paths.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorePathError {
    TooLong { len: Option<u64>, max: u64 },
    ControlCharacter,
    MissingStorePrefix,
    ContainsPathSeparator,
    ContainsTraversal,
    MissingNameSeparator,
    InvalidHashPrefix,
    InvalidStoreName,
}

impl fmt::Display for StorePathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong {
                len: Some(len),
                max,
            } => {
                write!(f, "store path length {len} exceeds maximum {max} bytes")
            }
            Self::TooLong { len: None, max } => {
                write!(f, "store path length exceeds maximum {max} bytes")
            }
            Self::ControlCharacter => {
                write!(f, "store path contains an ASCII control character")
            }
            Self::MissingStorePrefix => {
                write!(
                    f,
                    "store path must start with '{MANTLE_STORE_PREFIX}' or '{NIX_STORE_PREFIX}'"
                )
            }
            Self::ContainsPathSeparator => {
                write!(
                    f,
                    "store path must not contain extra '/', '//', or trailing '/'"
                )
            }
            Self::ContainsTraversal => {
                write!(f, "store path must not contain '..' traversal sequences")
            }
            Self::MissingNameSeparator => {
                write!(
                    f,
                    "store path must be formatted as /(mantle|nix)/store/<32-nixbase32>-<name>"
                )
            }
            Self::InvalidHashPrefix => {
                write!(
                    f,
                    "store path hash must be exactly {NIX_STORE_HASH_LEN} Nix base32 characters"
                )
            }
            Self::InvalidStoreName => {
                write!(
                    f,
                    "store path name is empty, starts with '.', or contains disallowed characters"
                )
            }
        }
    }
}

impl core::error::Error for StorePathError {}

/// Validate a canonical `/mantle/store/<32-nixbase32>-<name>` or
/// `/nix/store/<32-nixbase32>-<name>` store path.
///
/// Enforces:
/// - length `<= MAX_STORE_PATH_BYTES` (512 bytes)
/// - zero ASCII control characters (including NUL, CR, LF, and DEL `0x7f`)
/// - exact `/mantle/store/` or `/nix/store/` prefix
/// - zero additional `/` characters (rejecting `//`, trailing `/`, and subpaths)
/// - zero `..` traversal sequences
/// - exact 32-character Nix base32 hash (`0123456789abcdfghijklmnpqrsvwxyz`)
/// - non-empty safe store name not starting with `.`
///
/// # Errors
/// Returns [`StorePathError`] if any invariant is violated.
pub fn validate_nix_store_path(path: &str) -> Result<(), StorePathError> {
    if path.len() > MAX_STORE_PATH_BYTES {
        return Err(StorePathError::TooLong {
            len: u64::try_from(path.len()).ok(),
            max: MAX_STORE_PATH_BYTES_U64,
        });
    }
    if path.bytes().any(|b| b.is_ascii_control()) {
        return Err(StorePathError::ControlCharacter);
    }
    let Some(rest) = strip_canonical_store_prefix(path) else {
        return Err(StorePathError::MissingStorePrefix);
    };
    if rest.contains('/') {
        return Err(StorePathError::ContainsPathSeparator);
    }
    if rest.contains("..") {
        return Err(StorePathError::ContainsTraversal);
    }
    let Some((hash_part, name_part)) = rest.split_once('-') else {
        return Err(StorePathError::MissingNameSeparator);
    };
    if hash_part.len() != NIX_STORE_HASH_LEN || !hash_part.bytes().all(is_nix_base32_byte) {
        return Err(StorePathError::InvalidHashPrefix);
    }
    if name_part.is_empty()
        || name_part.starts_with('.')
        || !name_part.bytes().all(is_valid_store_name_byte)
    {
        return Err(StorePathError::InvalidStoreName);
    }
    Ok(())
}

const fn is_nix_base32_byte(b: u8) -> bool {
    matches!(
        b,
        b'0'..=b'9' | b'a'..=b'd' | b'f'..=b'n' | b'p'..=b's' | b'v'..=b'z'
    )
}

const fn is_valid_store_name_byte(b: u8) -> bool {
    matches!(
        b,
        b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'+' | b'-' | b'.' | b'_' | b'?' | b'='
    )
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use super::*;

    const VALID_PATH: &str =
        "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-nixos-system-aspen1-25.05";

    #[test]
    fn accepts_valid_nix_and_mantle_store_paths() {
        assert_eq!(validate_nix_store_path(VALID_PATH), Ok(()));
        assert_eq!(
            validate_nix_store_path(
                "/nix/store/zyxwvsqrpnmlkjihgfdcba9876543210-pkg_name+1.0-rc1?=ok"
            ),
            Ok(())
        );
        assert_eq!(
            validate_nix_store_path(
                "/mantle/store/faf1ib9q6bns3lq0lihws2pjm9l6sqcj-onixos-system-aspen2"
            ),
            Ok(())
        );
        assert_eq!(
            strip_canonical_store_prefix(
                "/mantle/store/faf1ib9q6bns3lq0lihws2pjm9l6sqcj-onixos-system-aspen2"
            ),
            Some("faf1ib9q6bns3lq0lihws2pjm9l6sqcj-onixos-system-aspen2")
        );
    }

    #[test]
    fn rejects_invalid_mantle_store_paths() {
        assert_eq!(
            validate_nix_store_path("/mantle/store/short-name"),
            Err(StorePathError::InvalidHashPrefix)
        );
        assert_eq!(
            validate_nix_store_path("/mantle/store/0123456789abcdfghijklmnpqrsvwxyz-../escape"),
            Err(StorePathError::ContainsPathSeparator)
        );
        assert_eq!(
            validate_nix_store_path("/mantle/store/0123456789abcdfghijklmnpqrsvwxyz-.hidden"),
            Err(StorePathError::InvalidStoreName)
        );
    }

    #[test]
    fn rejects_traversal_slashes_controls_bad_base32_and_oversized() {
        assert_eq!(
            validate_nix_store_path("/tmp/0123456789abcdfghijklmnpqrsvwxyz-foo"),
            Err(StorePathError::MissingStorePrefix)
        );
        assert_eq!(
            validate_nix_store_path("/nix/store//0123456789abcdfghijklmnpqrsvwxyz-double-slash"),
            Err(StorePathError::ContainsPathSeparator)
        );
        assert_eq!(
            validate_nix_store_path("/nix/store/0123456789abcdfghijklmnpqrsvwxyz-trailing/"),
            Err(StorePathError::ContainsPathSeparator)
        );
        assert_eq!(
            validate_nix_store_path("/nix/store/0123456789abcdfghijklmnpqrsvwxyz-sub/path"),
            Err(StorePathError::ContainsPathSeparator)
        );
        assert_eq!(
            validate_nix_store_path("/nix/store/0123456789abcdfghijklmnpqrsvwxyz-a..b"),
            Err(StorePathError::ContainsTraversal)
        );
        assert_eq!(
            validate_nix_store_path("/nix/store/0123456789abcdfghijklmnpqrsvwxyz-name\n"),
            Err(StorePathError::ControlCharacter)
        );
        assert_eq!(
            validate_nix_store_path("/nix/store/0123456789abcdfghijklmnpqrsvwxyz-name\x7f"),
            Err(StorePathError::ControlCharacter)
        );
        assert_eq!(
            validate_nix_store_path("/nix/store/0123456789abcdfghijklmnpqrsvwxyz-name\0"),
            Err(StorePathError::ControlCharacter)
        );
        assert_eq!(
            validate_nix_store_path("/nix/store/0123456789abcdfghijklmnpqrsvwxyz"),
            Err(StorePathError::MissingNameSeparator)
        );
        for bad_hash in [
            "/nix/store/short-name",
            "/nix/store/eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-has-e",
            "/nix/store/oooooooooooooooooooooooooooooooo-has-o",
            "/nix/store/tttttttttttttttttttttttttttttttt-has-t",
            "/nix/store/uuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuu-has-u",
            "/nix/store/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA-uppercase",
        ] {
            assert_eq!(
                validate_nix_store_path(bad_hash),
                Err(StorePathError::InvalidHashPrefix),
                "expected InvalidHashPrefix for {bad_hash}"
            );
        }
        for bad_name in [
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-",
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-.hidden",
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-bad space",
        ] {
            assert_eq!(
                validate_nix_store_path(bad_name),
                Err(StorePathError::InvalidStoreName),
                "expected InvalidStoreName for {bad_name}"
            );
        }
        let oversized = format!(
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-{}",
            "a".repeat(MAX_STORE_PATH_BYTES)
        );
        assert!(matches!(
            validate_nix_store_path(&oversized),
            Err(StorePathError::TooLong { .. })
        ));
    }

    #[test]
    fn canonical_store_path_and_root_helpers_admit_mantle_and_nix() {
        for admitted in [
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-foo",
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-foo/bin/tool",
            "/mantle/store/faf1ib9q6bns3lq0lihws2pjm9l6sqcj-onixos-system-aspen2",
            "/mantle/store/faf1ib9q6bns3lq0lihws2pjm9l6sqcj-pkg/bin/cairn",
        ] {
            assert!(
                is_canonical_store_path_or_subpath(admitted),
                "expected subpath helper to admit {admitted}"
            );
            assert!(
                is_canonical_store_root_or_subpath(admitted),
                "expected root-or-subpath helper to match {admitted}"
            );
        }

        for bare_or_empty in [
            "/nix/store",
            "/mantle/store",
            "/nix/store/",
            "/mantle/store/",
            "/nix/store//double",
            "/mantle/store//double",
        ] {
            assert!(
                !is_canonical_store_path_or_subpath(bare_or_empty),
                "expected subpath helper to reject {bare_or_empty}"
            );
            assert!(
                is_canonical_store_root_or_subpath(bare_or_empty),
                "expected root-or-subpath helper to match {bare_or_empty}"
            );
        }

        for outside in [
            "/",
            "/tmp/foo",
            "/var/lib/kiln/work",
            "/nix/store-evil/bin/tool",
            "/mantle/store-evil/bin/tool",
            "nix/store/relative",
            "mantle/store/relative",
        ] {
            assert!(
                !is_canonical_store_path_or_subpath(outside),
                "expected subpath helper to reject {outside}"
            );
            assert!(
                !is_canonical_store_root_or_subpath(outside),
                "expected root-or-subpath helper to reject {outside}"
            );
        }
    }
}
