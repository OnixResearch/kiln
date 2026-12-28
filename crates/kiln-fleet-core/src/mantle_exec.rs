//! Pure `#![no_std]` Mantle execution, blast-radius, cached-test, and direct-LAN remote routing planners.
//!
//! Zero IO, zero `std` (`alloc` only). Every decision is deterministic over recorded host facts,
//! query outputs, and direct-LAN builder inventory:
//! - [`plan_attempt_mantle_env`] computes worker attempt env vars (`KILN_MANTLE_RUST_CACHE_SOCKET`,
//!   `RUSTC_WRAPPER`, `KILN_MANTLE_STATE`, `ONIX_MANTLE_STATE_DIR`, `MANTLE_CAS_PEERS`,
//!   `KILN_MANTLE_STORE_PREFIX`), explicitly omitting `RUSTC_WRAPPER` (fail-open to direct `rustc`)
//!   whenever the host socket or wrapper binary is absent, while rejecting unsafe/relative/`..` paths.
//! - [`plan_query_blast_radius`] deterministically narrows targets from `mantle query rdeps(...)`
//!   or falls back honestly to [`BlastRadiusMode::FullWorkspaceFallback`] with explicit non-claim
//!   [`NON_CLAIM_QUERY_UNAVAILABLE_FALLBACK`].
//! - [`plan_test_cached`] & [`extract_flake_replay_record`] plan deterministic `mantle test-cached`
//!   invocations and validate/index `mantle.flake-replay.v1` bundles for Aspen/cockpit ingestion.
//! - [`plan_remote_arch_route`] performs architecture-aware (`x86_64-linux` / `aarch64-linux`)
//!   routing over direct-LAN RFC1918 Iroh QUIC endpoints only, strictly rejecting Tailscale CGNAT
//!   (`100.64.0.0/10`) and unspecified (`0.0.0.0`) addresses.

#![forbid(unsafe_code)]

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Reverse;
use core::fmt;
use core::net::Ipv4Addr;

use crate::iroh_peer::IrohEndpointId;
use crate::speculative_build::TargetArch;
use crate::support::{bounded_line, bounded_token};

/// Canonical Preserves packed v2 identity scheme bound to Kamacite domain types.
pub const KAMACITE_PRESERVES_IDENTITY_SCHEME_V2: &str = "kamacite-preserves-packed-canonical-v2";

/// Environment variable pointing to the local `mantle-rust-cache` Unix socket.
pub const ENV_KILN_MANTLE_RUST_CACHE_SOCKET: &str = "KILN_MANTLE_RUST_CACHE_SOCKET";
/// Environment variable selecting Cargo's rustc wrapper binary.
pub const ENV_RUSTC_WRAPPER: &str = "RUSTC_WRAPPER";
/// Kiln-namespaced unified Mantle state directory environment variable.
pub const ENV_KILN_MANTLE_STATE: &str = "KILN_MANTLE_STATE";
/// Onix-namespaced unified Mantle state directory environment variable.
pub const ENV_ONIX_MANTLE_STATE_DIR: &str = "ONIX_MANTLE_STATE_DIR";
/// Environment variable pointing to the Mantle CAS peers file.
pub const ENV_MANTLE_CAS_PEERS: &str = "MANTLE_CAS_PEERS";
/// Environment variable selecting the logical Mantle store prefix.
pub const ENV_KILN_MANTLE_STORE_PREFIX: &str = "KILN_MANTLE_STORE_PREFIX";

/// Default host Unix socket path for `mantle-rust-cache`.
pub const DEFAULT_MANTLE_RUST_CACHE_SOCKET: &str = "/run/mantle-rust-cache/daemon.sock";
/// Default binary name invoked for `mantle test-cached`.
pub const DEFAULT_MANTLE_BIN: &str = "mantle";
/// Default UDP port for direct-LAN Iroh QUIC Mantle builders when omitted from URI.
pub const DEFAULT_MANTLE_REMOTE_IROH_PORT: u16 = 7781;

/// Canonical schema string for Mantle flake-replay metadata bundles.
pub const FLAKE_REPLAY_SCHEMA_V1: &str = "mantle.flake-replay.v1";
/// Explicit honest non-claim emitted whenever `mantle query rdeps(...)` cannot narrow targets.
pub const NON_CLAIM_QUERY_UNAVAILABLE_FALLBACK: &str =
    "mantle-query-unavailable-full-workspace-fallback";

/// Maximum UTF-8 byte length accepted for filesystem paths in Mantle planning inputs.
pub const MAX_MANTLE_PATH_BYTES: usize = 512;
/// Maximum UTF-8 byte length accepted for target/machine tokens.
pub const MAX_MANTLE_TOKEN_BYTES: usize = 256;
/// Maximum UTF-8 byte length accepted for an Iroh peer URI.
pub const MAX_DIRECT_LAN_URI_BYTES: usize = 256;
/// Maximum number of changed paths or rdeps targets accepted in one blast-radius plan.
pub const MAX_BLAST_RADIUS_ITEMS: usize = 4_096;
/// Maximum number of deterministic test shards accepted by [`plan_test_cached`].
pub const MAX_TEST_SHARDS: u16 = 256;
/// Maximum number of flake retries accepted by [`plan_test_cached`].
pub const MAX_FLAKE_RETRIES: u8 = 10;
/// Maximum UTF-8 byte length for a flake-replay failure summary line.
pub const MAX_FAILURE_SUMMARY_BYTES: usize = 256;

const fn default_one_u16() -> u16 {
    1
}

const fn default_one_u8() -> u8 {
    1
}

/// Fail-closed validation or routing error emitted by `mantle_exec` planners.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MantleExecError {
    /// A filesystem path was empty, relative, root-only, contained `..`/`.`/control/whitespace, or exceeded bounds.
    UnsafePath { field: String, reason: String },
    /// A token (target, machine name, binary name, or digest) failed bounded syntax validation.
    InvalidToken { field: String, reason: String },
    /// An input collection exceeded its explicit upper bound.
    CollectionTooLarge {
        field: String,
        limit: usize,
        found: usize,
    },
    /// Shard count/index or flake retry count violated configured bounds.
    InvalidTestConfig { field: String, reason: String },
    /// `mantle.flake-replay.v1` payload was malformed JSON or violated schema invariants.
    InvalidFlakeReplay { reason: String },
    /// Duplicate builder machine label in candidate inventory.
    DuplicateBuilder { machine: String },
    /// Tailscale CGNAT (`100.64.0.0/10`) endpoint strictly rejected for direct-LAN Mantle remote offload.
    TailscaleCgnatDisallowed { machine: String, ip: String },
    /// Unspecified (`0.0.0.0`) endpoint strictly rejected for direct-LAN Mantle remote offload.
    UnspecifiedEndpoint { machine: String },
    /// Direct-LAN Iroh QUIC URI was malformed, non-RFC1918, used a hostname, invalid port, or weak/bad Ed25519 key.
    InvalidDirectLanEndpoint { machine: String, reason: String },
    /// No healthy, unpaused, non-saturated direct-LAN builder exists for `target_arch`.
    NoEligibleBuilder {
        arch: TargetArch,
        rejected_candidates: Vec<RejectedRemoteBuilder>,
    },
}

impl fmt::Display for MantleExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsafePath { field, reason } => {
                write!(f, "unsafe path for `{field}`: {reason}")
            }
            Self::InvalidToken { field, reason } => {
                write!(f, "invalid token for `{field}`: {reason}")
            }
            Self::CollectionTooLarge {
                field,
                limit,
                found,
            } => write!(f, "`{field}` exceeds limit {limit} (found {found})"),
            Self::InvalidTestConfig { field, reason } => {
                write!(f, "invalid test config `{field}`: {reason}")
            }
            Self::InvalidFlakeReplay { reason } => {
                write!(f, "invalid {FLAKE_REPLAY_SCHEMA_V1} payload: {reason}")
            }
            Self::DuplicateBuilder { machine } => {
                write!(f, "duplicate remote builder machine `{machine}`")
            }
            Self::TailscaleCgnatDisallowed { machine, ip } => write!(
                f,
                "remote builder `{machine}` uses disallowed Tailscale CGNAT IP `{ip}` (100.64.0.0/10 forbidden; direct-LAN Iroh QUIC only)"
            ),
            Self::UnspecifiedEndpoint { machine } => write!(
                f,
                "remote builder `{machine}` uses disallowed unspecified IP `0.0.0.0`"
            ),
            Self::InvalidDirectLanEndpoint { machine, reason } => write!(
                f,
                "remote builder `{machine}` has invalid direct-LAN Iroh endpoint: {reason}"
            ),
            Self::NoEligibleBuilder {
                arch,
                rejected_candidates,
            } => write!(
                f,
                "no eligible direct-LAN builder available for `{arch}` ({} candidates rejected)",
                rejected_candidates.len()
            ),
        }
    }
}

impl core::error::Error for MantleExecError {}

// ---------------------------------------------------------------------------
// 1. Attempt Mantle environment planner (fail-open RUSTC_WRAPPER)
// ---------------------------------------------------------------------------

/// Observed host facts supplied by the imperative shell to [`plan_attempt_mantle_env`].
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleHostFacts {
    /// Whether the host `mantle-rust-cache` Unix socket is live and reachable.
    #[serde(default = "crate::support::false_flag")]
    pub rust_cache_socket_present: bool,
    /// Optional explicit absolute Unix socket path for `mantle-rust-cache`.
    /// Defaults to [`DEFAULT_MANTLE_RUST_CACHE_SOCKET`] when omitted and socket is present.
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub rust_cache_socket_path: Option<String>,
    /// Optional absolute path to `mantle-rustc-wrapper`.
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub rustc_wrapper_path: Option<String>,
    /// Optional absolute path to unified Mantle state dir (exported to both
    /// `KILN_MANTLE_STATE` and `ONIX_MANTLE_STATE_DIR`).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub state_dir: Option<String>,
    /// Optional absolute path to `mantle-cas-peers.json` (exported as `MANTLE_CAS_PEERS`).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub cas_peers_path: Option<String>,
    /// Optional absolute logical Mantle store prefix (exported as `KILN_MANTLE_STORE_PREFIX`).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub store_prefix: Option<String>,
}

