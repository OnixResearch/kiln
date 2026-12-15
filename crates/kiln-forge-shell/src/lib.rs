//! Shared forge adapter shell primitives: bounded `SecretSpec` resolution,
//! zeroized redacted credentials, and constant-time digest comparison.
//!
//! Consolidates the security-critical secret handling previously duplicated
//! between `kiln-adapter-github` and `kiln-adapter-gitea`.

#![cfg_attr(
    not(test),
    deny(
        clippy::wildcard_enum_match_arm,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )
)]

pub mod events_runtime;
pub mod export_store;
pub mod job_runtime;
pub mod outbox_store;
pub mod profile;
pub mod replay_store;
pub mod server_runtime;
pub mod service_runtime;
pub mod status_runtime;
pub mod test_suites;

use std::ffi::OsString;
use std::path::PathBuf;

use bounded_exec::{
    CommandSpec, Disposition, EnvironmentMode, ExecutionLimits, Input, OutcomePolicy, RunRequest,
    TerminationScope, run,
};
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};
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

    /// Compare this secret with `candidate` in constant time without exposing secret bytes.
    #[must_use]
    pub fn constant_time_eq(&self, candidate: &[u8]) -> bool {
        constant_time_eq(self.as_bytes(), candidate)
    }
}

pub(crate) fn domain_err(code: &str, field: &str, message: &str) -> PortFailure {
    PortFailure::domain(code, field, message)
}

/// Format Unix milliseconds as strict RFC 3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`) for `1970..=9999`.
///
/// # Errors
/// Returns a domain [`PortFailure`] with `code` and `field` if `ms / 1_000` overflows `i64`
/// (`overflow_message`) or falls outside `1970..=9999` (`range_message`).
pub fn format_rfc3339_utc_ms(
    ms: u64,
    code: &str,
    field: &str,
    overflow_message: &str,
    range_message: &str,
) -> PortResult<String> {
    let seconds = i64::try_from(ms / 1_000)
        .map_err(|_| PortFailure::domain(code, field, overflow_message))?;
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days, admitted for 1970..=9999 (day 2_932_896 is 9999-12-31).
    if !(0..=2_932_896).contains(&days) {
        return Err(PortFailure::domain(code, field, range_message));
    }
    let z = days.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let doe = z.saturating_sub(era.saturating_mul(146_097));
    let yoe = doe
        .saturating_sub(doe.div_euclid(1_460))
        .saturating_add(doe.div_euclid(36_524))
        .saturating_sub(doe.div_euclid(146_096))
        .div_euclid(365);
    let mut year = yoe.saturating_add(era.saturating_mul(400));
    let doy = doe.saturating_sub(
        yoe.saturating_mul(365)
            .saturating_add(yoe.div_euclid(4))
            .saturating_sub(yoe.div_euclid(100)),
    );
    let mp = doy.saturating_mul(5).saturating_add(2).div_euclid(153);
    let day = doy
        .saturating_sub(mp.saturating_mul(153).saturating_add(2).div_euclid(5))
        .saturating_add(1);
    let month = if mp < 10 {
        mp.saturating_add(3)
    } else {
        mp.saturating_sub(9)
    };
    if month <= 2 {
        year = year.saturating_add(1);
    }
    if !(1970..=9999).contains(&year) {
        return Err(PortFailure::domain(code, field, range_message));
    }
    let hour = rem.div_euclid(3_600);
    let minute = rem.rem_euclid(3_600).div_euclid(60);
    let second = rem.rem_euclid(60);
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
    ))
}

pub(crate) fn scoped_domain_err(
    prefix: &str,
    field_suffix: &str,
    code_suffix: &str,
    message: &str,
) -> PortFailure {
    domain_err(
        &format!("{prefix}_{code_suffix}"),
        &format!("{prefix}.{field_suffix}"),
        message,
    )
}

pub(crate) fn prefixed_domain_err(
    prefix: &str,
    display_name: &str,
    code_suffix: &str,
    field_suffix: &str,
    message_suffix: &str,
) -> PortFailure {
    scoped_domain_err(
        prefix,
        field_suffix,
        code_suffix,
        &format!("{display_name} {message_suffix}"),
    )
}

pub(crate) fn infra_err(code: &str, message: &str) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: code.to_owned(),
        message: message.to_owned(),
    })
}

