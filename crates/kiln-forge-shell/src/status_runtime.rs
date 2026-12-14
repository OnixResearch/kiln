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
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};
use kiln_types::ContentId;
use serde::{Serialize, de::DeserializeOwned};

use crate::service_runtime::{Publication, StatusState};
use crate::{domain_err, infra_err};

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

/// Owned handle to a pinned leaf DNS helper process.
#[derive(Clone, Debug)]
pub struct BoundedDnsResolver {
    program: PathBuf,
    args: Vec<OsString>,
    destination: String,
    port: u16,
    timeout_ms: u64,
}

impl BoundedDnsResolver {
    /// Construct a resolver directly (for test fixtures or custom helper paths).
    #[must_use]
    pub fn new(
        program: PathBuf,
        args: Vec<OsString>,
        destination: String,
        port: u16,
        timeout_ms: u64,
    ) -> Self {
        Self {
            program,
            args,
            destination,
            port,
            timeout_ms,
        }
    }

    /// Construct a resolver re-running the current executable with `args`.
    pub fn current_executable(
        prefix: &str,
        args: Vec<OsString>,
        destination: String,
        port: u16,
        timeout_ms: u64,
    ) -> PortResult<Self> {
        let program = std::env::current_exe().map_err(|_| {
            infra_err(
                &format!("{prefix}_status_dns_executable"),
                "Status DNS helper executable cannot be identified",
            )
        })?;
        Ok(Self::new(program, args, destination, port, timeout_ms))
    }

    /// Resolve `netloc` through the bounded helper process.
    pub fn resolve(&self, netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
        resolve_via_bounded_helper(
            &BoundedDnsSpec {
                program: &self.program,
                args: &self.args,
                expected_destination: &self.destination,
                expected_port: self.port,
                timeout_ms: self.timeout_ms,
            },
            netloc,
        )
    }
}

/// Return whether any error in `error`'s causal chain is an I/O timeout or `WouldBlock`.
#[must_use]
pub fn error_chain_timeout(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut next = Some(error);
    while let Some(current) = next {
        if current.downcast_ref::<std::io::Error>().is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            )
        }) {
            return true;
        }
        next = current.source();
    }
    false
}

/// Compile-time forge schema driving shared status admission, identity hashing,
/// and publish payload/response handling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StatusForgeSchema {
    pub prefix: &'static str,
    pub display_name: &'static str,
    pub owner_rule: OwnerRule,
    pub identity_domain: &'static str,
}

#[derive(Serialize)]
struct WireStatusRequest<'a> {
    state: StatusState,
    context: &'a str,
    description: &'a str,
}

/// Semantic fields for one commit status publication request.
#[derive(Clone, Copy, Debug)]
pub struct StatusPublishTarget<'a> {
    pub owner: &'a str,
    pub repository: &'a str,
    pub revision: &'a str,
    pub context: &'a str,
    pub state: StatusState,
    pub run_identity: &'a ContentId,
}

impl StatusForgeSchema {
    /// Validate `(owner, repository, context)` under this forge's owner rule.
    pub fn admit_binding(&self, owner: &str, repository: &str, context: &str) -> PortResult<()> {
        admit_status_binding(
            self.prefix,
            self.display_name,
            self.owner_rule,
            owner,
            repository,
            context,
        )
    }

    /// Validate commit revision and run identity for this forge.
    pub fn admit_identities(&self, revision: &str, run_identity: &ContentId) -> PortResult<()> {
        admit_status_identities(self.prefix, revision, run_identity)
    }

    /// Validate that `token_bytes` contain only visible ASCII header material.
    pub fn admit_header_token(&self, token_bytes: &[u8]) -> PortResult<()> {
        if !token_bytes.iter().all(|byte| (b'!'..=b'~').contains(byte)) {
            return Err(domain_err(
                &format!("{}_status_token", self.prefix),
                "secret",
                &format!("{} token is not valid header material", self.display_name),
            ));
        }
        Ok(())
    }

    /// Admit binding + identities and compute the length-delimited status
    /// request identity with forge-specific prefix fields (such as API origin
    /// or version).
    pub fn request_identity(
        &self,
        prefix_fields: &[&str],
        target: &StatusPublishTarget<'_>,
    ) -> PortResult<ContentId> {
        self.admit_binding(target.owner, target.repository, target.context)?;
        self.admit_identities(target.revision, target.run_identity)?;
        let mut fields = Vec::with_capacity(prefix_fields.len().saturating_add(7));
        fields.push(self.identity_domain);
        fields.extend_from_slice(prefix_fields);
        fields.push(target.owner);
        fields.push(target.repository);
        fields.push(target.revision);
        fields.push(target.context);
        fields.push(target.run_identity.as_str());
        fields.push(status_state_str(target.state));
        hash_status_request_identity(&fields)
    }