/// Deterministic worker attempt environment computed from [`MantleHostFacts`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleRustCacheEnv {
    /// Deterministic lexicographically-ordered env-var map ready for worker injection.
    pub env: BTreeMap<String, String>,
    /// True iff `mantle-rust-cache` socket is live and a valid `RUSTC_WRAPPER` is wired.
    pub rust_cache_enabled: bool,
    /// Explicit fail-open explanation whenever `RUSTC_WRAPPER` is intentionally omitted.
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub fail_open_reason: Option<String>,
}

impl MantleRustCacheEnv {
    /// Configured `RUSTC_WRAPPER` path, if enabled.
    #[must_use]
    pub fn rustc_wrapper(&self) -> Option<&str> {
        self.env.get(ENV_RUSTC_WRAPPER).map(String::as_str)
    }

    /// Configured `KILN_MANTLE_RUST_CACHE_SOCKET` path, if enabled.
    #[must_use]
    pub fn rust_cache_socket(&self) -> Option<&str> {
        self.env
            .get(ENV_KILN_MANTLE_RUST_CACHE_SOCKET)
            .map(String::as_str)
    }

    /// Unified `ONIX_MANTLE_STATE_DIR` / `KILN_MANTLE_STATE` path, if configured.
    #[must_use]
    pub fn state_dir(&self) -> Option<&str> {
        self.env.get(ENV_ONIX_MANTLE_STATE_DIR).map(String::as_str)
    }

    /// Configured `MANTLE_CAS_PEERS` path, if configured.
    #[must_use]
    pub fn cas_peers_path(&self) -> Option<&str> {
        self.env.get(ENV_MANTLE_CAS_PEERS).map(String::as_str)
    }

    /// Deterministic `(key, value)` slice view of all planned Mantle env vars.
    #[must_use]
    pub fn env_entries(&self) -> Vec<(&str, &str)> {
        self.env
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect()
    }
}

/// Compute the deterministic Mantle attempt environment from observed [`MantleHostFacts`].
///
/// - Strictly validates every provided path against relative paths, `..`/`.` traversal,
///   filesystem root `/`, control characters, whitespace, backslashes, and length bounds.
/// - Enables `RUSTC_WRAPPER` + `KILN_MANTLE_RUST_CACHE_SOCKET` only when both
///   `rust_cache_socket_present` is `true` and `rustc_wrapper_path` is `Some(...)`.
/// - Explicitly omits `RUSTC_WRAPPER` (fail-open to direct `rustc`) when either is absent.
/// - Synchronizes `KILN_MANTLE_STATE` and `ONIX_MANTLE_STATE_DIR` whenever `state_dir` is set.
///
/// # Errors
/// Returns [`MantleExecError::UnsafePath`] if any supplied path fails validation.
pub fn plan_attempt_mantle_env(
    facts: &MantleHostFacts,
) -> Result<MantleRustCacheEnv, MantleExecError> {
    let validated_socket = facts
        .rust_cache_socket_path
        .as_deref()
        .map(|raw| validate_safe_absolute_path("rust_cache_socket_path", raw))
        .transpose()?;
    let validated_wrapper = facts
        .rustc_wrapper_path
        .as_deref()
        .map(|raw| validate_safe_absolute_path("rustc_wrapper_path", raw))
        .transpose()?;
    let validated_state_dir = facts
        .state_dir
        .as_deref()
        .map(|raw| validate_safe_absolute_path("state_dir", raw))
        .transpose()?;
    let validated_cas_peers = facts
        .cas_peers_path
        .as_deref()
        .map(|raw| validate_safe_absolute_path("cas_peers_path", raw))
        .transpose()?;
    let validated_store_prefix = facts
        .store_prefix
        .as_deref()
        .map(|raw| validate_safe_absolute_path("store_prefix", raw))
        .transpose()?;

    let mut env = BTreeMap::new();
    let (rust_cache_enabled, fail_open_reason) = match (
        facts.rust_cache_socket_present,
        validated_wrapper,
    ) {
        (true, Some(wrapper)) => {
            let socket =
                validated_socket.unwrap_or_else(|| String::from(DEFAULT_MANTLE_RUST_CACHE_SOCKET));
            env.insert(String::from(ENV_KILN_MANTLE_RUST_CACHE_SOCKET), socket);
            env.insert(String::from(ENV_RUSTC_WRAPPER), wrapper);
            (true, None)
        }
        (false, None) => (
            false,
            Some(String::from(
                "mantle-rust-cache socket and rustc_wrapper_path absent; failing open to direct rustc",
            )),
        ),
        (false, Some(_)) => (
            false,
            Some(String::from(
                "mantle-rust-cache socket absent; failing open to direct rustc",
            )),
        ),
        (true, None) => (
            false,
            Some(String::from(
                "rustc_wrapper_path absent; failing open to direct rustc",
            )),
        ),
    };

    if let Some(state_dir) = validated_state_dir {
        env.insert(String::from(ENV_KILN_MANTLE_STATE), state_dir.clone());
        env.insert(String::from(ENV_ONIX_MANTLE_STATE_DIR), state_dir);
    }
    if let Some(cas_peers) = validated_cas_peers {
        env.insert(String::from(ENV_MANTLE_CAS_PEERS), cas_peers);
    }
    if let Some(store_prefix) = validated_store_prefix {
        env.insert(String::from(ENV_KILN_MANTLE_STORE_PREFIX), store_prefix);
    }

    Ok(MantleRustCacheEnv {
        env,
        rust_cache_enabled,
        fail_open_reason,
    })
}

// ---------------------------------------------------------------------------
// 2. Blast-radius planner (mantle query rdeps(...) with honest fallback)
// ---------------------------------------------------------------------------

/// Input to [`plan_query_blast_radius`].
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlastRadiusInput {
    /// Repository-relative paths modified by the candidate change.
    #[serde(default = "crate::support::vec")]
    pub changed_paths: Vec<String>,
    /// Optional target list returned by `mantle query rdeps(...)`.
    /// `None` means the query was unavailable; `Some([])` means no reverse dependents were returned.
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub rdeps_targets: Option<Vec<String>>,
}

/// Resolution mode of a [`BlastRadiusPlan`].
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum BlastRadiusMode {
    /// Narrowed deterministically from non-empty `mantle query rdeps(...)` results.
    NarrowedByRdeps,
    /// Query data was unavailable/empty (or changed paths empty); honest full-workspace fallback.
    FullWorkspaceFallback,
}

/// Deterministic test blast-radius selection with explicit non-claims.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlastRadiusPlan {
    pub mode: BlastRadiusMode,
    /// Deduplicated, lexicographically sorted repo-relative changed paths.
    pub changed_paths: Vec<String>,
    /// Deduplicated, lexicographically sorted narrowed targets (empty on fallback).
    pub selected_targets: Vec<String>,
    /// True iff full workspace verification must run instead of narrowed targets.
    pub full_workspace_required: bool,
    /// Explicit honest non-claims describing any fallback or unverified narrowing.
    #[serde(default = "crate::support::vec")]
    pub non_claims: Vec<String>,
}

/// Narrow verification targets from `mantle query rdeps(...)` or fall back honestly to the full
/// workspace with [`NON_CLAIM_QUERY_UNAVAILABLE_FALLBACK`].
///
/// # Errors
/// Returns [`MantleExecError`] when paths, targets, or list lengths fail validation.
pub fn plan_query_blast_radius(
    input: &BlastRadiusInput,
) -> Result<BlastRadiusPlan, MantleExecError> {
    if input.changed_paths.len() > MAX_BLAST_RADIUS_ITEMS {
        return Err(MantleExecError::CollectionTooLarge {
            field: String::from("changed_paths"),
            limit: MAX_BLAST_RADIUS_ITEMS,
            found: input.changed_paths.len(),
        });
    }
    let mut normalized_paths = BTreeSet::new();
    for raw_path in &input.changed_paths {
        let clean = validate_safe_repo_relative_path("changed_paths", raw_path)?;
        normalized_paths.insert(clean);
    }

    let normalized_targets = match &input.rdeps_targets {
        Some(targets) => {
            if targets.len() > MAX_BLAST_RADIUS_ITEMS {
                return Err(MantleExecError::CollectionTooLarge {
                    field: String::from("rdeps_targets"),
                    limit: MAX_BLAST_RADIUS_ITEMS,
                    found: targets.len(),
                });
            }
            let mut set = BTreeSet::new();
            for raw_target in targets {
                let clean = validate_mantle_target("rdeps_targets", raw_target)?;
                set.insert(clean);
            }
            Some(set)
        }
        None => None,
    };

    let changed_paths: Vec<String> = normalized_paths.into_iter().collect();

    if !changed_paths.is_empty()
        && let Some(target_set) = normalized_targets
        && !target_set.is_empty()
    {
        return Ok(BlastRadiusPlan {
            mode: BlastRadiusMode::NarrowedByRdeps,
            changed_paths,
            selected_targets: target_set.into_iter().collect(),
            full_workspace_required: false,
            non_claims: Vec::new(),
        });
    }

    Ok(BlastRadiusPlan {
        mode: BlastRadiusMode::FullWorkspaceFallback,
        changed_paths,
        selected_targets: Vec::new(),
        full_workspace_required: true,
        non_claims: vec![String::from(NON_CLAIM_QUERY_UNAVAILABLE_FALLBACK)],
    })
}

