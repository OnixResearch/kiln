//! Shared bounded DNS helper execution, status binding/identity admission, and
//! canonical status request identity hashing for forge adapters
//! (`kiln-adapter-gitea`, `kiln-adapter-github`, and peers).

use std::ffi::OsString;
use std::io::{Error, ErrorKind};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use bounded_exec::{
    CommandSpec, Disposition, EnvironmentMode, ExecutionLimits, Input, OutcomePolicy, RunRequest,
    TerminationScope, run,
};
use kiln_provider_api::PortResult;
use kiln_types::ContentId;

use crate::domain_err;
use crate::service_runtime::StatusState;

/// Maximum number of socket addresses accepted from a bounded DNS helper.
pub const MAX_DNS_ADDRESSES: usize = 64;
/// Maximum stdout byte length accepted from a bounded DNS helper.
pub const MAX_DNS_BYTES: usize = 4_096;

/// Parameters identifying one pinned bounded DNS resolution subprocess.
#[derive(Clone, Copy, Debug)]
pub struct BoundedDnsSpec<'a> {
    pub program: &'a Path,
    pub args: &'a [OsString],
    pub expected_destination: &'a str,
    pub expected_port: u16,
    pub timeout_ms: u64,
}

/// Resolve `netloc` by running the credential-free leaf DNS helper under
/// `bounded-exec`, enforcing destination pinning, port equality, address count,
/// and output byte bounds.
pub fn resolve_via_bounded_helper(
    spec: &BoundedDnsSpec<'_>,
    netloc: &str,
) -> std::io::Result<Vec<SocketAddr>> {
    if netloc != spec.expected_destination {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "Status DNS destination was not admitted",
        ));
    }
    let output = run(RunRequest {
        command: CommandSpec {
            program: spec.program.to_path_buf(),
            args: spec.args.to_vec(),
            current_dir: PathBuf::from("/"),
            environment_mode: EnvironmentMode::Clear,
            environment: Vec::new(),
            input: Input::Null,
        },
        limits: ExecutionLimits {
            timeout_ms: spec.timeout_ms,
            stdin_max_bytes: 1,
            stdout_max_bytes: MAX_DNS_BYTES,
            stderr_max_bytes: 1_024,
            poll_interval_ms: 10,
            teardown_timeout_ms: 2_000,
        },
        termination_scope: TerminationScope::ProcessGroup,
        outcome_policy: OutcomePolicy::new(vec![0], true, true)
            .map_err(|_| Error::other("Status DNS policy was invalid"))?,
    })
    .map_err(|_| Error::other("Status DNS helper could not complete"))?;
    if output.disposition == Disposition::TimedOut {
        return Err(Error::new(
            ErrorKind::TimedOut,
            "Status DNS helper exceeded its deadline",
        ));
    }
    if output.disposition != Disposition::Succeeded {
        return Err(Error::other(
            "Status DNS helper failed or exceeded its output bound",
        ));
    }
    parse_dns_helper_output(&output.stdout.bytes, spec.expected_port)
}

fn parse_dns_helper_output(bytes: &[u8], expected_port: u16) -> std::io::Result<Vec<SocketAddr>> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::other("Status DNS helper returned invalid addresses"))?;
    let mut addresses = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let address: SocketAddr = line
            .parse()
            .map_err(|_| Error::other("Status DNS helper returned invalid addresses"))?;
        if address.port() != expected_port || index >= MAX_DNS_ADDRESSES {
            return Err(Error::other("Status DNS helper returned invalid addresses"));
        }
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    if addresses.is_empty() {
        return Err(Error::other("Status DNS helper returned no addresses"));
    }
    Ok(addresses)
}

/// Forge-specific repository owner syntax rule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OwnerRule {
    /// Gitea/Forgejo owner: 1..=100 bytes, ASCII alphanumeric or `_.-`, no leading/trailing `-`.
    Gitea,
    /// GitHub owner: 1..=39 bytes, ASCII alphanumeric or `-`, no leading/trailing `-`.
    GitHub,
}

/// Validate `(owner, repository, context)` for one forge status binding.
pub fn admit_status_binding(
    prefix: &str,
    display_name: &str,
    owner_rule: OwnerRule,
    owner: &str,
    repository: &str,
    context: &str,
) -> PortResult<()> {
    let (max_owner_len, owner_chars_valid) = match owner_rule {
        OwnerRule::Gitea => (
            100_usize,
            owner
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte)),
        ),
        OwnerRule::GitHub => (
            39_usize,
            owner
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'),
        ),
    };
    let owner_valid = !owner.is_empty()
        && owner.len() <= max_owner_len
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && owner_chars_valid;
    let repo_valid = !repository.is_empty()
        && repository.len() <= 100
        && !matches!(repository, "." | "..")
        && repository
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte));
    if !owner_valid
        || !repo_valid
        || context.is_empty()
        || context.len() > 100
        || context.trim() != context
        || context
            .bytes()
            .any(|byte| !byte.is_ascii() || byte.is_ascii_control())
    {
        return Err(domain_err(
            &format!("{prefix}_status_config"),
            "status",
            &format!("{display_name} status binding is invalid"),
        ));
    }
    Ok(())
}

