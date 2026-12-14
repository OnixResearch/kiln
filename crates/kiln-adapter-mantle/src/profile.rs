use std::path::PathBuf;

use kiln_ci_core::provider::{
    CapabilityProfile, ProviderLimits, ProviderRole, build_provider_operations,
    standard_provider_outcomes,
};
use kiln_provider_api::{
    PortFailure, PortResult, ProviderBindingExpectation, admit_declared_provider_operations,
    verify_provider_binding,
};
use kiln_types::{CONTRACT_VERSION_V1, ContentId, ExternalRef, ProviderProfileId};
use serde::{Deserialize, Serialize};

use crate::wire::{
    NATIVE_REPORT_SCHEMA, OBSERVATION_SCHEMA, RECEIPT_SCHEMA, REQUEST_SCHEMA, REQUIRED_NON_CLAIMS,
};

// r[impl kiln.mantle.cohort_refresh]
// r[impl kiln.mantle.cohort_refresh.contract]
// r[impl kiln.mantle.cohort_refresh.identity]
pub const PINNED_MANTLE_SOURCE: &str = "ssh://git@github.com/OnixResearch/mantle.git";
pub const PINNED_MANTLE_REVISION: &str = "d75158b00b080535f2ffea12430665ca3d57ea82";
pub const PINNED_MANTLE_CONTRACT_LICENSE: &str = "MIT OR Apache-2.0";
pub const PINNED_MANTLE_CLI_LICENSE: &str = "AGPL-3.0-or-later";
pub const PINNED_MANTLE_PLATFORM: &str = "x86_64-linux";
pub const PINNED_MANTLE_COMMAND: &str = "build";
pub const PINNED_MANTLE_EXECUTABLE_PATH: &str =
    "/nix/store/7h26x5gxihsba9i4hsvmd0b5v2m5z7zl-mantle-0.1.0/bin/mantle";
pub const PINNED_MANTLE_EXECUTABLE_BLAKE3: &str =
    "f04277507402681d4deb02181f1dbe16877db548f4fa1dbd166c19d6879ea45e";
pub const PINNED_BOUNDED_EXEC_SOURCE: &str =
    "https://git.onix.computer/z2CpqLFpdP36fZXYUK5ZNWxMibpCo.git";
pub const PINNED_BOUNDED_EXEC_REVISION: &str = "29dac88ecded94457572db3fdfaaaab95fa91525";
pub const PINNED_BOUNDED_EXEC_LICENSE: &str = "AGPL-3.0-or-later";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MantleAdapterLimits {
    pub max_required_products: usize,
    pub max_products: usize,
    pub max_logs: usize,
    pub max_metrics: usize,
    pub max_request_bytes: usize,
    pub max_result_bytes: usize,
    pub max_stderr_bytes: usize,
    pub max_log_bytes: usize,
    pub max_executable_bytes: u64,
    pub max_plan_bytes: u64,
    pub max_store_identity_bytes: u64,
    pub max_in_flight: usize,
    pub stdin_max_bytes: usize,
    pub timeout_milliseconds: u64,
    pub poll_interval_milliseconds: u64,
    pub teardown_timeout_milliseconds: u64,
}

