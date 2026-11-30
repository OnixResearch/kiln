//! Shared forge adapter shell primitives: bounded `SecretSpec` resolution,
//! zeroized redacted credentials, and constant-time digest comparison.
//!
//! Consolidates the security-critical secret handling previously duplicated
//! between `kiln-adapter-github` and `kiln-adapter-gitea`.

use std::ffi::OsString;
use std::path::PathBuf;

use bounded_exec::{
    CommandSpec, Disposition, EnvironmentMode, ExecutionLimits, Input, OutcomePolicy, RunRequest,
    TerminationScope, run,
};
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};
use kiln_types::Diagnostic;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

/// Maximum accepted secret byte length (`4 KiB`).
pub const MAX_SECRET_BYTES: usize = 4_096;
/// Maximum accepted secret name / profile / provider byte length.
pub const MAX_SECRET_NAME_BYTES: usize = 128;
/// Maximum accepted secret executable / project root path bytes.
pub const MAX_SECRET_PATH_BYTES: usize = 4_096;
/// Maximum accepted secret access reason bytes.
pub const MAX_SECRET_REASON_BYTES: usize = 256;
/// SecretSpec execution timeout in milliseconds.
pub const SECRET_EXEC_TIMEOUT_MS: u64 = 10_000;

/// Pinned SecretSpec executable and credential coordinate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretReference {
    pub program_path: PathBuf,
    pub program_blake3: String,
    pub project_root: PathBuf,
    pub profile: String,
    pub provider: Option<String>,
    pub secret_key: String,
}

/// Owned, zeroized, redacted secret material; deliberately neither `Clone` nor serializable.
pub struct ResolvedSecret(Zeroizing<Vec<u8>>);

impl std::fmt::Debug for ResolvedSecret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ResolvedSecret([REDACTED])")
    }
}

impl ResolvedSecret {
    /// Validate and wrap raw secret bytes, failing closed with `{prefix}_secret_value`.
    pub fn from_bytes_for(prefix: &str, bytes: Vec<u8>) -> PortResult<Self> {
        let bytes = Zeroizing::new(bytes);
        if bytes.is_empty()
            || bytes.len() > MAX_SECRET_BYTES
            || std::str::from_utf8(&bytes).is_err()
            || bytes
                .iter()
                .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
        {
            return Err(domain_err(
                &format!("{prefix}_secret_value"),
                "secret",
                "Secret material is invalid or exceeds its bound",
            ));
        }
        Ok(Self(bytes))
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn as_str_for(&self, prefix: &str) -> PortResult<&str> {
        std::str::from_utf8(&self.0).map_err(|_| {
            domain_err(
                &format!("{prefix}_secret_encoding"),
                "secret",
                "Secret material is not UTF-8",
            )
        })
    }
}

fn domain_err(code: &str, field: &str, message: &str) -> PortFailure {
    PortFailure::Domain(Diagnostic::new(code, field, message))
}

fn infra_err(code: &str, message: &str) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: code.to_owned(),
        message: message.to_owned(),
    })
}

/// Validate a [`SecretReference`] before executing any process.
pub fn admit_secret_reference(prefix: &str, reference: &SecretReference) -> PortResult<()> {
    let name = |value: &str| {
        !value.is_empty()
            && value.len() <= MAX_SECRET_NAME_BYTES
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
            && !value.starts_with('-')
    };
    let path = |value: &std::path::Path| {
        value.is_absolute()
            && value.as_os_str().len() <= MAX_SECRET_PATH_BYTES
            && !value
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
            && value
                .as_os_str()
                .as_encoded_bytes()
                .iter()
                .all(|byte| !byte.is_ascii_control())
    };
    if !path(&reference.program_path)
        || !path(&reference.project_root)
        || reference.program_blake3.len() != 64
        || !reference
            .program_blake3
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || !name(&reference.profile)
        || !name(&reference.secret_key)
        || reference
            .provider
            .as_ref()
            .is_some_and(|provider| !name(provider))
    {
        return Err(domain_err(
            &format!("{prefix}_secret_reference"),
            "secret_reference",
            "SecretSpec reference is invalid",
        ));
    }
    Ok(())
}