// ---------------------------------------------------------------------------
// 3. `mantle test-cached` planner & `mantle.flake-replay.v1` extractor
// ---------------------------------------------------------------------------

/// Input to [`plan_test_cached`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestCachedPlanInput {
    /// Optional explicit Mantle executable path or bare binary name (defaults to `"mantle"`).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub mantle_bin: Option<String>,
    /// Optional list of targets to test; empty means full workspace test-cached.
    #[serde(default = "crate::support::vec")]
    pub targets: Vec<String>,
    /// Total deterministic shard count (`1..=MAX_TEST_SHARDS`, default `1`).
    #[serde(default = "default_one_u16")]
    pub shard_count: u16,
    /// Optional 0-based shard index (`0..shard_count`).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub shard_index: Option<u16>,
    /// Maximum flake retry attempts (`0..=MAX_FLAKE_RETRIES`, default `1`).
    #[serde(default = "default_one_u8")]
    pub flake_retries: u8,
    /// Absolute output path for the `mantle.flake-replay.v1` JSON artifact.
    pub flake_replay_output_path: String,
    /// Optional absolute Mantle state directory (`--state-dir`).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub state_dir: Option<String>,
}

/// Deterministic `mantle test-cached` invocation plan ready for `bounded_exec`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestCachedCommandPlan {
    pub program: String,
    pub argv: Vec<String>,
    pub targets: Vec<String>,
    pub shard_count: u16,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub shard_index: Option<u16>,
    pub flake_retries: u8,
    pub flake_replay_schema: String,
    pub flake_replay_output_path: String,
}

/// Plan a deterministic `mantle test-cached` command with sharding, flake retries, and
/// `mantle.flake-replay.v1` capture path.
///
/// # Errors
/// Returns [`MantleExecError`] on invalid paths, targets, shard parameters, or retry bounds.
pub fn plan_test_cached(
    input: &TestCachedPlanInput,
) -> Result<TestCachedCommandPlan, MantleExecError> {
    let program = match input.mantle_bin.as_deref() {
        Some(raw) => validate_program_name_or_path("mantle_bin", raw)?,
        None => String::from(DEFAULT_MANTLE_BIN),
    };
    if input.shard_count == 0 || input.shard_count > MAX_TEST_SHARDS {
        return Err(MantleExecError::InvalidTestConfig {
            field: String::from("shard_count"),
            reason: format!("must be in 1..={MAX_TEST_SHARDS}"),
        });
    }
    if let Some(shard_idx) = input.shard_index
        && shard_idx >= input.shard_count
    {
        return Err(MantleExecError::InvalidTestConfig {
            field: String::from("shard_index"),
            reason: format!(
                "shard_index {shard_idx} must be strictly less than shard_count {}",
                input.shard_count
            ),
        });
    }
    if input.flake_retries > MAX_FLAKE_RETRIES {
        return Err(MantleExecError::InvalidTestConfig {
            field: String::from("flake_retries"),
            reason: format!("must be <= {MAX_FLAKE_RETRIES}"),
        });
    }
    let replay_out =
        validate_safe_absolute_path("flake_replay_output_path", &input.flake_replay_output_path)?;
    let state_dir = input
        .state_dir
        .as_deref()
        .map(|raw| validate_safe_absolute_path("state_dir", raw))
        .transpose()?;

    if input.targets.len() > MAX_BLAST_RADIUS_ITEMS {
        return Err(MantleExecError::CollectionTooLarge {
            field: String::from("targets"),
            limit: MAX_BLAST_RADIUS_ITEMS,
            found: input.targets.len(),
        });
    }
    let mut target_set = BTreeSet::new();
    for raw_target in &input.targets {
        target_set.insert(validate_mantle_target("targets", raw_target)?);
    }
    let targets: Vec<String> = target_set.into_iter().collect();

    let mut argv = Vec::new();
    if let Some(dir) = state_dir {
        argv.push(String::from("--state-dir"));
        argv.push(dir);
    }
    argv.push(String::from("test-cached"));
    argv.push(String::from("--shards"));
    argv.push(input.shard_count.to_string());
    if let Some(shard_idx) = input.shard_index {
        argv.push(String::from("--shard-index"));
        argv.push(shard_idx.to_string());
    }
    argv.push(String::from("--flake-retries"));
    argv.push(input.flake_retries.to_string());
    argv.push(String::from("--flake-replay-out"));
    argv.push(replay_out.clone());
    argv.push(String::from("--json"));
    if !targets.is_empty() {
        argv.push(String::from("--"));
        argv.extend(targets.iter().cloned());
    }

    Ok(TestCachedCommandPlan {
        program,
        argv,
        targets,
        shard_count: input.shard_count,
        shard_index: input.shard_index,
        flake_retries: input.flake_retries,
        flake_replay_schema: String::from(FLAKE_REPLAY_SCHEMA_V1),
        flake_replay_output_path: replay_out,
    })
}

/// Validated `mantle.flake-replay.v1` metadata record ready for Aspen/cockpit indexing.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlakeReplayRecord {
    pub schema: String,
    pub target: String,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub test_name: Option<String>,
    pub bundle_blake3: String,
    pub replay_bundle_path: String,
    pub attempts: u8,
    #[serde(default = "crate::support::false_flag")]
    pub flaked_then_passed: bool,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub exit_code: Option<i32>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub seed: Option<u64>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub failure_summary: Option<String>,
    /// Deterministic BLAKE3 index key (`blake3:<64-hex>`) for Aspen/cockpit indexing.
    pub cockpit_index_key: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FlakeReplayWire {
    schema: String,
    target: String,
    #[serde(default = "crate::support::none")]
    test_name: Option<String>,
    bundle_blake3: String,
    replay_bundle_path: String,
    attempts: u8,
    #[serde(default = "crate::support::false_flag")]
    flaked_then_passed: bool,
    #[serde(default = "crate::support::none")]
    exit_code: Option<i32>,
    #[serde(default = "crate::support::none")]
    seed: Option<u64>,
    #[serde(default = "crate::support::none")]
    failure_summary: Option<String>,
    #[serde(default = "crate::support::none")]
    cockpit_index_key: Option<String>,
}

/// Extract, strictly validate, and compute the deterministic Aspen/cockpit index key for one
/// `mantle.flake-replay.v1` JSON artifact produced by a failed or flaky test run.
///
/// # Errors
/// Returns [`MantleExecError::InvalidFlakeReplay`] when JSON syntax, schema, digest, path,
/// attempt count, or summary fields fail validation.
pub fn extract_flake_replay_record(raw_json: &str) -> Result<FlakeReplayRecord, MantleExecError> {
    let wire: FlakeReplayWire =
        serde_json::from_str(raw_json).map_err(|err| MantleExecError::InvalidFlakeReplay {
            reason: format!("malformed JSON: {err}"),
        })?;

    if wire.schema != FLAKE_REPLAY_SCHEMA_V1 {
        return Err(MantleExecError::InvalidFlakeReplay {
            reason: format!(
                "expected schema `{FLAKE_REPLAY_SCHEMA_V1}`, found `{}`",
                wire.schema
            ),
        });
    }
    let target = validate_mantle_target("target", &wire.target).map_err(|err| {
        MantleExecError::InvalidFlakeReplay {
            reason: err.to_string(),
        }
    })?;
    if kiln_types::Blake3Hex::new(&wire.bundle_blake3).is_err() {
        return Err(MantleExecError::InvalidFlakeReplay {
            reason: String::from("bundle_blake3 must be a 64-character lowercase hex digest"),
        });
    }
    let replay_bundle_path =
        validate_safe_absolute_path("replay_bundle_path", &wire.replay_bundle_path).map_err(
            |err| MantleExecError::InvalidFlakeReplay {
                reason: err.to_string(),
            },
        )?;
    if wire.attempts == 0 {
        return Err(MantleExecError::InvalidFlakeReplay {
            reason: String::from("attempts must be >= 1"),
        });
    }
    if wire.flaked_then_passed && wire.attempts < 2 {
        return Err(MantleExecError::InvalidFlakeReplay {
            reason: String::from("flaked_then_passed requires attempts >= 2"),
        });
    }
    if let Some(test_name) = wire.test_name.as_deref()
        && !bounded_line(test_name, MAX_MANTLE_TOKEN_BYTES)
    {
        return Err(MantleExecError::InvalidFlakeReplay {
            reason: String::from(
                "test_name must be a bounded single-line string without control chars",
            ),
        });
    }
    if let Some(summary) = wire.failure_summary.as_deref()
        && !bounded_line(summary, MAX_FAILURE_SUMMARY_BYTES)
    {
        return Err(MantleExecError::InvalidFlakeReplay {
            reason: String::from(
                "failure_summary must be a bounded single-line string without control chars",
            ),
        });
    }

    let computed_key = compute_cockpit_index_key(
        &wire.schema,
        &target,
        wire.test_name.as_deref(),
        &wire.bundle_blake3,
    );
    if let Some(provided) = wire.cockpit_index_key.as_deref()
        && provided != computed_key
    {
        return Err(MantleExecError::InvalidFlakeReplay {
            reason: String::from("provided cockpit_index_key does not match computed digest"),
        });
    }

    Ok(FlakeReplayRecord {
        schema: wire.schema,
        target,
        test_name: wire.test_name,
        bundle_blake3: wire.bundle_blake3,
        replay_bundle_path,
        attempts: wire.attempts,
        flaked_then_passed: wire.flaked_then_passed,
        exit_code: wire.exit_code,
        seed: wire.seed,
        failure_summary: wire.failure_summary,
        cockpit_index_key: computed_key,
    })
}

fn compute_cockpit_index_key(
    schema: &str,
    target: &str,
    test_name: Option<&str>,
    bundle_blake3: &str,
) -> String {
    let mut hasher = blake3::Hasher::new();
    for field in [schema, target, test_name.unwrap_or(""), bundle_blake3] {
        let len = u64::try_from(field.len()).unwrap_or(u64::MAX);
        hasher.update(&len.to_be_bytes());
        hasher.update(field.as_bytes());
    }
    format!("blake3:{}", hasher.finalize().to_hex())
}

