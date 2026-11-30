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

#[cfg(test)]
mod tests {
    use super::*;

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