/// Verify the pinned executable BLAKE3 digest and resolve one secret via
/// `bounded-exec` with a cleared environment and zeroized output buffers.
pub fn resolve_secret(
    prefix: &str,
    reference: &SecretReference,
    reason: &str,
) -> PortResult<ResolvedSecret> {
    admit_secret_reference(prefix, reference)?;
    if reason.trim().is_empty()
        || reason.len() > MAX_SECRET_REASON_BYTES
        || reason.bytes().any(|byte| byte.is_ascii_control())
    {
        return Err(domain_err(
            &format!("{prefix}_secret_reason"),
            "secret_reference",
            "SecretSpec requires a bounded access reason",
        ));
    }
    let mut file = std::fs::File::open(&reference.program_path).map_err(|_| {
        infra_err(
            &format!("{prefix}_secret_executable"),
            "Pinned SecretSpec executable cannot be opened",
        )
    })?;
    let mut hasher = blake3::Hasher::new();
    std::io::copy(&mut file, &mut hasher).map_err(|_| {
        infra_err(
            &format!("{prefix}_secret_executable"),
            "Pinned SecretSpec executable cannot be read",
        )
    })?;
    if hasher.finalize().to_hex().as_str() != reference.program_blake3 {
        return Err(domain_err(
            &format!("{prefix}_secret_drift"),
            "secret_reference",
            "SecretSpec executable differs from its pinned identity",
        ));
    }
    let mut args = vec![
        OsString::from("get"),
        OsString::from(&reference.secret_key),
        OsString::from("--profile"),
        OsString::from(&reference.profile),
    ];
    if let Some(provider) = &reference.provider {
        args.extend([OsString::from("--provider"), OsString::from(provider)]);
    }
    args.extend([OsString::from("--reason"), OsString::from(reason)]);
    let mut output = run(RunRequest {
        command: CommandSpec {
            program: reference.program_path.clone(),
            args,
            current_dir: reference.project_root.clone(),
            environment_mode: EnvironmentMode::Clear,
            environment: Vec::new(),
            input: Input::Null,
        },
        limits: ExecutionLimits {
            timeout_ms: SECRET_EXEC_TIMEOUT_MS,
            stdin_max_bytes: 1,
            stdout_max_bytes: MAX_SECRET_BYTES + 2,
            stderr_max_bytes: MAX_SECRET_BYTES,
            poll_interval_ms: 20,
            teardown_timeout_ms: 2_000,
        },
        termination_scope: TerminationScope::ProcessGroup,
        outcome_policy: OutcomePolicy::new(vec![0], true, true).map_err(|_| {
            infra_err(
                &format!("{prefix}_secret_policy"),
                "SecretSpec execution policy is invalid",
            )
        })?,
    })
    .map_err(|_| {
        infra_err(
            &format!("{prefix}_secret_process"),
            "SecretSpec resolution could not complete",
        )
    })?;
    output.stderr.bytes.zeroize();
    let mut bytes = Zeroizing::new(std::mem::take(&mut output.stdout.bytes));
    match output.disposition {
        Disposition::Succeeded => {
            let length = bytes.len();
            let end = if bytes.ends_with(b"\r\n") {
                length.saturating_sub(2)
            } else if bytes.ends_with(b"\n") {
                length.saturating_sub(1)
            } else {
                length
            };
            bytes
                .get_mut(end..)
                .ok_or_else(|| {
                    infra_err(
                        &format!("{prefix}_secret_output"),
                        "SecretSpec output bounds were invalid",
                    )
                })?
                .zeroize();
            bytes.truncate(end);
            ResolvedSecret::from_bytes_for(prefix, std::mem::take(&mut *bytes))
        }
        Disposition::TimedOut => Err(PortFailure::TimedOut(InfrastructureFailure {
            code: format!("{prefix}_secret_timeout"),
            message: "SecretSpec resolution exceeded its deadline".into(),
        })),
        _ => Err(domain_err(
            &format!("{prefix}_secret_unresolved"),
            "secret",
            "SecretSpec resolution failed or exceeded its output bound",
        )),
    }
}