// ---------------------------------------------------------------------------
// 4. Architecture-aware direct-LAN Iroh QUIC remote builder routing
// ---------------------------------------------------------------------------

/// Parsed and strictly validated direct-LAN Iroh QUIC endpoint (`iroh://<64-hex>@<rfc1918-ipv4>:<port>`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectLanIrohEndpoint {
    pub endpoint_id: IrohEndpointId,
    pub ipv4: Ipv4Addr,
    pub port: u16,
}

impl DirectLanIrohEndpoint {
    /// Canonical `iroh://<64-lowercase-hex>@<rfc1918-ipv4>:<port>` URI string.
    #[must_use]
    pub fn to_uri(&self) -> String {
        format!("iroh://{}@{}:{}", self.endpoint_id, self.ipv4, self.port)
    }
}

/// Candidate direct-LAN Mantle remote builder node.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteBuilderCandidate {
    pub machine: String,
    pub arch: TargetArch,
    /// Direct-LAN Iroh QUIC URI: `iroh://<64-lowercase-hex>@<rfc1918-ipv4>[:<port>]`.
    pub direct_lan_iroh_uri: String,
    pub healthy: bool,
    #[serde(default = "crate::support::false_flag")]
    pub paused: bool,
    pub active_jobs: u32,
    pub max_jobs: u32,
}

impl RemoteBuilderCandidate {
    /// Remaining free build job slots (`0` when full or oversubscribed).
    #[must_use]
    pub const fn free_jobs(&self) -> u32 {
        self.max_jobs.saturating_sub(self.active_jobs)
    }
}

/// Diagnostic explaining why a builder candidate was not selected by [`plan_remote_arch_route`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RejectedRemoteBuilder {
    pub machine: String,
    pub arch: TargetArch,
    pub reason: String,
}

/// Deterministic architecture-aware direct-LAN Iroh QUIC route for `mantle remote`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteArchRoute {
    pub target_arch: TargetArch,
    pub selected_machine: String,
    pub endpoint_id: String,
    pub direct_lan_ipv4: String,
    pub port: u16,
    pub direct_lan_iroh_uri: String,
    pub mantle_remote_args: Vec<String>,
    #[serde(default = "crate::support::vec")]
    pub rejected_candidates: Vec<RejectedRemoteBuilder>,
}

/// Parse and strictly validate a direct-LAN Iroh QUIC endpoint URI.
///
/// Accepts `iroh://<64-lowercase-hex-ed25519>@<rfc1918-ipv4>[:<port>]` (defaulting port to
/// [`DEFAULT_MANTLE_REMOTE_IROH_PORT`] = `7781`).
///
/// Strictly rejects:
/// - Tailscale CGNAT (`100.64.0.0/10`) -> [`MantleExecError::TailscaleCgnatDisallowed`]
/// - Unspecified (`0.0.0.0`) -> [`MantleExecError::UnspecifiedEndpoint`]
/// - Loopback, link-local, public IPs, DNS hostnames, IPv6, non-`iroh://` schemes, port `0`,
///   malformed/uppercase/weak Ed25519 keys, and URI paths/queries/fragments.
///
/// # Errors
/// Returns [`MantleExecError`] when the URI violates direct-LAN Iroh QUIC policy.
pub fn parse_direct_lan_iroh_uri(
    machine: &str,
    raw: &str,
) -> Result<DirectLanIrohEndpoint, MantleExecError> {
    if raw.is_empty() || raw.len() > MAX_DIRECT_LAN_URI_BYTES {
        return Err(MantleExecError::InvalidDirectLanEndpoint {
            machine: String::from(machine),
            reason: format!("URI must be 1..={MAX_DIRECT_LAN_URI_BYTES} bytes"),
        });
    }
    if raw.starts_with('-')
        || raw
            .chars()
            .any(|ch| ch == '\0' || ch.is_control() || is_forbidden_unicode_format_or_ws(ch))
    {
        return Err(MantleExecError::InvalidDirectLanEndpoint {
            machine: String::from(machine),
            reason: String::from(
                "URI must not start with '-' or contain whitespace, format, or control chars",
            ),
        });
    }
    let Some(authority) = raw.strip_prefix("iroh://") else {
        return Err(MantleExecError::InvalidDirectLanEndpoint {
            machine: String::from(machine),
            reason: String::from("URI must use `iroh://` scheme (direct-LAN Iroh QUIC only)"),
        });
    };
    if authority.contains('/') || authority.contains('?') || authority.contains('#') {
        return Err(MantleExecError::InvalidDirectLanEndpoint {
            machine: String::from(machine),
            reason: String::from("URI must not contain path, query, or fragment components"),
        });
    }
    let Some((eid_raw, host_port)) = authority.split_once('@') else {
        return Err(MantleExecError::InvalidDirectLanEndpoint {
            machine: String::from(machine),
            reason: String::from("URI must include `@<rfc1918-ipv4>[:<port>]`"),
        });
    };
    if host_port.is_empty() || host_port.contains('@') {
        return Err(MantleExecError::InvalidDirectLanEndpoint {
            machine: String::from(machine),
            reason: String::from("URI must contain exactly one `@`"),
        });
    }

    let endpoint_id = IrohEndpointId::parse_hex(eid_raw).map_err(|err| {
        MantleExecError::InvalidDirectLanEndpoint {
            machine: String::from(machine),
            reason: err.to_string(),
        }
    })?;
    let bytes = endpoint_id.as_bytes();
    if bytes.iter().all(|&b| b == 0x00) || bytes.iter().all(|&b| b == 0xff) {
        return Err(MantleExecError::InvalidDirectLanEndpoint {
            machine: String::from(machine),
            reason: String::from("weak all-zero or all-ff Ed25519 endpoint id rejected"),
        });
    }

    if host_port.contains('[') || host_port.contains(']') {
        return Err(MantleExecError::InvalidDirectLanEndpoint {
            machine: String::from(machine),
            reason: String::from("IPv6 literals are disallowed; RFC1918 direct-LAN IPv4 required"),
        });
    }
    let (host_str, port) = match host_port.split_once(':') {
        Some((host, port_str)) => {
            if port_str.is_empty()
                || !port_str.bytes().all(|b| b.is_ascii_digit())
                || port_str.starts_with('0')
            {
                return Err(MantleExecError::InvalidDirectLanEndpoint {
                    machine: String::from(machine),
                    reason: format!("invalid port `{port_str}`"),
                });
            }
            let parsed_port =
                port_str
                    .parse::<u16>()
                    .map_err(|_| MantleExecError::InvalidDirectLanEndpoint {
                        machine: String::from(machine),
                        reason: format!("invalid port `{port_str}`"),
                    })?;
            (host, parsed_port)
        }
        None => (host_port, DEFAULT_MANTLE_REMOTE_IROH_PORT),
    };

    let ipv4 =
        host_str
            .parse::<Ipv4Addr>()
            .map_err(|_| MantleExecError::InvalidDirectLanEndpoint {
                machine: String::from(machine),
                reason: format!("host `{host_str}` must be a literal RFC1918 IPv4 address"),
            })?;

    validate_direct_lan_ipv4(machine, ipv4)?;

    Ok(DirectLanIrohEndpoint {
        endpoint_id,
        ipv4,
        port,
    })
}

fn validate_direct_lan_ipv4(machine: &str, ipv4: Ipv4Addr) -> Result<(), MantleExecError> {
    if ipv4.is_unspecified() {
        return Err(MantleExecError::UnspecifiedEndpoint {
            machine: String::from(machine),
        });
    }
    let octets = ipv4.octets();
    // Tailscale CGNAT range: 100.64.0.0/10 (100.64.0.0 ..= 100.127.255.255)
    if octets[0] == 100 && (octets[1] & 0b1100_0000) == 64 {
        return Err(MantleExecError::TailscaleCgnatDisallowed {
            machine: String::from(machine),
            ip: ipv4.to_string(),
        });
    }
    let is_rfc1918 = octets[0] == 10
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168);
    if !is_rfc1918 {
        return Err(MantleExecError::InvalidDirectLanEndpoint {
            machine: String::from(machine),
            reason: format!(
                "IPv4 `{ipv4}` is not a direct-LAN RFC1918 address (10/8, 172.16/12, 192.168/16 required)"
            ),
        });
    }
    Ok(())
}