/// Validate a [`SecretReference`] before executing any process.
pub fn admit_secret_reference(prefix: &str, reference: &SecretReference) -> PortResult<()> {
    let name = |value: &str| {
        !value.starts_with('-') && kiln_types::is_valid_safe_id(value, MAX_SECRET_NAME_BYTES)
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
    let mut output = run(RunRequest {
        command: build_secret_command(reference, reason),
        limits: ExecutionLimits {
            timeout_ms: SECRET_EXEC_TIMEOUT_MS,
            stdin_max_bytes: 1,
            stdout_max_bytes: MAX_SECRET_BYTES.saturating_add(2),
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
    parse_secret_output(
        prefix,
        output.disposition,
        &mut output.stdout.bytes,
        &mut output.stderr.bytes,
    )
}

fn build_secret_command(reference: &SecretReference, reason: &str) -> CommandSpec {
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
    CommandSpec {
        program: reference.program_path.clone(),
        args,
        current_dir: reference.project_root.clone(),
        environment_mode: EnvironmentMode::Clear,
        environment: Vec::new(),
        input: Input::Null,
    }
}

fn parse_secret_output(
    prefix: &str,
    disposition: Disposition,
    stdout_bytes: &mut Vec<u8>,
    stderr_bytes: &mut Vec<u8>,
) -> PortResult<ResolvedSecret> {
    stderr_bytes.zeroize();
    let mut bytes = Zeroizing::new(std::mem::take(stdout_bytes));
    match disposition {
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
        Disposition::ExitFailed | Disposition::Cancelled | Disposition::OutputLimitExceeded(_) => {
            Err(domain_err(
                &format!("{prefix}_secret_unresolved"),
                "secret",
                "SecretSpec resolution failed or exceeded its output bound",
            ))
        }
    }
}

/// Define a forge-specific `secret` module surface (`SecretReference`,
/// redacted `ResolvedSecret`, `admit_secret_reference`, `resolve_secret`)
/// backed by [`crate`].
#[macro_export]
macro_rules! define_forge_secret {
    (prefix: $prefix:literal $(,)?) => {
        pub use $crate::SecretReference;

        const PREFIX: &str = $prefix;

        /// Owned, redacted material; deliberately neither Clone nor serializable.
        #[derive(Debug)]
        pub struct ResolvedSecret($crate::ResolvedSecret);

        impl ResolvedSecret {
            pub fn from_bytes(bytes: Vec<u8>) -> kiln_provider_api::PortResult<Self> {
                $crate::ResolvedSecret::from_bytes_for(PREFIX, bytes).map(Self)
            }

            #[must_use]
            pub fn as_bytes(&self) -> &[u8] {
                self.0.as_bytes()
            }

            pub fn as_str(&self) -> kiln_provider_api::PortResult<&str> {
                self.0.as_str_for(PREFIX)
            }
        }

        pub fn admit_secret_reference(
            reference: &SecretReference,
        ) -> kiln_provider_api::PortResult<()> {
            $crate::admit_secret_reference(PREFIX, reference)
        }

        pub fn resolve_secret(
            reference: &SecretReference,
            reason: &str,
        ) -> kiln_provider_api::PortResult<ResolvedSecret> {
            $crate::resolve_secret(PREFIX, reference, reason).map(ResolvedSecret)
        }
    };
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

/// Constant-time equality comparison for UTF-8 secret or token strings.
#[must_use]
pub fn constant_time_str_eq(left: &str, right: &str) -> bool {
    constant_time_eq(left.as_bytes(), right.as_bytes())
}

/// Shared webhook HMAC-SHA256 verification and Git/forge identifier validators.
pub mod webhook {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    /// Maximum webhook header value bytes (`64`).
    pub const MAX_HEADER_BYTES: usize = 64;
    /// Maximum webhook delivery identifier bytes (`128`; covers UUIDs and BLAKE3 hex IDs).
    pub const MAX_DELIVERY_ID_BYTES: usize = 128;
    /// Maximum HTTP `Authorization: Bearer` token bytes (`8 KiB`).
    pub const MAX_BEARER_TOKEN_BYTES: usize = 8_192;
    /// Maximum outbound HTTPS forge webhook/status endpoint URL bytes (`2 KiB`).
    pub const MAX_ENDPOINT_BYTES: usize = 2_048;
    /// Maximum webhook signing secret bytes (`64 KiB`).
    pub const MAX_WEBHOOK_SECRET_BYTES: usize = 65_536;
    /// Maximum Git reference length in bytes (`1 KiB`).
    pub const MAX_REFERENCE_BYTES: usize = 1024;

    /// Decode one lowercase ASCII hexadecimal digit (`0-9`, `a-f`).
    #[must_use]
    pub const fn hex_digit(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte.saturating_sub(b'0')),
            b'a'..=b'f' => Some(byte.saturating_sub(b'a').saturating_add(10)),
            _ => None,
        }
    }

    /// Compute a bounded webhook HMAC-SHA256 lowercase hex digest.
    ///
    /// Returns `None` when `secret` is empty or exceeds [`MAX_WEBHOOK_SECRET_BYTES`].
    /// When `include_sha256_prefix` is `true`, returns `"sha256=<64-hex>"` (GitHub/Tangled);
    /// otherwise returns the bare 64-character lowercase hex digest (Gitea).
    #[must_use]
    pub fn sign_hmac_sha256_hex(
        body: &[u8],
        secret: &[u8],
        include_sha256_prefix: bool,
    ) -> Option<String> {
        if secret.is_empty() || secret.len() > MAX_WEBHOOK_SECRET_BYTES {
            return None;
        }
        let mut mac = Hmac::<Sha256>::new_from_slice(secret).ok()?;
        mac.update(body);
        let digest = mac.finalize().into_bytes();
        let mut out = String::with_capacity(if include_sha256_prefix { 71 } else { 64 });
        if include_sha256_prefix {
            out.push_str("sha256=");
        }
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{byte:02x}");
        }
        Some(out)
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
            *output = high.saturating_mul(16).saturating_add(low);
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
        kiln_types::is_hyphenated_uuid(value)
    }

    /// Validate a lowercase ASCII webhook event name (`[a-z][a-z0-9_]*`, <= 64 bytes).
    #[must_use]
    pub fn valid_event_name(value: &str) -> bool {
        kiln_types::is_valid_lowercase_token(value, MAX_HEADER_BYTES, false, b"_")
    }

    /// Validate a forge repository name (1..=100 bytes, not `.` or `..`).
    #[must_use]
    pub fn valid_repository_name(value: &str) -> bool {
        kiln_types::is_valid_segment(value, 100)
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

    /// Extract a bounded `Authorization: Bearer <token>` value, failing closed on empty,
    /// whitespace-containing, control-character, or oversized tokens.
    #[must_use]
    pub fn extract_bearer_token(header: Option<&str>, max_bytes: usize) -> Option<&str> {
        let bound = max_bytes.min(MAX_BEARER_TOKEN_BYTES);
        let token = header?.strip_prefix("Bearer ")?;
        if token.is_empty()
            || token.len() > bound
            || token
                .bytes()
                .any(|byte| byte <= b' ' || byte == 0x7f || !byte.is_ascii())
        {
            return None;
        }
        Some(token)
    }

    /// Validate a bounded single-line printable ASCII HTTP header value (rejects CRLF/NUL injection).
    #[must_use]
    pub fn valid_header_value(value: &str, max_bytes: usize) -> bool {
        !value.is_empty()
            && value.len() <= max_bytes
            && value.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
    }

    /// Validate a bounded forge webhook delivery identifier (covers UUIDs and BLAKE3 hex digests).
    #[must_use]
    pub fn valid_delivery_id(value: &str) -> bool {
        kiln_types::is_valid_safe_id(value, MAX_DELIVERY_ID_BYTES)
    }

    /// Validate a bounded HTTPS forge status/webhook endpoint URL.
    #[must_use]
    pub fn valid_https_endpoint(url: &str) -> bool {
        let Some(rest) = url.strip_prefix("https://") else {
            return false;
        };
        if url.len() > MAX_ENDPOINT_BYTES || rest.is_empty() {
            return false;
        }
        let host = rest.split('/').next().unwrap_or("");
        !host.is_empty()
            && !host.starts_with(':')
            && url.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
    }

    /// Validate that a bounded HTTP payload is non-empty and does not exceed `max_bytes`.
    #[must_use]
    pub fn validate_bounded_http_body(body: &[u8], max_bytes: usize) -> bool {
        !body.is_empty() && body.len() <= max_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhook_hmac_and_validators_accept_valid_and_reject_forged() {
        let secret = b"top-secret-webhook-key";
        let body = br#"{"zen":"keep it pure"}"#;
        let prefixed = webhook::sign_hmac_sha256_hex(body, secret, true)
            .unwrap_or_else(|| unreachable!("valid secret must sign"));
        let digest = webhook::sign_hmac_sha256_hex(body, secret, false)
            .unwrap_or_else(|| unreachable!("valid secret must sign"));
        assert_eq!(prefixed, format!("sha256={digest}"));

        assert!(webhook::verify_hmac_sha256_hex(
            &prefixed, body, secret, true
        ));
        assert!(!webhook::verify_hmac_sha256_hex(
            &digest, body, secret, true
        ));
        assert!(webhook::verify_hmac_sha256_hex(
            &prefixed, body, secret, false
        ));
        assert!(webhook::verify_hmac_sha256_hex(
            &digest, body, secret, false
        ));
        assert!(!webhook::verify_hmac_sha256_hex(
            &format!("sha1={digest}"),
            body,
            secret,
            false
        ));
        assert!(!webhook::verify_hmac_sha256_hex(
            &prefixed,
            b"tampered",
            secret,
            true
        ));
        assert!(!webhook::verify_hmac_sha256_hex(&prefixed, body, b"", true));
        assert!(webhook::sign_hmac_sha256_hex(body, b"", true).is_none());
        let oversized_secret = vec![b's'; webhook::MAX_WEBHOOK_SECRET_BYTES + 1];
        assert!(webhook::sign_hmac_sha256_hex(body, &oversized_secret, true).is_none());
        assert!(!webhook::verify_hmac_sha256_hex(
            &prefixed,
            body,
            &oversized_secret,
            true
        ));
        assert!(!webhook::verify_hmac_sha256_hex(
            &prefixed.to_ascii_uppercase(),
            body,
            secret,
            true
        ));

        assert!(webhook::valid_delivery_uuid(
            "12345678-1234-1234-1234-1234567890ab"
        ));
        assert!(!webhook::valid_delivery_uuid("not-a-uuid"));
        assert!(webhook::valid_event_name("pull_request"));
        assert!(!webhook::valid_event_name("Pull-Request"));
        assert!(webhook::valid_push_reference("refs/heads/main"));
        assert!(!webhook::valid_push_reference("refs/heads/bad..ref"));
        assert!(webhook::nonzero_sha(
            "0123456789abcdef0123456789abcdef01234567"
        ));
        assert!(!webhook::nonzero_sha(&"0".repeat(40)));
    }

    #[test]
    fn bounded_header_bearer_delivery_and_endpoint_helpers_fail_closed() {
        assert_eq!(
            webhook::extract_bearer_token(Some("Bearer abc.def-123"), 64),
            Some("abc.def-123")
        );
        assert_eq!(webhook::extract_bearer_token(None, 64), None);
        assert_eq!(webhook::extract_bearer_token(Some("Basic abc"), 64), None);
        assert_eq!(webhook::extract_bearer_token(Some("Bearer "), 64), None);
        assert_eq!(
            webhook::extract_bearer_token(Some("Bearer bad token"), 64),
            None
        );
        assert_eq!(
            webhook::extract_bearer_token(Some("Bearer bad\r\nX: 1"), 64),
            None
        );
        assert_eq!(
            webhook::extract_bearer_token(Some("Bearer toolong"), 4),
            None
        );

        assert!(webhook::valid_header_value("org.tangled.ci.pipeline", 64));
        assert!(!webhook::valid_header_value("", 64));
        assert!(!webhook::valid_header_value("bad\r\nHeader: x", 64));
        assert!(!webhook::valid_header_value("bad\x00nul", 64));
        assert!(!webhook::valid_header_value("abcdef", 4));

        assert!(webhook::valid_delivery_id(
            "12345678-1234-1234-1234-1234567890ab"
        ));
        assert!(webhook::valid_delivery_id(&"a".repeat(64)));
        assert!(!webhook::valid_delivery_id(""));
        assert!(!webhook::valid_delivery_id("has space"));
        assert!(!webhook::valid_delivery_id(
            &"a".repeat(webhook::MAX_DELIVERY_ID_BYTES + 1)
        ));

        assert!(webhook::valid_https_endpoint(
            "https://spindle.example.com/status"
        ));
        assert!(!webhook::valid_https_endpoint(
            "http://spindle.example.com/status"
        ));
        assert!(!webhook::valid_https_endpoint("https://"));
        assert!(!webhook::valid_https_endpoint("https://:443/path"));
        assert!(!webhook::valid_https_endpoint("https://host/bad path"));
        assert!(!webhook::valid_https_endpoint("https://host/\r\n"));

        assert!(webhook::validate_bounded_http_body(b"{}", 64));
        assert!(!webhook::validate_bounded_http_body(b"", 64));
        assert!(!webhook::validate_bounded_http_body(b"12345", 4));
    }

    #[test]
    fn constant_time_eq_distinguishes_equal_different_and_length_mismatch() {
        assert!(constant_time_eq(b"abcdef", b"abcdef"));
        assert!(!constant_time_eq(b"abcdef", b"abcdeg"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(constant_time_str_eq("tok_1234", "tok_1234"));
        assert!(!constant_time_str_eq("tok_1234", "tok_1235"));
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
        assert!(s1.constant_time_eq(b"short"));
        assert!(!s1.constant_time_eq(b"shorx"));
        assert!(!s1.constant_time_eq(b"much-longer-secret-value"));
        assert_eq!(format!("{s1:?}"), "ResolvedSecret([REDACTED])");
        assert_eq!(format!("{s1:?}"), format!("{s2:?}"));
    }

    #[test]
    fn secret_command_clears_environment_and_output_parser_zeroizes_and_redacts() {
        let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let exe = std::env::current_exe().unwrap_or_else(|_| unreachable!());
        let exe_bytes = std::fs::read(&exe).unwrap_or_else(|_| unreachable!());
        let reference = SecretReference {
            program_path: exe,
            program_blake3: blake3::hash(&exe_bytes).to_hex().to_string(),
            project_root: root.path().to_path_buf(),
            profile: "ci".to_owned(),
            provider: Some("fixture".to_owned()),
            secret_key: "FORGE_TOKEN".to_owned(),
        };
        assert!(admit_secret_reference("forge", &reference).is_ok());

        let cmd = build_secret_command(&reference, "fixture access");
        assert_eq!(cmd.environment_mode, EnvironmentMode::Clear);
        assert!(cmd.environment.is_empty());
        assert_eq!(cmd.current_dir, root.path());
        assert_eq!(
            cmd.args,
            vec![
                OsString::from("get"),
                OsString::from("FORGE_TOKEN"),
                OsString::from("--profile"),
                OsString::from("ci"),
                OsString::from("--provider"),
                OsString::from("fixture"),
                OsString::from("--reason"),
                OsString::from("fixture access"),
            ]
        );

        let mut stdout = b"fixture-token\r\n".to_vec();
        let mut stderr = b"private-stderr".to_vec();
        let resolved =
            parse_secret_output("forge", Disposition::Succeeded, &mut stdout, &mut stderr)
                .unwrap_or_else(|_| unreachable!());
        assert_eq!(resolved.as_bytes(), b"fixture-token");
        assert!(stderr.iter().all(|&b| b == 0));

        let mut fail_stdout = Vec::new();
        let mut fail_stderr = b"private-value".to_vec();
        let err = parse_secret_output(
            "forge",
            Disposition::ExitFailed,
            &mut fail_stdout,
            &mut fail_stderr,
        )
        .err()
        .unwrap_or_else(|| unreachable!());
        assert!(!format!("{err:?}").contains("private-value"));
        assert!(matches!(err, PortFailure::Domain(_)));

        let mut empty_out = Vec::new();
        let mut empty_err = Vec::new();
        assert!(matches!(
            parse_secret_output(
                "forge",
                Disposition::TimedOut,
                &mut empty_out,
                &mut empty_err
            ),
            Err(PortFailure::TimedOut(_))
        ));

        let mut bad_token = b"bad token\n".to_vec();
        assert!(
            parse_secret_output(
                "forge",
                Disposition::Succeeded,
                &mut bad_token,
                &mut empty_err
            )
            .is_err()
        );

        let mut oversized = vec![b'x'; MAX_SECRET_BYTES + 1];
        assert!(
            parse_secret_output(
                "forge",
                Disposition::Succeeded,
                &mut oversized,
                &mut empty_err
            )
            .is_err()
        );

        let mut drifted = reference;
        drifted.program_blake3 = "0".repeat(64);
        assert!(matches!(
            resolve_secret("forge", &drifted, "fixture"),
            Err(PortFailure::Domain(_))
        ));
    }
}
