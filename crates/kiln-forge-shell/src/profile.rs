//! Shared forge service profile constants, bounded JSON profile loading, and
//! common profile scalar/bound admission helpers.

use std::io::Read;
use std::net::SocketAddr;
use std::path::Path;

use kiln_codec::encode_and_identify;
use kiln_provider_api::{PortFailure, PortResult};
use kiln_types::{ContentId, ExternalRef};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{domain_err, infra_err};

/// Largest admitted forge profile file in bytes (`1 MiB`).
pub const MAXIMUM_PROFILE_BYTES: usize = 1_048_576;
const MAXIMUM_PROFILE_READ_BYTES: u64 = 1_048_577;
/// Largest admitted HTTP header budget in bytes (`64 KiB`).
pub const MAXIMUM_HEADER_BYTES: usize = 65_536;
/// Largest admitted HTTP body budget in bytes (`32 MiB`).
pub const MAXIMUM_BODY_BYTES: usize = 33_554_432;
/// Maximum combined HTTP read/write/SQLite-busy acknowledgement latency in milliseconds.
pub const MAXIMUM_ACKNOWLEDGEMENT_MS: u64 = 9_000;
/// SQLite busy timeout shared across forge replay and outbox stores in milliseconds.
pub const DATABASE_BUSY_TIMEOUT_MS: u64 = 500;
/// Maximum concurrent HTTP connections for standalone forge webhook servers.
pub const MAXIMUM_HTTP_CONNECTIONS: usize = 64;

/// Static schema identity and required non-claims for one forge adapter profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProfileSchema {
    pub prefix: &'static str,
    pub display_name: &'static str,
    pub profile_schema: &'static str,
    pub required_non_claims: [&'static str; 6],
}

impl ProfileSchema {
    /// Build the transport-profile validation domain error for this forge.
    #[must_use]
    pub fn transport_profile_error(&self) -> PortFailure {
        domain_err(
            &format!("{}_transport_profile", self.prefix),
            &format!("{}.workflow", self.prefix),
            &format!(
                "{} workflow transport profile is invalid",
                self.display_name
            ),
        )
    }
}

/// Construct a compile-time [`ProfileSchema`] for a forge prefix and display name.
#[macro_export]
macro_rules! profile_schema {
    (
        prefix: $prefix:literal,
        display_name: $display:literal,
        profile_schema: $schema:expr,
        required_non_claims: $non_claims:expr $(,)?
    ) => {
        $crate::profile::ProfileSchema {
            prefix: $prefix,
            display_name: $display,
            profile_schema: $schema,
            required_non_claims: $non_claims,
        }
    };
}

/// Borrowed view of the common scalar/path/bound fields present on every forge
/// service configuration.
#[derive(Clone, Copy, Debug)]
pub struct CommonProfileFields<'a> {
    pub schema: &'a str,
    pub event_owner: &'a str,
    pub event_repository: &'a str,
    pub status_owner: &'a str,
    pub status_repository: &'a str,
    pub listen_address: SocketAddr,
    pub webhook_path: &'a str,
    pub replay_database_path: &'a Path,
    pub workflow_socket_path: &'a Path,
    pub maximum_run_records: usize,
    pub maximum_delivery_records: usize,
    pub maximum_record_bytes: usize,
    pub maximum_body_bytes: usize,
    pub maximum_header_bytes: usize,
    pub read_timeout_ms: u64,
    pub write_timeout_ms: u64,
    pub maximum_connections: usize,
    pub worker_poll_interval_ms: u64,
    pub maximum_workflow_polls: usize,
    pub maximum_active_runs: usize,
    pub workflow_pause: bool,
    pub workflow_resume: bool,
    pub non_claims: &'a [String],
}

/// Reject any non-deny untrusted pull request policy for standalone forge CI.
pub fn admit_deny_untrusted(schema: &ProfileSchema, is_deny: bool) -> PortResult<()> {
    if !is_deny {
        return Err(domain_err(
            &format!("{}_untrusted_approval_unsupported", schema.prefix),
            "event_policy.untrusted_pull_requests",
            &format!(
                "standalone {} CI admits only the deny untrusted pull request policy",
                schema.display_name
            ),
        ));
    }
    Ok(())
}