/// Select the best direct-LAN Iroh QUIC builder matching `target_arch`.
///
/// Strictly validates every builder's endpoint URI fail-closed (rejecting Tailscale CGNAT
/// `100.64.0.0/10`, `0.0.0.0`, non-RFC1918 IPs, hostnames, and malformed keys), then chooses
/// deterministically among healthy, unpaused builders of `target_arch` with free slots by
/// `(Reverse(free_jobs), active_jobs, machine)`.
///
/// # Errors
/// Returns [`MantleExecError`] on duplicate/invalid builder names, disallowed endpoints, or when
/// no eligible direct-LAN builder exists for `target_arch`.
pub fn plan_remote_arch_route(
    target_arch: TargetArch,
    candidates: &[RemoteBuilderCandidate],
) -> Result<RemoteArchRoute, MantleExecError> {
    let mut seen_machines = BTreeSet::new();
    let mut validated: Vec<(&RemoteBuilderCandidate, DirectLanIrohEndpoint)> =
        Vec::with_capacity(candidates.len());

    for candidate in candidates {
        if !bounded_token(&candidate.machine, MAX_MANTLE_TOKEN_BYTES)
            || candidate.machine.starts_with('-')
        {
            return Err(MantleExecError::InvalidToken {
                field: String::from("candidates.machine"),
                reason: String::from("machine must be a bounded ASCII token not starting with '-'"),
            });
        }
        if !seen_machines.insert(candidate.machine.as_str()) {
            return Err(MantleExecError::DuplicateBuilder {
                machine: candidate.machine.clone(),
            });
        }
        let endpoint =
            parse_direct_lan_iroh_uri(&candidate.machine, &candidate.direct_lan_iroh_uri)?;
        validated.push((candidate, endpoint));
    }

    // Sort deterministically by machine name before evaluating eligibility.
    validated.sort_by(|a, b| a.0.machine.cmp(&b.0.machine));

    let mut rejected_candidates = Vec::new();
    let mut best: Option<(&RemoteBuilderCandidate, DirectLanIrohEndpoint)> = None;

    for (candidate, endpoint) in validated {
        if candidate.arch != target_arch {
            rejected_candidates.push(RejectedRemoteBuilder {
                machine: candidate.machine.clone(),
                arch: candidate.arch,
                reason: format!(
                    "arch mismatch (builder is {}, need {target_arch})",
                    candidate.arch
                ),
            });
            continue;
        }
        if !candidate.healthy {
            rejected_candidates.push(RejectedRemoteBuilder {
                machine: candidate.machine.clone(),
                arch: candidate.arch,
                reason: String::from("builder is unhealthy"),
            });
            continue;
        }
        if candidate.paused {
            rejected_candidates.push(RejectedRemoteBuilder {
                machine: candidate.machine.clone(),
                arch: candidate.arch,
                reason: String::from("builder is paused"),
            });
            continue;
        }
        let free = candidate.free_jobs();
        if free == 0 {
            rejected_candidates.push(RejectedRemoteBuilder {
                machine: candidate.machine.clone(),
                arch: candidate.arch,
                reason: format!(
                    "builder slots exhausted ({}/{})",
                    candidate.active_jobs, candidate.max_jobs
                ),
            });
            continue;
        }

        let replace = match &best {
            None => true,
            Some((current, _)) => {
                (
                    Reverse(free),
                    candidate.active_jobs,
                    candidate.machine.as_str(),
                ) < (
                    Reverse(current.free_jobs()),
                    current.active_jobs,
                    current.machine.as_str(),
                )
            }
        };
        if replace {
            best = Some((candidate, endpoint));
        }
    }

    let Some((chosen, endpoint)) = best else {
        return Err(MantleExecError::NoEligibleBuilder {
            arch: target_arch,
            rejected_candidates,
        });
    };

    let canonical_uri = endpoint.to_uri();
    let mantle_remote_args = vec![
        String::from("remote"),
        String::from("--arch"),
        String::from(target_arch.as_str()),
        String::from("--builder"),
        canonical_uri.clone(),
    ];

    Ok(RemoteArchRoute {
        target_arch,
        selected_machine: chosen.machine.clone(),
        endpoint_id: endpoint.endpoint_id.to_hex(),
        direct_lan_ipv4: endpoint.ipv4.to_string(),
        port: endpoint.port,
        direct_lan_iroh_uri: canonical_uri,
        mantle_remote_args,
        rejected_candidates,
    })
}

// ---------------------------------------------------------------------------
// Kamacite Preserves-v2 canonical identity helpers (`#![no_std]`)
// ---------------------------------------------------------------------------

fn hash_preserves_v2_tag_and_json<T: serde::Serialize>(type_tag: &str, value: &T) -> String {
    let mut hasher = blake3::Hasher::new();
    let push_len_bytes = |h: &mut blake3::Hasher, bytes: &[u8]| {
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        h.update(&len.to_be_bytes());
        h.update(bytes);
    };
    push_len_bytes(
        &mut hasher,
        KAMACITE_PRESERVES_IDENTITY_SCHEME_V2.as_bytes(),
    );
    push_len_bytes(&mut hasher, type_tag.as_bytes());
    let encoded = serde_json::to_vec(value).unwrap_or_default();
    push_len_bytes(&mut hasher, &encoded);
    hasher.finalize().to_hex().to_string()
}

impl MantleHostFacts {
    /// Deterministic lowercase 64-hex BLAKE3 identity under
    /// [`KAMACITE_PRESERVES_IDENTITY_SCHEME_V2`].
    #[must_use]
    pub fn canonical_preserves_v2_blake3(&self) -> String {
        hash_preserves_v2_tag_and_json("kiln.mantle_exec.MantleHostFacts", self)
    }
}

impl MantleRustCacheEnv {
    /// Deterministic lowercase 64-hex BLAKE3 identity under
    /// [`KAMACITE_PRESERVES_IDENTITY_SCHEME_V2`].
    #[must_use]
    pub fn canonical_preserves_v2_blake3(&self) -> String {
        hash_preserves_v2_tag_and_json("kiln.mantle_exec.MantleRustCacheEnv", self)
    }
}

impl BlastRadiusInput {
    /// Deterministic lowercase 64-hex BLAKE3 identity under
    /// [`KAMACITE_PRESERVES_IDENTITY_SCHEME_V2`].
    #[must_use]
    pub fn canonical_preserves_v2_blake3(&self) -> String {
        hash_preserves_v2_tag_and_json("kiln.mantle_exec.BlastRadiusInput", self)
    }
}

impl TestCachedPlanInput {
    /// Deterministic lowercase 64-hex BLAKE3 identity under
    /// [`KAMACITE_PRESERVES_IDENTITY_SCHEME_V2`].
    #[must_use]
    pub fn canonical_preserves_v2_blake3(&self) -> String {
        hash_preserves_v2_tag_and_json("kiln.mantle_exec.TestCachedPlanInput", self)
    }
}

impl FlakeReplayRecord {
    /// Deterministic lowercase 64-hex BLAKE3 identity under
    /// [`KAMACITE_PRESERVES_IDENTITY_SCHEME_V2`].
    #[must_use]
    pub fn canonical_preserves_v2_blake3(&self) -> String {
        hash_preserves_v2_tag_and_json("kiln.mantle_exec.FlakeReplayRecord", self)
    }
}

impl RemoteArchRoute {
    /// Deterministic lowercase 64-hex BLAKE3 identity under
    /// [`KAMACITE_PRESERVES_IDENTITY_SCHEME_V2`].
    #[must_use]
    pub fn canonical_preserves_v2_blake3(&self) -> String {
        hash_preserves_v2_tag_and_json("kiln.mantle_exec.RemoteArchRoute", self)
    }
}

// ---------------------------------------------------------------------------
// Shared pure path & token validators (parity with onix-fleet-wire-core)
// ---------------------------------------------------------------------------