/// Constant-time equality comparison for fixed-length MAC/signature digests.
#[must_use]
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Shared webhook HMAC-SHA256 verification and Git/forge identifier validators.
pub mod webhook {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    /// Maximum webhook header value bytes (`64`).
    pub const MAX_HEADER_BYTES: usize = 64;
    /// Maximum webhook signing secret bytes (`64 KiB`).
    pub const MAX_WEBHOOK_SECRET_BYTES: usize = 65_536;
    /// Maximum Git reference length in bytes (`1 KiB`).
    pub const MAX_REFERENCE_BYTES: usize = 1024;

    /// Decode one lowercase ASCII hexadecimal digit (`0-9`, `a-f`).
    #[must_use]
    pub const fn hex_digit(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            _ => None,
        }
    }

    /// Verify a webhook HMAC-SHA256 hex digest in constant time.
    ///
    /// When `require_sha256_prefix` is `true` (GitHub), `signature` must start
    /// with `sha256=` followed by 64 lowercase hex characters. When `false`
    /// (Gitea), `sha256=` is optional while `sha1=` and malformed values fail.
    #[must_use]
    pub fn verify_hmac_sha256_hex(
        signature: &str,
        body: &[u8],
        secret: &[u8],
        require_sha256_prefix: bool,
    ) -> bool {
        if secret.is_empty() || secret.len() > MAX_WEBHOOK_SECRET_BYTES {
            return false;
        }
        let encoded = if require_sha256_prefix {
            let Some(rest) = signature.strip_prefix("sha256=") else {
                return false;
            };
            rest
        } else {
            if signature.starts_with("sha1=") {
                return false;
            }
            signature.strip_prefix("sha256=").unwrap_or(signature)
        };
        if encoded.len() != 64 {
            return false;
        }
        let mut expected = [0_u8; 32];
        for (pair, output) in encoded.as_bytes().chunks_exact(2).zip(&mut expected) {
            let [high, low] = pair else {
                return false;
            };
            let (Some(high), Some(low)) = (hex_digit(*high), hex_digit(*low)) else {
                return false;
            };
            *output = high * 16 + low;
        }
        let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret) else {
            return false;
        };
        mac.update(body);
        mac.verify_slice(&expected).is_ok()
    }

    /// Validate a 36-byte hyphenated UUID webhook delivery header.
    #[must_use]
    pub fn valid_delivery_uuid(value: &str) -> bool {
        value.len() == 36
            && value.bytes().enumerate().all(|(index, byte)| {
                if matches!(index, 8 | 13 | 18 | 23) {
                    byte == b'-'
                } else {
                    byte.is_ascii_hexdigit()
                }
            })
    }

    /// Validate a lowercase ASCII webhook event name (`[a-z][a-z0-9_]*`, <= 64 bytes).
    #[must_use]
    pub fn valid_event_name(value: &str) -> bool {
        !value.is_empty()
            && value.len() <= MAX_HEADER_BYTES
            && value.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            && value
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    }

    /// Validate a forge repository name (1..=100 bytes, not `.` or `..`).
    #[must_use]
    pub fn valid_repository_name(value: &str) -> bool {
        !value.is_empty()
            && value.len() <= 100
            && !matches!(value, "." | "..")
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    }

    /// Validate a 40-character lowercase SHA-1 hex string.
    #[must_use]
    pub fn valid_sha(value: &str) -> bool {
        value.len() == 40 && value.bytes().all(|byte| hex_digit(byte).is_some())
    }

    /// Validate a non-all-zero 40-character lowercase SHA-1 hex string.
    #[must_use]
    pub fn nonzero_sha(value: &str) -> bool {
        valid_sha(value) && value.bytes().any(|byte| byte != b'0')
    }

    /// Validate a Git push reference (`refs/heads/...` or `refs/tags/...`).
    #[must_use]
    pub fn valid_push_reference(value: &str) -> bool {
        (value.starts_with("refs/heads/") || value.starts_with("refs/tags/"))
            && valid_branch_reference(value)
    }

    /// Validate a Git branch or tag reference per `git check-ref-format`.
    #[must_use]
    pub fn valid_branch_reference(value: &str) -> bool {
        !value.is_empty()
            && value.len() <= MAX_REFERENCE_BYTES
            && !value.ends_with('.')
            && !value.contains("..")
            && !value.contains("@{")
            && !value.bytes().any(|byte| {
                byte <= b' '
                    || byte == 127
                    || matches!(byte, b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')
            })
            && value
                .split('/')
                .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhook_hmac_and_validators_accept_valid_and_reject_forged() {
        use hmac::{Hmac, Mac};
        use sha2::Sha256;

        let secret = b"top-secret-webhook-key";
        let body = br#"{"zen":"keep it pure"}"#;
        let mut mac = Hmac::<Sha256>::new_from_slice(secret).unwrap_or_else(|_| unreachable!());
        mac.update(body);
        let digest: String = mac
            .finalize()
            .into_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let prefixed = format!("sha256={digest}");

        assert!(webhook::verify_hmac_sha256_hex(&prefixed, body, secret, true));
        assert!(!webhook::verify_hmac_sha256_hex(&digest, body, secret, true));
        assert!(webhook::verify_hmac_sha256_hex(&prefixed, body, secret, false));
        assert!(webhook::verify_hmac_sha256_hex(&digest, body, secret, false));
        assert!(!webhook::verify_hmac_sha256_hex(
            &format!("sha1={digest}"),
            body,
            secret,
            false
        ));
        assert!(!webhook::verify_hmac_sha256_hex(&prefixed, b"tampered", secret, true));
        assert!(!webhook::verify_hmac_sha256_hex(&prefixed, body, b"", true));
        assert!(!webhook::verify_hmac_sha256_hex(
            &prefixed.to_ascii_uppercase(),
            body,
            secret,
            true
        ));

        assert!(webhook::valid_delivery_uuid("12345678-1234-1234-1234-1234567890ab"));
        assert!(!webhook::valid_delivery_uuid("not-a-uuid"));
        assert!(webhook::valid_event_name("pull_request"));
        assert!(!webhook::valid_event_name("Pull-Request"));
        assert!(webhook::valid_push_reference("refs/heads/main"));
        assert!(!webhook::valid_push_reference("refs/heads/bad..ref"));
        assert!(webhook::nonzero_sha("0123456789abcdef0123456789abcdef01234567"));
        assert!(!webhook::nonzero_sha(&"0".repeat(40)));
    }

    #[test]
    fn constant_time_eq_distinguishes_equal_different_and_length_mismatch() {
        assert!(constant_time_eq(b"abcdef", b"abcdef"));
        assert!(!constant_time_eq(b"abcdef", b"abcdeg"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }

    #[test]
    fn rejects_invalid_secret_material_and_redacts_debug() {
        for bad in [
            vec![],
            vec![0xff],
            b"bad\r\nHeader: x".to_vec(),
            vec![b'a'; MAX_SECRET_BYTES + 1],
        ] {
            assert!(ResolvedSecret::from_bytes_for("forge", bad).is_err());
        }
        let s1 = ResolvedSecret::from_bytes_for("forge", b"short".to_vec())
            .unwrap_or_else(|_| unreachable!());
        let s2 = ResolvedSecret::from_bytes_for("forge", b"much-longer-secret-value".to_vec())
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(format!("{s1:?}"), "ResolvedSecret([REDACTED])");
        assert_eq!(format!("{s1:?}"), format!("{s2:?}"));
    }
}