/// Validate all common forge profile scalars, bounds, non-claims, and canonical
/// `(profile_identity, pipeline_identity)` encodings.
pub fn admit_common_profile<C: Serialize, W: Serialize>(
    schema: &ProfileSchema,
    fields: &CommonProfileFields<'_>,
    extra_rejected: bool,
    config: &C,
    workflow: &W,
) -> PortResult<(ContentId, ContentId)> {
    let p = schema.prefix;
    let d = schema.display_name;
    let repository =
        format!("{}/{}", fields.event_owner, fields.event_repository).to_ascii_lowercase();
    ExternalRef::new(p, "repository", &repository)?;
    let acknowledgement_ms = fields
        .read_timeout_ms
        .checked_add(fields.write_timeout_ms)
        .and_then(|value| value.checked_add(DATABASE_BUSY_TIMEOUT_MS));
    if fields.schema != schema.profile_schema
        || !fields.listen_address.ip().is_loopback()
        || fields.listen_address.port() == 0
        || !fields.webhook_path.starts_with('/')
        || fields.webhook_path.len() < 2
        || fields.webhook_path.len() > MAXIMUM_HEADER_BYTES
        || fields.webhook_path.bytes().any(|byte| {
            byte.is_ascii_control() || byte.is_ascii_whitespace() || matches!(byte, b'?' | b'#')
        })
        || !fields.replay_database_path.is_absolute()
        || !fields.workflow_socket_path.is_absolute()
        || fields.maximum_run_records == 0
        || fields.maximum_delivery_records < fields.maximum_run_records
        || fields.maximum_record_bytes == 0
        || fields.maximum_body_bytes == 0
        || fields.maximum_body_bytes > MAXIMUM_BODY_BYTES
        || fields.maximum_header_bytes == 0
        || fields.maximum_header_bytes > MAXIMUM_HEADER_BYTES
        || fields.read_timeout_ms == 0
        || fields.write_timeout_ms == 0
        || acknowledgement_ms.is_none_or(|value| value > MAXIMUM_ACKNOWLEDGEMENT_MS)
        || fields.maximum_connections == 0
        || fields.maximum_connections > MAXIMUM_HTTP_CONNECTIONS
        || fields.worker_poll_interval_ms == 0
        || fields.maximum_workflow_polls == 0
        || fields.maximum_active_runs == 0
        || fields.maximum_active_runs > fields.maximum_run_records
        || fields.workflow_pause
        || fields.workflow_resume
        || !fields.status_owner.eq_ignore_ascii_case(fields.event_owner)
        || !fields
            .status_repository
            .eq_ignore_ascii_case(fields.event_repository)
        || fields.non_claims != schema.required_non_claims
        || extra_rejected
    {
        return Err(domain_err(
            &format!("{p}_profile"),
            &format!("{p}.profile"),
            &format!("{d} profile has an unsupported schema, authority, path, bound or policy"),
        ));
    }
    for bound in [
        fields.maximum_run_records,
        fields.maximum_delivery_records,
        fields.maximum_record_bytes,
        fields.maximum_workflow_polls,
        fields.maximum_connections,
    ] {
        i64::try_from(bound).map_err(|_| {
            domain_err(
                &format!("{p}_profile_bound"),
                &format!("{p}.profile"),
                &format!("{d} bound does not fit durable storage counters"),
            )
        })?;
    }
    let (_, identity) = encode_and_identify(config, MAXIMUM_PROFILE_BYTES).map_err(|_| {
        domain_err(
            &format!("{p}_profile_identity"),
            &format!("{p}.profile"),
            &format!("{d} profile exceeds its canonical identity bound"),
        )
    })?;
    let (_, pipeline_identity) =
        encode_and_identify(&(schema.profile_schema, workflow), MAXIMUM_PROFILE_BYTES).map_err(
            |_| {
                domain_err(
                    &format!("{p}_pipeline_identity"),
                    &format!("{p}.workflow"),
                    &format!("{d} workflow exceeds its canonical identity bound"),
                )
            },
        )?;
    Ok((identity, pipeline_identity))
}

/// Read and deserialize a bounded JSON forge profile file from disk.
pub fn load_bounded_json_profile<T: DeserializeOwned>(
    schema: &ProfileSchema,
    path: &Path,
) -> PortResult<T> {
    let p = schema.prefix;
    let d = schema.display_name;
    let file = std::fs::File::open(path).map_err(|_| {
        infra_err(
            &format!("{p}_profile_open"),
            &format!("{d} profile could not be opened"),
        )
    })?;
    let mut bytes = Vec::new();
    file.take(MAXIMUM_PROFILE_READ_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|_| {
            infra_err(
                &format!("{p}_profile_read"),
                &format!("{d} profile could not be read"),
            )
        })?;
    if bytes.len() > MAXIMUM_PROFILE_BYTES {
        return Err(domain_err(
            &format!("{p}_profile_bound"),
            &format!("{p}.profile"),
            &format!("{d} profile exceeds its byte bound"),
        ));
    }
    serde_json::from_slice(&bytes).map_err(|_| {
        domain_err(
            &format!("{p}_profile_json"),
            &format!("{p}.profile"),
            &format!("{d} profile JSON is invalid"),
        )
    })
}