const fn is_forbidden_unicode_format_or_ws(ch: char) -> bool {
    if ch.is_whitespace() {
        return true;
    }
    matches!(
        ch,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

fn validate_safe_absolute_path(field: &str, raw: &str) -> Result<String, MantleExecError> {
    if raw.is_empty() {
        return Err(MantleExecError::UnsafePath {
            field: String::from(field),
            reason: String::from("path must not be empty"),
        });
    }
    if raw.len() > MAX_MANTLE_PATH_BYTES {
        return Err(MantleExecError::UnsafePath {
            field: String::from(field),
            reason: format!("path exceeds {MAX_MANTLE_PATH_BYTES} bytes"),
        });
    }
    if raw
        .chars()
        .any(|ch| ch == '\0' || ch.is_control() || is_forbidden_unicode_format_or_ws(ch))
    {
        return Err(MantleExecError::UnsafePath {
            field: String::from(field),
            reason: String::from(
                "path must not contain NUL, control characters, whitespace, or Unicode format chars",
            ),
        });
    }
    if raw.contains('\\') {
        return Err(MantleExecError::UnsafePath {
            field: String::from(field),
            reason: String::from("path must not contain backslashes"),
        });
    }
    if !raw.starts_with('/') {
        return Err(MantleExecError::UnsafePath {
            field: String::from(field),
            reason: String::from("path must be absolute"),
        });
    }
    if raw.contains("//") {
        return Err(MantleExecError::UnsafePath {
            field: String::from(field),
            reason: String::from("path must not contain empty interior segments (`//`)"),
        });
    }
    let normalized = raw.strip_suffix('/').unwrap_or(raw);
    if normalized.is_empty() {
        return Err(MantleExecError::UnsafePath {
            field: String::from(field),
            reason: String::from("path must not be filesystem root `/`"),
        });
    }
    if normalized
        .split('/')
        .skip(1)
        .any(|seg| seg.is_empty() || seg == ".." || seg == ".")
    {
        return Err(MantleExecError::UnsafePath {
            field: String::from(field),
            reason: String::from("path must not contain empty, `.`, or `..` traversal segments"),
        });
    }
    Ok(String::from(normalized))
}

fn validate_safe_repo_relative_path(field: &str, raw: &str) -> Result<String, MantleExecError> {
    if raw.is_empty() {
        return Err(MantleExecError::UnsafePath {
            field: String::from(field),
            reason: String::from("repo-relative path must not be empty"),
        });
    }
    if raw.len() > MAX_MANTLE_PATH_BYTES {
        return Err(MantleExecError::UnsafePath {
            field: String::from(field),
            reason: format!("path exceeds {MAX_MANTLE_PATH_BYTES} bytes"),
        });
    }
    if raw.chars().any(char::is_control) || raw.trim() != raw {
        return Err(MantleExecError::UnsafePath {
            field: String::from(field),
            reason: String::from(
                "repo-relative path must not contain control characters or surrounding whitespace",
            ),
        });
    }
    if raw.starts_with('/') || raw.contains('\\') {
        return Err(MantleExecError::UnsafePath {
            field: String::from(field),
            reason: String::from("repo-relative path must be relative with POSIX separators"),
        });
    }
    if raw
        .split('/')
        .any(|seg| seg.is_empty() || seg == ".." || seg == ".")
    {
        return Err(MantleExecError::UnsafePath {
            field: String::from(field),
            reason: String::from(
                "repo-relative path must not contain empty, `.`, or `..` segments",
            ),
        });
    }
    Ok(String::from(raw))
}

fn validate_mantle_target(field: &str, raw: &str) -> Result<String, MantleExecError> {
    if !bounded_token(raw, MAX_MANTLE_TOKEN_BYTES) {
        return Err(MantleExecError::InvalidToken {
            field: String::from(field),
            reason: format!(
                "target must be a non-empty ASCII token <= {MAX_MANTLE_TOKEN_BYTES} bytes without whitespace/control chars"
            ),
        });
    }
    if raw.starts_with('-') {
        return Err(MantleExecError::InvalidToken {
            field: String::from(field),
            reason: String::from("target must not start with `-`"),
        });
    }
    if raw.contains('\\') {
        return Err(MantleExecError::InvalidToken {
            field: String::from(field),
            reason: String::from("target must not contain backslashes"),
        });
    }
    if raw.split('/').any(|seg| seg == "..") {
        return Err(MantleExecError::InvalidToken {
            field: String::from(field),
            reason: String::from("target must not contain `..` segments"),
        });
    }
    Ok(String::from(raw))
}

fn validate_program_name_or_path(field: &str, raw: &str) -> Result<String, MantleExecError> {
    if raw.starts_with('/') {
        validate_safe_absolute_path(field, raw)
    } else if raw == "."
        || raw == ".."
        || raw.contains('/')
        || raw.contains('\\')
        || raw.contains("..")
    {
        Err(MantleExecError::UnsafePath {
            field: String::from(field),
            reason: String::from("program must be either an absolute path or a bare binary name"),
        })
    } else if !bounded_token(raw, MAX_MANTLE_TOKEN_BYTES) || raw.starts_with('-') {
        Err(MantleExecError::InvalidToken {
            field: String::from(field),
            reason: String::from("program name must be a safe ASCII token not starting with `-`"),
        })
    } else {
        Ok(String::from(raw))
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use alloc::vec;

    use super::{
        BlastRadiusInput, BlastRadiusMode, DEFAULT_MANTLE_RUST_CACHE_SOCKET,
        ENV_KILN_MANTLE_RUST_CACHE_SOCKET, ENV_KILN_MANTLE_STATE, ENV_KILN_MANTLE_STORE_PREFIX,
        ENV_MANTLE_CAS_PEERS, ENV_ONIX_MANTLE_STATE_DIR, ENV_RUSTC_WRAPPER, FLAKE_REPLAY_SCHEMA_V1,
        MantleExecError, MantleHostFacts, NON_CLAIM_QUERY_UNAVAILABLE_FALLBACK,
        RemoteBuilderCandidate, TestCachedPlanInput, extract_flake_replay_record,
        parse_direct_lan_iroh_uri, plan_attempt_mantle_env, plan_query_blast_radius,
        plan_remote_arch_route, plan_test_cached,
    };
    use crate::speculative_build::TargetArch;

    const EID_A: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const EID_B: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
    const EID_C: &str = "11223344556677889900aabbccddeeff11223344556677889900aabbccddeeff";
    const DIGEST_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[test]
    fn plan_attempt_mantle_env_enables_wrapper_and_unified_state_when_socket_live()
    -> Result<(), MantleExecError> {
        let facts = MantleHostFacts {
            rust_cache_socket_present: true,
            rust_cache_socket_path: None,
            rustc_wrapper_path: Some(String::from(
                "/nix/store/abc-mantle/bin/mantle-rustc-wrapper",
            )),
            state_dir: Some(String::from("/var/lib/mantle/")),
            cas_peers_path: Some(String::from("/etc/kiln/mantle-cas-peers.json")),
            store_prefix: Some(String::from("/nix/store")),
        };
        let planned = plan_attempt_mantle_env(&facts)?;
        assert!(planned.rust_cache_enabled);
        assert_eq!(planned.fail_open_reason, None);
        assert_eq!(
            planned
                .env
                .get(ENV_KILN_MANTLE_RUST_CACHE_SOCKET)
                .map(String::as_str),
            Some(DEFAULT_MANTLE_RUST_CACHE_SOCKET)
        );
        assert_eq!(
            planned.env.get(ENV_RUSTC_WRAPPER).map(String::as_str),
            Some("/nix/store/abc-mantle/bin/mantle-rustc-wrapper")
        );
        assert_eq!(
            planned.env.get(ENV_KILN_MANTLE_STATE).map(String::as_str),
            Some("/var/lib/mantle")
        );
        assert_eq!(
            planned
                .env
                .get(ENV_ONIX_MANTLE_STATE_DIR)
                .map(String::as_str),
            Some("/var/lib/mantle")
        );
        assert_eq!(
            planned.env.get(ENV_MANTLE_CAS_PEERS).map(String::as_str),
            Some("/etc/kiln/mantle-cas-peers.json")
        );
        assert_eq!(
            planned
                .env
                .get(ENV_KILN_MANTLE_STORE_PREFIX)
                .map(String::as_str),
            Some("/nix/store")
        );
        Ok(())
    }

    #[test]
    fn plan_attempt_mantle_env_fails_open_when_socket_or_wrapper_absent()
    -> Result<(), MantleExecError> {
        // Socket absent, wrapper present -> RUSTC_WRAPPER explicitly omitted.
        let no_socket = plan_attempt_mantle_env(&MantleHostFacts {
            rust_cache_socket_present: false,
            rust_cache_socket_path: Some(String::from("/run/mantle-rust-cache/daemon.sock")),
            rustc_wrapper_path: Some(String::from("/usr/local/bin/mantle-rustc-wrapper")),
            state_dir: Some(String::from("/var/lib/mantle")),
            cas_peers_path: None,
            store_prefix: None,
        })?;
        assert!(!no_socket.rust_cache_enabled);
        assert!(no_socket.fail_open_reason.is_some());
        assert!(!no_socket.env.contains_key(ENV_RUSTC_WRAPPER));
        assert!(
            !no_socket
                .env
                .contains_key(ENV_KILN_MANTLE_RUST_CACHE_SOCKET)
        );
        assert_eq!(
            no_socket
                .env
                .get(ENV_ONIX_MANTLE_STATE_DIR)
                .map(String::as_str),
            Some("/var/lib/mantle")
        );
        assert_eq!(
            no_socket.env.get(ENV_KILN_MANTLE_STATE).map(String::as_str),
            Some("/var/lib/mantle")
        );

        // Socket present, wrapper absent -> RUSTC_WRAPPER explicitly omitted.
        let no_wrapper = plan_attempt_mantle_env(&MantleHostFacts {
            rust_cache_socket_present: true,
            rust_cache_socket_path: None,
            rustc_wrapper_path: None,
            state_dir: None,
            cas_peers_path: None,
            store_prefix: None,
        })?;
        assert!(!no_wrapper.rust_cache_enabled);
        assert!(!no_wrapper.env.contains_key(ENV_RUSTC_WRAPPER));
        assert!(
            !no_wrapper
                .env
                .contains_key(ENV_KILN_MANTLE_RUST_CACHE_SOCKET)
        );
        Ok(())
    }

    #[test]
    fn plan_attempt_mantle_env_rejects_relative_traversal_root_and_control_paths() {
        let bad_paths = [
            "",
            "relative/path",
            "./mantle",
            "/var/lib/../etc/passwd",
            "/var/./mantle",
            "/",
            "///",
            "/var/lib/mantle\nBAD=1",
            "/var/lib/mantle with space",
            "/var/lib\\mantle",
        ];
        for bad in bad_paths {
            assert!(
                matches!(
                    plan_attempt_mantle_env(&MantleHostFacts {
                        rust_cache_socket_present: true,
                        rustc_wrapper_path: Some(String::from(bad)),
                        ..MantleHostFacts::default()
                    }),
                    Err(MantleExecError::UnsafePath { .. })
                ),
                "expected wrapper path `{bad}` to be rejected"
            );
            assert!(
                matches!(
                    plan_attempt_mantle_env(&MantleHostFacts {
                        rust_cache_socket_present: false,
                        state_dir: Some(String::from(bad)),
                        ..MantleHostFacts::default()
                    }),
                    Err(MantleExecError::UnsafePath { .. })
                ),
                "expected state_dir `{bad}` to be rejected even when socket absent"
            );
        }
    }

    #[test]
    fn plan_query_blast_radius_narrows_deterministically_or_falls_back_honestly()
    -> Result<(), MantleExecError> {
        let narrowed = plan_query_blast_radius(&BlastRadiusInput {
            changed_paths: vec![
                String::from("crates/kiln-fleet/src/lib.rs"),
                String::from("crates/kiln-fleet-core/src/mantle_exec.rs"),
                String::from("crates/kiln-fleet/src/lib.rs"),
            ],
            rdeps_targets: Some(vec![
                String::from("//crates/kiln-fleet:test"),
                String::from("//crates/kiln-fleet-core:test"),
                String::from("//crates/kiln-fleet:test"),
            ]),
        })?;
        assert_eq!(narrowed.mode, BlastRadiusMode::NarrowedByRdeps);
        assert!(!narrowed.full_workspace_required);
        assert!(narrowed.non_claims.is_empty());
        assert_eq!(
            narrowed.selected_targets,
            vec![
                String::from("//crates/kiln-fleet-core:test"),
                String::from("//crates/kiln-fleet:test"),
            ]
        );

        // Absent rdeps -> honest FullWorkspaceFallback with explicit non-claim.
        let absent = plan_query_blast_radius(&BlastRadiusInput {
            changed_paths: vec![String::from("crates/kiln-fleet/src/lib.rs")],
            rdeps_targets: None,
        })?;
        assert_eq!(absent.mode, BlastRadiusMode::FullWorkspaceFallback);
        assert!(absent.full_workspace_required);
        assert!(absent.selected_targets.is_empty());
        assert_eq!(
            absent.non_claims,
            vec![String::from(NON_CLAIM_QUERY_UNAVAILABLE_FALLBACK)]
        );

        // Empty rdeps -> honest FullWorkspaceFallback with explicit non-claim.
        let empty = plan_query_blast_radius(&BlastRadiusInput {
            changed_paths: vec![String::from("crates/kiln-fleet/src/lib.rs")],
            rdeps_targets: Some(vec![]),
        })?;
        assert_eq!(empty.mode, BlastRadiusMode::FullWorkspaceFallback);
        assert!(empty.full_workspace_required);
        assert_eq!(
            empty.non_claims,
            vec![String::from(NON_CLAIM_QUERY_UNAVAILABLE_FALLBACK)]
        );

        // Reject traversal in changed_paths and flag-like targets.
        assert!(matches!(
            plan_query_blast_radius(&BlastRadiusInput {
                changed_paths: vec![String::from("../escape")],
                rdeps_targets: None,
            }),
            Err(MantleExecError::UnsafePath { .. })
        ));
        assert!(matches!(
            plan_query_blast_radius(&BlastRadiusInput {
                changed_paths: vec![String::from("crates/foo/src/lib.rs")],
                rdeps_targets: Some(vec![String::from("--all-targets")]),
            }),
            Err(MantleExecError::InvalidToken { .. })
        ));
        Ok(())
    }

    #[test]
    fn plan_test_cached_and_extract_flake_replay_record() -> Result<(), MantleExecError> {
        let plan = plan_test_cached(&TestCachedPlanInput {
            mantle_bin: Some(String::from("/nix/store/mantle/bin/mantle")),
            targets: vec![
                String::from("//crates/kiln-fleet:test"),
                String::from("//crates/kiln-fleet-core:test"),
                String::from("//crates/kiln-fleet:test"),
            ],
            shard_count: 4,
            shard_index: Some(1),
            flake_retries: 2,
            flake_replay_output_path: String::from("/var/lib/kiln/replays/attempt-1.json"),
            state_dir: Some(String::from("/var/lib/mantle")),
        })?;
        assert_eq!(plan.program, "/nix/store/mantle/bin/mantle");
        assert_eq!(plan.flake_replay_schema, FLAKE_REPLAY_SCHEMA_V1);
        assert_eq!(
            plan.argv,
            vec![
                "--state-dir",
                "/var/lib/mantle",
                "test-cached",
                "--shards",
                "4",
                "--shard-index",
                "1",
                "--flake-retries",
                "2",
                "--flake-replay-out",
                "/var/lib/kiln/replays/attempt-1.json",
                "--json",
                "--",
                "//crates/kiln-fleet-core:test",
                "//crates/kiln-fleet:test",
            ]
        );

        // Reject invalid shard_index >= shard_count and relative replay path.
        assert!(matches!(
            plan_test_cached(&TestCachedPlanInput {
                mantle_bin: None,
                targets: vec![],
                shard_count: 2,
                shard_index: Some(2),
                flake_retries: 1,
                flake_replay_output_path: String::from("/var/lib/kiln/replay.json"),
                state_dir: None,
            }),
            Err(MantleExecError::InvalidTestConfig { .. })
        ));
        assert!(matches!(
            plan_test_cached(&TestCachedPlanInput {
                mantle_bin: None,
                targets: vec![],
                shard_count: 1,
                shard_index: None,
                flake_retries: 1,
                flake_replay_output_path: String::from("relative/replay.json"),
                state_dir: None,
            }),
            Err(MantleExecError::UnsafePath { .. })
        ));

        // Valid mantle.flake-replay.v1 extraction computes deterministic cockpit_index_key.
        let raw_replay = alloc::format!(
            r#"{{
                "schema": "mantle.flake-replay.v1",
                "target": "//crates/kiln-fleet:test",
                "test_name": "rollout_loop::retries_transient_timeout",
                "bundle_blake3": "{DIGEST_A}",
                "replay_bundle_path": "/var/lib/mantle/replays/flake-01.tar.zst",
                "attempts": 2,
                "flaked_then_passed": true,
                "exit_code": 101,
                "seed": 4242,
                "failure_summary": "transient socket timeout on attempt 1"
            }}"#
        );
        let rec1 = extract_flake_replay_record(&raw_replay)?;
        let rec2 = extract_flake_replay_record(&raw_replay)?;
        assert_eq!(rec1, rec2);
        assert!(rec1.cockpit_index_key.starts_with("blake3:"));
        assert_eq!(rec1.cockpit_index_key.len(), 71);
        assert!(rec1.flaked_then_passed);

        // Wrong schema or invalid digest rejected fail-closed.
        let bad_schema = raw_replay.replace("mantle.flake-replay.v1", "mantle.flake-replay.v99");
        assert!(matches!(
            extract_flake_replay_record(&bad_schema),
            Err(MantleExecError::InvalidFlakeReplay { .. })
        ));
        let bad_digest = raw_replay.replace(DIGEST_A, "NOT_A_HEX_DIGEST");
        assert!(matches!(
            extract_flake_replay_record(&bad_digest),
            Err(MantleExecError::InvalidFlakeReplay { .. })
        ));
        Ok(())
    }

    #[test]
    fn plan_remote_arch_route_routes_by_arch_and_strictly_rejects_cgnat_and_unspecified()
    -> Result<(), MantleExecError> {
        let builders = vec![
            RemoteBuilderCandidate {
                machine: String::from("aspen1"),
                arch: TargetArch::X86_64Linux,
                direct_lan_iroh_uri: alloc::format!("iroh://{EID_A}@192.168.1.50:7781"),
                healthy: true,
                paused: false,
                active_jobs: 2,
                max_jobs: 4,
            },
            RemoteBuilderCandidate {
                machine: String::from("aspen2"),
                arch: TargetArch::X86_64Linux,
                direct_lan_iroh_uri: alloc::format!("iroh://{EID_B}@10.20.0.12"),
                healthy: true,
                paused: false,
                active_jobs: 0,
                max_jobs: 4,
            },
            RemoteBuilderCandidate {
                machine: String::from("mac-pro-arm"),
                arch: TargetArch::Aarch64Linux,
                direct_lan_iroh_uri: alloc::format!("iroh://{EID_C}@172.16.4.9:7781"),
                healthy: true,
                paused: false,
                active_jobs: 0,
                max_jobs: 2,
            },
        ];

        let x86_route = plan_remote_arch_route(TargetArch::X86_64Linux, &builders)?;
        let mut reversed = builders.clone();
        reversed.reverse();
        let x86_route_rev = plan_remote_arch_route(TargetArch::X86_64Linux, &reversed)?;
        assert_eq!(x86_route, x86_route_rev);
        assert_eq!(x86_route.selected_machine, "aspen2");
        assert_eq!(x86_route.direct_lan_ipv4, "10.20.0.12");
        assert_eq!(x86_route.port, 7781);
        assert_eq!(
            x86_route.mantle_remote_args,
            vec![
                "remote",
                "--arch",
                "x86_64-linux",
                "--builder",
                &alloc::format!("iroh://{EID_B}@10.20.0.12:7781"),
            ]
        );

        let arm_route = plan_remote_arch_route(TargetArch::Aarch64Linux, &builders)?;
        assert_eq!(arm_route.selected_machine, "mac-pro-arm");
        assert_eq!(arm_route.direct_lan_ipv4, "172.16.4.9");

        // Strictly reject Tailscale CGNAT (100.64.0.0/10).
        for cgnat_ip in ["100.64.0.1", "100.100.103.95", "100.127.255.254"] {
            let err = plan_remote_arch_route(
                TargetArch::X86_64Linux,
                &[RemoteBuilderCandidate {
                    machine: String::from("ts-builder"),
                    arch: TargetArch::X86_64Linux,
                    direct_lan_iroh_uri: alloc::format!("iroh://{EID_A}@{cgnat_ip}:7781"),
                    healthy: true,
                    paused: false,
                    active_jobs: 0,
                    max_jobs: 4,
                }],
            );
            assert!(
                matches!(err, Err(MantleExecError::TailscaleCgnatDisallowed { .. })),
                "expected CGNAT IP {cgnat_ip} to be strictly rejected, got {err:?}"
            );
        }

        // Strictly reject 0.0.0.0 unspecified endpoint.
        let unspec_err = plan_remote_arch_route(
            TargetArch::X86_64Linux,
            &[RemoteBuilderCandidate {
                machine: String::from("zero-builder"),
                arch: TargetArch::X86_64Linux,
                direct_lan_iroh_uri: alloc::format!("iroh://{EID_A}@0.0.0.0:7781"),
                healthy: true,
                paused: false,
                active_jobs: 0,
                max_jobs: 4,
            }],
        );
        assert!(matches!(
            unspec_err,
            Err(MantleExecError::UnspecifiedEndpoint { .. })
        ));

        // Strictly reject loopback, public IP, hostname, http://, port 0, weak all-zero key.
        let invalid_uris = [
            alloc::format!("iroh://{EID_A}@127.0.0.1:7781"),
            alloc::format!("iroh://{EID_A}@8.8.8.8:7781"),
            alloc::format!("iroh://{EID_A}@169.254.1.2:7781"),
            alloc::format!("iroh://{EID_A}@aspen1.lan:7781"),
            alloc::format!("http://{EID_A}@192.168.1.50:7781"),
            alloc::format!("iroh://{EID_A}@192.168.1.50:0"),
            alloc::format!("iroh://{}@192.168.1.50:7781", "0".repeat(64)),
            alloc::format!("iroh://{}@192.168.1.50:7781", EID_A.to_ascii_uppercase()),
        ];
        for uri in invalid_uris {
            assert!(
                matches!(
                    parse_direct_lan_iroh_uri("bad", &uri),
                    Err(MantleExecError::InvalidDirectLanEndpoint { .. })
                ),
                "expected invalid URI `{uri}` to be rejected"
            );
        }
        Ok(())
    }

    #[test]
    fn b3_fail_closed_edge_cases_rejected() {
        // 1. validate_program_name_or_path rejects "." and "..".
        for bad_bin in [".", ".."] {
            assert!(
                matches!(
                    plan_test_cached(&TestCachedPlanInput {
                        mantle_bin: Some(String::from(bad_bin)),
                        targets: vec![],
                        shard_count: 1,
                        shard_index: None,
                        flake_retries: 0,
                        flake_replay_output_path: String::from("/var/lib/kiln/replay.json"),
                        state_dir: None,
                    }),
                    Err(MantleExecError::UnsafePath { .. })
                ),
                "expected mantle_bin `{bad_bin}` to be rejected"
            );
        }

        // 2. parse_direct_lan_iroh_uri rejects leading/trailing whitespace & control chars (no silent trim)
        //    and rejects non-canonical ports (+7781, 07781, 0).
        let bad_uris = [
            alloc::format!(" iroh://{EID_A}@192.168.1.50:7781"),
            alloc::format!("iroh://{EID_A}@192.168.1.50:7781 "),
            alloc::format!("\tiroh://{EID_A}@192.168.1.50:7781\n"),
            alloc::format!("\u{00A0}iroh://{EID_A}@192.168.1.50:7781"),
            alloc::format!("iroh://{EID_A}@192.168.1.50:+7781"),
            alloc::format!("iroh://{EID_A}@192.168.1.50:07781"),
            alloc::format!("iroh://{EID_A}@192.168.1.50:00"),
        ];
        for uri in bad_uris {
            assert!(
                matches!(
                    parse_direct_lan_iroh_uri("edge", &uri),
                    Err(MantleExecError::InvalidDirectLanEndpoint { .. })
                ),
                "expected URI `{uri:?}` to be rejected fail-closed"
            );
        }

        // 3. validate_safe_absolute_path rejects Unicode whitespace/line separators and `//` empty interior segments.
        let bad_abs_paths = [
            "/var/lib/\u{00A0}mantle",
            "/var/lib/\u{2028}mantle",
            "/var/lib/\u{2029}mantle",
            "/var//lib/mantle",
            "//var/lib/mantle",
            "/var/lib/mantle//",
        ];
        for bad in bad_abs_paths {
            assert!(
                matches!(
                    plan_attempt_mantle_env(&MantleHostFacts {
                        rust_cache_socket_present: false,
                        state_dir: Some(String::from(bad)),
                        ..MantleHostFacts::default()
                    }),
                    Err(MantleExecError::UnsafePath { .. })
                ),
                "expected unsafe path `{bad:?}` to be rejected"
            );
        }

        // 4. validate_mantle_target rejects backslashes.
        assert!(matches!(
            plan_query_blast_radius(&BlastRadiusInput {
                changed_paths: vec![String::from("crates/kiln-fleet/src/lib.rs")],
                rdeps_targets: Some(vec![String::from("//crates\\kiln-fleet:test")]),
            }),
            Err(MantleExecError::InvalidToken { .. })
        ));

        // 5. extract_flake_replay_record rejects flaked_then_passed == true with attempts < 2.
        let impossible_flake = alloc::format!(
            r#"{{
                "schema": "mantle.flake-replay.v1",
                "target": "//crates/kiln-fleet:test",
                "bundle_blake3": "{DIGEST_A}",
                "replay_bundle_path": "/var/lib/mantle/replays/flake-01.tar.zst",
                "attempts": 1,
                "flaked_then_passed": true
            }}"#
        );
        assert!(matches!(
            extract_flake_replay_record(&impossible_flake),
            Err(MantleExecError::InvalidFlakeReplay { .. })
        ));
    }

    #[test]
    fn flake_replay_v1_canonical_schema_fields_are_frozen() -> Result<(), String> {
        use alloc::collections::BTreeSet;
        assert_eq!(FLAKE_REPLAY_SCHEMA_V1, "mantle.flake-replay.v1");

        // 1. Minimal required-only payload locks exact required serialized keys.
        let minimal_json = alloc::format!(
            r#"{{
                "schema": "mantle.flake-replay.v1",
                "target": "//crates/kiln-fleet:test",
                "bundle_blake3": "{DIGEST_A}",
                "replay_bundle_path": "/var/lib/mantle/replays/min.tar.zst",
                "attempts": 1
            }}"#
        );
        let minimal = extract_flake_replay_record(&minimal_json).map_err(|err| {
            alloc::format!("canonical minimal mantle.flake-replay.v1 must validate: {err}")
        })?;
        let minimal_val = serde_json::to_value(&minimal)
            .map_err(|err| alloc::format!("serialize minimal record: {err}"))?;
        let minimal_keys: BTreeSet<&str> = minimal_val
            .as_object()
            .ok_or_else(|| String::from("serialized record must be JSON object"))?
            .keys()
            .map(String::as_str)
            .collect();
        let expected_minimal_keys: BTreeSet<&str> = BTreeSet::from([
            "schema",
            "target",
            "bundle_blake3",
            "replay_bundle_path",
            "attempts",
            "flaked_then_passed",
            "cockpit_index_key",
        ]);
        assert_eq!(
            minimal_keys, expected_minimal_keys,
            "minimal mantle.flake-replay.v1 serialized keys must remain frozen"
        );

        // 2. Full payload locks exact complete field set (no drift/collision with Aspen index entries).
        let full_json = alloc::format!(
            r#"{{
                "schema": "mantle.flake-replay.v1",
                "target": "//crates/kiln-fleet:test",
                "test_name": "rollout::gate_ok",
                "bundle_blake3": "{DIGEST_A}",
                "replay_bundle_path": "/var/lib/mantle/replays/full.tar.zst",
                "attempts": 2,
                "flaked_then_passed": true,
                "exit_code": 0,
                "seed": 42,
                "failure_summary": "transient socket timeout on attempt 1"
            }}"#
        );
        let full = extract_flake_replay_record(&full_json).map_err(|err| {
            alloc::format!("canonical full mantle.flake-replay.v1 must validate: {err}")
        })?;
        let full_val = serde_json::to_value(&full)
            .map_err(|err| alloc::format!("serialize full record: {err}"))?;
        let full_keys: BTreeSet<&str> = full_val
            .as_object()
            .ok_or_else(|| String::from("serialized record must be JSON object"))?
            .keys()
            .map(String::as_str)
            .collect();
        let expected_full_keys: BTreeSet<&str> = BTreeSet::from([
            "schema",
            "target",
            "test_name",
            "bundle_blake3",
            "replay_bundle_path",
            "attempts",
            "flaked_then_passed",
            "exit_code",
            "seed",
            "failure_summary",
            "cockpit_index_key",
        ]);
        assert_eq!(
            full_keys, expected_full_keys,
            "full mantle.flake-replay.v1 serialized keys must remain frozen"
        );

        // 3. Unknown fields (e.g., Aspen index fields) MUST fail closed via deny_unknown_fields.
        let with_foreign_field = alloc::format!(
            r#"{{
                "schema": "mantle.flake-replay.v1",
                "target": "//crates/kiln-fleet:test",
                "bundle_blake3": "{DIGEST_A}",
                "replay_bundle_path": "/var/lib/mantle/replays/min.tar.zst",
                "attempts": 1,
                "indexed_at_ms": 1770000000000
            }}"#
        );
        assert!(matches!(
            extract_flake_replay_record(&with_foreign_field),
            Err(MantleExecError::InvalidFlakeReplay { .. })
        ));
        Ok(())
    }

    #[test]
    fn unicode_format_chars_and_kamacite_preserves_v2_identity_are_enforced()
    -> Result<(), MantleExecError> {
        // Unicode invisible/format chars (\u{200B}, \u{FEFF}, \u{202E}) denied on paths & URIs.
        for bad in [
            "/var/lib/\u{200B}mantle",
            "/var/lib/\u{FEFF}mantle",
            "/var/lib/\u{202E}mantle",
        ] {
            assert!(matches!(
                plan_attempt_mantle_env(&MantleHostFacts {
                    state_dir: Some(String::from(bad)),
                    ..MantleHostFacts::default()
                }),
                Err(MantleExecError::UnsafePath { .. })
            ));
        }
        assert!(matches!(
            parse_direct_lan_iroh_uri(
                "zwsp",
                &alloc::format!("iroh://{EID_A}@10.0.0.1:7781\u{200B}")
            ),
            Err(MantleExecError::InvalidDirectLanEndpoint { .. })
        ));

        // Canonical Preserves v2 identity is deterministic lowercase 64-hex and detects mutations.
        let facts_a = MantleHostFacts {
            rust_cache_socket_present: true,
            rust_cache_socket_path: Some(String::from("/run/mantle-rust-cache/daemon.sock")),
            rustc_wrapper_path: Some(String::from(
                "/nix/store/abc-mantle/bin/mantle-rustc-wrapper",
            )),
            state_dir: Some(String::from("/var/lib/mantle")),
            cas_peers_path: None,
            store_prefix: Some(String::from("/nix/store")),
        };
        let digest_a1 = facts_a.canonical_preserves_v2_blake3();
        let digest_a2 = facts_a.canonical_preserves_v2_blake3();
        assert_eq!(digest_a1, digest_a2);
        assert!(kiln_types::Blake3Hex::new(&digest_a1).is_ok());

        let mut facts_b = facts_a.clone();
        facts_b.rust_cache_socket_present = false;
        assert_ne!(digest_a1, facts_b.canonical_preserves_v2_blake3());

        // Missing required field fails deserialization fail-closed.
        assert!(
            serde_json::from_str::<super::FlakeReplayRecord>(
                r#"{"schema":"mantle.flake-replay.v1"}"#
            )
            .is_err()
        );
        Ok(())
    }
}