impl MantleAdapterLimits {
    /// Common baseline host Mantle adapter limits; callers override task-specific
    /// output size and timeout bounds via struct-update syntax.
    #[must_use]
    pub const fn host_defaults() -> Self {
        Self {
            max_required_products: 32,
            max_products: 64,
            max_logs: 64,
            max_metrics: 64,
            max_request_bytes: 1_048_576,
            max_result_bytes: 2 * 1024 * 1024,
            max_stderr_bytes: 256 * 1024,
            max_log_bytes: 1024 * 1024,
            max_executable_bytes: 256 * 1024 * 1024,
            max_plan_bytes: 1024 * 1024,
            max_store_identity_bytes: 64 * 1024,
            max_in_flight: 4,
            stdin_max_bytes: 1,
            timeout_milliseconds: 120_000,
            poll_interval_milliseconds: 10,
            teardown_timeout_milliseconds: 2_000,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MantleAdmissionMode {
    /// Enforce the repository-pinned contract cohort revision and executable binding.
    PinnedCohort,
    /// Enforce exact runtime file identities, schemas, capabilities, non-claims,
    /// absolute paths, and bounds for an operator-installed host Mantle binary.
    OperatorHost,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MantleRuntimeBinding {
    pub executable_path: PathBuf,
    pub executable_identity: ContentId,
    pub plan_path: PathBuf,
    pub plan_identity: ContentId,
    pub policy_identity: ContentId,
    /// Logical store prefix used for derivation and artifact identities.
    pub store_prefix: PathBuf,
    /// Physical export directory where Mantle materializes store objects.
    pub store_path: PathBuf,
    pub state_path: PathBuf,
    pub store_identity_path: PathBuf,
    pub builder_identity: ContentId,
    pub worker_identity: ContentId,
    pub store_identity: ContentId,
    /// Optional explicit bubblewrap executable passed as `SNIX_BUILD_BWRAP`
    /// under `EnvironmentMode::Clear` for live host sandboxed builds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bwrap_executable: Option<PathBuf>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MantleProfile {
    pub source: String,
    pub revision: String,
    pub contract_license: String,
    pub cli_license: String,
    pub bounded_exec_source: String,
    pub bounded_exec_revision: String,
    pub bounded_exec_license: String,
    pub request_schema: String,
    pub observation_schema: String,
    pub receipt_schema: String,
    pub native_report_schema: String,
    pub command: String,
    pub platform: String,
    pub provider: CapabilityProfile,
    pub runtime: MantleRuntimeBinding,
    pub limits: MantleAdapterLimits,
    pub required_non_claims: Vec<String>,
}

impl MantleProfile {
    pub fn pinned(
        profile_id: ProviderProfileId,
        runtime: MantleRuntimeBinding,
        limits: MantleAdapterLimits,
    ) -> PortResult<Self> {
        Ok(Self {
            source: PINNED_MANTLE_SOURCE.to_string(),
            revision: PINNED_MANTLE_REVISION.to_string(),
            contract_license: PINNED_MANTLE_CONTRACT_LICENSE.to_string(),
            cli_license: PINNED_MANTLE_CLI_LICENSE.to_string(),
            bounded_exec_source: PINNED_BOUNDED_EXEC_SOURCE.to_string(),
            bounded_exec_revision: PINNED_BOUNDED_EXEC_REVISION.to_string(),
            bounded_exec_license: PINNED_BOUNDED_EXEC_LICENSE.to_string(),
            request_schema: REQUEST_SCHEMA.to_string(),
            observation_schema: OBSERVATION_SCHEMA.to_string(),
            receipt_schema: RECEIPT_SCHEMA.to_string(),
            native_report_schema: NATIVE_REPORT_SCHEMA.to_string(),
            command: PINNED_MANTLE_COMMAND.to_string(),
            platform: PINNED_MANTLE_PLATFORM.to_string(),
            provider: CapabilityProfile {
                contract_version: CONTRACT_VERSION_V1,
                profile_id,
                role: ProviderRole::Build,
                namespace: ExternalRef::new("mantle", "build-provider", PINNED_MANTLE_REVISION)?,
                operations: build_provider_operations(),
                outcomes: standard_provider_outcomes(),
                limits: ProviderLimits {
                    max_request_bytes: limits.max_request_bytes,
                    max_result_bytes: limits.max_result_bytes,
                    max_in_flight: limits.max_in_flight,
                },
            },
            runtime,
            limits,
            required_non_claims: REQUIRED_NON_CLAIMS
                .iter()
                .map(|value| (*value).to_string())
                .collect(),
        })
    }

    /// Construct a Mantle build profile for an operator-installed host binary.
    /// Runtime file identities, schemas, capabilities, non-claims, absolute paths,
    /// and bounds remain strictly enforced by `admit_profile_with_mode(..., OperatorHost)`.
    pub fn operator_host(
        profile_id: ProviderProfileId,
        revision: impl Into<String>,
        runtime: MantleRuntimeBinding,
        limits: MantleAdapterLimits,
    ) -> PortResult<Self> {
        let revision = revision.into();
        if revision.trim().is_empty() {
            return Err(PortFailure::domain(
                "mantle_profile_revision",
                "mantle.profile.revision",
                "Mantle operator-host profile requires a non-empty revision label",
            ));
        }
        Ok(Self {
            source: PINNED_MANTLE_SOURCE.to_string(),
            revision: revision.clone(),
            contract_license: PINNED_MANTLE_CONTRACT_LICENSE.to_string(),
            cli_license: PINNED_MANTLE_CLI_LICENSE.to_string(),
            bounded_exec_source: PINNED_BOUNDED_EXEC_SOURCE.to_string(),
            bounded_exec_revision: PINNED_BOUNDED_EXEC_REVISION.to_string(),
            bounded_exec_license: PINNED_BOUNDED_EXEC_LICENSE.to_string(),
            request_schema: REQUEST_SCHEMA.to_string(),
            observation_schema: OBSERVATION_SCHEMA.to_string(),
            receipt_schema: RECEIPT_SCHEMA.to_string(),
            native_report_schema: NATIVE_REPORT_SCHEMA.to_string(),
            command: PINNED_MANTLE_COMMAND.to_string(),
            platform: PINNED_MANTLE_PLATFORM.to_string(),
            provider: CapabilityProfile {
                contract_version: CONTRACT_VERSION_V1,
                profile_id,
                role: ProviderRole::Build,
                namespace: ExternalRef::new("mantle", "build-provider", &revision)?,
                operations: build_provider_operations(),
                outcomes: standard_provider_outcomes(),
                limits: ProviderLimits {
                    max_request_bytes: limits.max_request_bytes,
                    max_result_bytes: limits.max_result_bytes,
                    max_in_flight: limits.max_in_flight,
                },
            },
            runtime,
            limits,
            required_non_claims: REQUIRED_NON_CLAIMS
                .iter()
                .map(|value| (*value).to_string())
                .collect(),
        })
    }
}

// r[impl kiln.mantle.profile] r[impl kiln.mantle.nonclaims]
pub fn admit_profile(profile: &MantleProfile) -> PortResult<()> {
    admit_profile_with_mode(profile, MantleAdmissionMode::PinnedCohort)
}

pub fn admit_profile_with_mode(
    profile: &MantleProfile,
    mode: MantleAdmissionMode,
) -> PortResult<()> {
    if profile.request_schema != REQUEST_SCHEMA
        || profile.observation_schema != OBSERVATION_SCHEMA
        || profile.receipt_schema != RECEIPT_SCHEMA
        || profile.native_report_schema != NATIVE_REPORT_SCHEMA
        || profile.command != PINNED_MANTLE_COMMAND
        || profile.platform != PINNED_MANTLE_PLATFORM
    {
        return Err(PortFailure::domain(
            "mantle_profile_cohort",
            "mantle.profile",
            "Mantle profile differs from the admitted schema, command, or platform",
        ));
    }
    match mode {
        MantleAdmissionMode::PinnedCohort => {
            if profile.source != PINNED_MANTLE_SOURCE
                || profile.revision != PINNED_MANTLE_REVISION
                || profile.contract_license != PINNED_MANTLE_CONTRACT_LICENSE
                || profile.cli_license != PINNED_MANTLE_CLI_LICENSE
                || profile.bounded_exec_source != PINNED_BOUNDED_EXEC_SOURCE
                || profile.bounded_exec_revision != PINNED_BOUNDED_EXEC_REVISION
                || profile.bounded_exec_license != PINNED_BOUNDED_EXEC_LICENSE
            {
                return Err(PortFailure::domain(
                    "mantle_profile_cohort",
                    "mantle.profile",
                    "Mantle profile differs from the pinned contract cohort",
                ));
            }
            if profile.runtime.executable_path != *PINNED_MANTLE_EXECUTABLE_PATH
                || profile.runtime.executable_identity.as_str() != PINNED_MANTLE_EXECUTABLE_BLAKE3
            {
                return Err(PortFailure::domain(
                    "mantle_profile_binding",
                    "mantle.profile",
                    "Mantle profile identities, capabilities, or non-claims differ from the cohort",
                ));
            }
        }
        MantleAdmissionMode::OperatorHost => {
            if profile.source.trim().is_empty() || profile.revision.trim().is_empty() {
                return Err(PortFailure::domain(
                    "mantle_profile_cohort",
                    "mantle.profile",
                    "Mantle operator-host profile requires non-empty source and revision",
                ));
            }
        }
    }
    verify_provider_binding(
        &profile.provider,
        &ProviderBindingExpectation {
            required_non_claims: &profile.required_non_claims,
            expected_non_claims: &REQUIRED_NON_CLAIMS,
            expected_operations: &build_provider_operations(),
            expected_outcomes: &standard_provider_outcomes(),
            expected_limits: ProviderLimits {
                max_request_bytes: profile.limits.max_request_bytes,
                max_result_bytes: profile.limits.max_result_bytes,
                max_in_flight: profile.limits.max_in_flight,
            },
            binding_code: "mantle_profile_binding",
            binding_field: "mantle.profile",
            binding_message: "Mantle profile identities, capabilities, or non-claims differ from the cohort",
        },
    )?;
    validate_paths(profile)?;
    validate_limits(profile.limits)?;
    admit_declared_provider_operations(&profile.provider, ProviderRole::Build)
}

pub(crate) fn require_absolute_paths(
    paths: &[&std::path::Path],
    code: &str,
    field: &str,
    message: &str,
) -> PortResult<()> {
    if paths.iter().any(|path| !path.is_absolute()) {
        return Err(PortFailure::domain(code, field, message));
    }
    Ok(())
}

fn validate_paths(profile: &MantleProfile) -> PortResult<()> {
    let runtime = &profile.runtime;
    let mut paths = vec![
        runtime.executable_path.as_path(),
        runtime.plan_path.as_path(),
        runtime.store_prefix.as_path(),
        runtime.store_path.as_path(),
        runtime.state_path.as_path(),
        runtime.store_identity_path.as_path(),
    ];
    if let Some(bwrap) = runtime.bwrap_executable.as_deref() {
        paths.push(bwrap);
    }
    require_absolute_paths(
        &paths,
        "mantle_profile_path",
        "mantle.profile.runtime",
        "Mantle executable, plan, store prefix, store, state, and bwrap paths must be absolute",
    )
}

fn validate_limits(limits: MantleAdapterLimits) -> PortResult<()> {
    if limits.max_required_products == 0
        || limits.max_required_products > crate::wire::MAXIMUM_REQUIRED_PRODUCTS
        || limits.max_products < limits.max_required_products
        || limits.max_products > crate::wire::MAXIMUM_PRODUCTS
        || limits.max_logs == 0
        || limits.max_logs > crate::wire::MAXIMUM_LOGS
        || limits.max_metrics == 0
        || limits.max_metrics < crate::mapping::NATIVE_REPORT_METRIC_COUNT
        || limits.max_metrics > crate::wire::MAXIMUM_METRICS
        || limits.max_request_bytes == 0
        || limits.max_result_bytes == 0
        || limits.max_stderr_bytes == 0
        || limits.max_log_bytes == 0
        || limits.max_executable_bytes == 0
        || limits.max_plan_bytes == 0
        || limits.max_store_identity_bytes == 0
        || limits.max_in_flight == 0
        || limits.stdin_max_bytes == 0
        || limits.timeout_milliseconds == 0
        || limits.poll_interval_milliseconds == 0
        || limits.poll_interval_milliseconds > limits.timeout_milliseconds
        || limits.teardown_timeout_milliseconds == 0
    {
        return Err(PortFailure::domain(
            "mantle_profile_limit",
            "mantle.profile.limits",
            "Mantle limits are zero, inconsistent, or exceed the contract",
        ));
    }
    Ok(())
}