/// Validate exact lowercase hex Git commit revision (40 chars) and BLAKE3 run
/// identity (64 chars).
pub fn admit_status_identities(
    prefix: &str,
    revision: &str,
    run_identity: &ContentId,
) -> PortResult<()> {
    let is_lower_hex = |value: &str| {
        value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    if revision.len() != 40
        || !is_lower_hex(revision)
        || run_identity.as_str().len() != 64
        || !is_lower_hex(run_identity.as_str())
    {
        return Err(domain_err(
            &format!("{prefix}_status_identity"),
            "status",
            "Status requires exact canonical commit and run identities",
        ));
    }
    Ok(())
}

/// Canonical lowercase wire string for a [`StatusState`].
#[must_use]
pub const fn status_state_str(state: StatusState) -> &'static str {
    match state {
        StatusState::Pending => "pending",
        StatusState::Success => "success",
        StatusState::Failure => "failure",
        StatusState::Error => "error",
    }
}

/// Canonical Kiln status description string binding run identity and state.
#[must_use]
pub fn status_description(state: StatusState, run_identity: &ContentId) -> String {
    format!(
        "Kiln run {} state {}",
        run_identity.as_str(),
        status_state_str(state)
    )
}

/// Check that a returned commit status URL matches
/// `{repos_prefix}{owner}/{repository}/statuses/{revision}`.
#[must_use]
pub fn admits_commit_status_url(
    repos_prefix: &str,
    owner: &str,
    repository: &str,
    revision: &str,
    url: &str,
) -> bool {
    let Some(path) = url.strip_prefix(repos_prefix) else {
        return false;
    };
    let mut components = path.split('/');
    matches!(
        (
            components.next(),
            components.next(),
            components.next(),
            components.next(),
            components.next(),
        ),
        (
            Some(url_owner),
            Some(url_repo),
            Some("statuses"),
            Some(url_rev),
            None
        ) if url_owner.eq_ignore_ascii_case(owner)
            && url_repo.eq_ignore_ascii_case(repository)
            && url_rev == revision
    )
}

/// Length-delimited BLAKE3 hash over semantic status request fields.
pub fn hash_status_request_identity(fields: &[&str]) -> PortResult<ContentId> {
    let mut hash = blake3::Hasher::new();
    for field in fields {
        let len = u64::try_from(field.len()).unwrap_or(u64::MAX);
        hash.update(&len.to_be_bytes());
        hash.update(field.as_bytes());
    }
    ContentId::from_blake3_hex(hash.finalize().to_hex().to_string()).map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_and_identity_admission_enforces_forge_owner_rules() {
        assert!(
            admit_status_binding(
                "gitea",
                "Gitea",
                OwnerRule::Gitea,
                "org_1.a",
                "repo",
                "kiln/ci"
            )
            .is_ok()
        );
        assert!(
            admit_status_binding(
                "github",
                "GitHub",
                OwnerRule::GitHub,
                "org_1.a",
                "repo",
                "kiln/ci"
            )
            .is_err()
        );
        assert!(
            admit_status_binding(
                "github",
                "GitHub",
                OwnerRule::GitHub,
                "my-org",
                "repo.rs",
                "kiln/ci"
            )
            .is_ok()
        );
        assert!(
            admit_status_binding("gitea", "Gitea", OwnerRule::Gitea, "org", "..", "kiln/ci")
                .is_err()
        );
        assert!(
            admit_status_binding(
                "gitea",
                "Gitea",
                OwnerRule::Gitea,
                "org",
                "repo",
                " kiln/ci"
            )
            .is_err()
        );

        let rev = "0123456789abcdef0123456789abcdef01234567";
        let run = ContentId::from_blake3_hex("a".repeat(64)).unwrap_or_else(|_| unreachable!());
        assert!(admit_status_identities("gitea", rev, &run).is_ok());
        assert!(admit_status_identities("gitea", "ABCDEF", &run).is_err());
        assert_eq!(
            status_description(StatusState::Success, &run),
            format!("Kiln run {} state success", run.as_str())
        );
        assert!(admits_commit_status_url(
            "https://api.github.com/repos/",
            "Example",
            "Project",
            rev,
            &format!("https://api.github.com/repos/example/project/statuses/{rev}")
        ));
        assert!(!admits_commit_status_url(
            "https://api.github.com/repos/",
            "Example",
            "Project",
            rev,
            &format!("https://api.github.com/repos/other/project/statuses/{rev}")
        ));
        let digest = hash_status_request_identity(&["v1", "owner", "repo"])
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(digest.as_str().len(), 64);
    }

    #[test]
    fn dns_helper_parser_and_destination_guard_fail_closed() {
        let parsed = parse_dns_helper_output(b"127.0.0.1:443\n127.0.0.1:443\n[::1]:443\n", 443)
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(parsed.len(), 2);
        assert!(parse_dns_helper_output(b"127.0.0.1:80\n", 443).is_err());
        assert!(parse_dns_helper_output(b"", 443).is_err());

        let spec = BoundedDnsSpec {
            program: Path::new("/nonexistent"),
            args: &[],
            expected_destination: "api.github.com:443",
            expected_port: 443,
            timeout_ms: 100,
        };
        let denied = resolve_via_bounded_helper(&spec, "evil.example:443")
            .err()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(denied.kind(), ErrorKind::PermissionDenied);
    }
}