    /// Encode a single commit status write, send it via `send_post`, decode the
    /// forge-specific wire response, and verify exact semantic agreement.
    pub fn publish_via<R, S, V>(
        &self,
        target: &StatusPublishTarget<'_>,
        request_identity: ContentId,
        send_post: S,
        verify_remote: V,
    ) -> PortResult<Publication>
    where
        R: DeserializeOwned,
        S: FnOnce(&str, &[u8]) -> PortResult<Vec<u8>>,
        V: FnOnce(&R, &str) -> Option<u64>,
    {
        let path = format!(
            "/repos/{}/{}/statuses/{}",
            target.owner, target.repository, target.revision
        );
        let description = status_description(target.state, target.run_identity);
        let body = serde_json::to_vec(&WireStatusRequest {
            state: target.state,
            context: target.context,
            description: &description,
        })
        .map_err(|_| {
            infra_err(
                &format!("{}_status_encode", self.prefix),
                "Status request could not be encoded",
            )
        })?;
        let response_bytes = send_post(&path, &body)?;
        let remote: R = serde_json::from_slice(&response_bytes).map_err(|_| {
            PortFailure::Unknown(InfrastructureFailure {
                code: format!("{}_status_malformed_unknown", self.prefix),
                message: "Status write response was malformed; reconciliation is required".into(),
            })
        })?;
        let Some(status_id) = verify_remote(&remote, &description) else {
            return Err(PortFailure::Unknown(InfrastructureFailure {
                code: format!("{}_status_mismatch_unknown", self.prefix),
                message: "Status write response did not match its plan; reconciliation is required"
                    .into(),
            }));
        };
        Ok(Publication {
            status_id,
            request_identity,
        })
    }
}

/// Parse a bare loopback HTTP fixture endpoint (`http://127.0.0.1:<port>` or
/// `http://[::1]:<port>`), failing closed on any non-loopback host, zero port,
/// scheme mismatch, or path suffix.
pub fn parse_loopback_fixture_origin(prefix: &str, endpoint: &str) -> PortResult<(String, u16)> {
    let code = format!("{prefix}_fixture_endpoint");
    let authority = endpoint.strip_prefix("http://").ok_or_else(|| {
        domain_err(
            &code,
            "status",
            "Fixture endpoint must be a loopback HTTP origin",
        )
    })?;
    let (host, port) = authority.rsplit_once(':').ok_or_else(|| {
        domain_err(
            &code,
            "status",
            "Fixture endpoint must declare a loopback port",
        )
    })?;
    let port_number = port
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| {
            domain_err(
                &code,
                "status",
                "Fixture endpoint must declare a loopback port",
            )
        })?;
    if !matches!(host, "127.0.0.1" | "[::1]") {
        return Err(domain_err(
            &code,
            "status",
            "Fixture endpoint must be a loopback HTTP origin",
        ));
    }
    Ok((format!("{host}:{port_number}"), port_number))
}

/// Build a hardened `ureq::Agent` (no redirects, no env proxies, no idle
/// connection reuse, explicit connect/total timeouts, optional bounded DNS
/// resolver) inside a forge adapter crate without coupling `kiln-forge-shell`
/// to `ureq`.
#[macro_export]
macro_rules! build_bounded_ureq_agent {
    (
        https: $https:expr,
        timeout_ms: $timeout_ms:expr,
        resolver: $resolver:expr $(,)?
    ) => {{
        let timeout = ::std::time::Duration::from_millis($timeout_ms);
        let mut builder = ::ureq::AgentBuilder::new()
            .https_only($https)
            .redirects(0)
            .try_proxy_from_env(false)
            .max_idle_connections(0)
            .timeout(timeout)
            .timeout_connect(timeout);
        if let Some(resolver) = $resolver {
            builder = builder.resolver(move |netloc: &str| resolver.resolve(netloc));
        }
        builder.build()
    }};
}

/// Borrow a [`StatusPublishTarget`] view from any forge `StatusPlan` carrying
/// `owner`, `repository`, `revision`, `context`, `state`, and `run_identity`.
#[macro_export]
macro_rules! status_publish_target {
    ($plan:expr) => {
        $crate::status_runtime::StatusPublishTarget {
            owner: &$plan.owner,
            repository: &$plan.repository,
            revision: &$plan.revision,
            context: &$plan.context,
            state: $plan.state,
            run_identity: &$plan.run_identity,
        }
    };
}

/// Execute one single-POST commit status write through `STATUS_SCHEMA.publish_via`
/// on a `ureq`-backed status client (`admit`, `request`, `response`, `body`).
#[macro_export]
macro_rules! publish_ureq_status {
    ($client:expr, $schema:expr, $plan:expr, $request_identity:path, $remote:ty) => {{
        $client.admit($plan)?;
        let identity = $request_identity($plan)?;
        let target = $crate::status_publish_target!($plan);
        $schema.publish_via::<$remote, _, _>(
            &target,
            identity,
            |path, body| {
                let response = $client.response(
                    $client
                        .request("POST", path)?
                        .set("Content-Type", "application/json")
                        .send_bytes(body),
                    true,
                    201,
                )?;
                $client.body(response, true)
            },
            |remote, description| remote.exact($plan, description).then_some(remote.id),
        )
    }};
}

/// Define a forge adapter's `pub fn plan_status(...)` function backed by its
/// `admit_status_config` and `STATUS_SCHEMA`.
#[macro_export]
macro_rules! define_forge_plan_status {
    ($schema:expr $(, extra_field: $extra:ident)* $(,)?) => {
        pub fn plan_status(
            config: &StatusConfig,
            revision: &str,
            run_identity: kiln_types::ContentId,
            state: StatusState,
        ) -> kiln_provider_api::PortResult<StatusPlan> {
            admit_status_config(config)?;
            $schema.admit_identities(revision, &run_identity)?;
            Ok(StatusPlan {
                $($extra: config.$extra.clone(),)*
                owner: config.owner.clone(),
                repository: config.repository.clone(),
                context: config.context.clone(),
                revision: revision.into(),
                run_identity,
                state,
            })
        }
    };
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
