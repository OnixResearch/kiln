use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::File;
use std::io::Read;
use std::path::Path;

use kiln_ci_core::build::BuildEffectPlan;
use kiln_ci_core::domain::Outcome;
use kiln_ci_core::provider::{
    Blake3ContentHasher, CapabilityProfile, Operation, OperationRequest, ProviderLimits,
    ProviderRole, admit_operation,
};
use kiln_types::{
    Alias, AttemptId, CONTRACT_VERSION_V1, CandidateId, ContentId, EffectId, PipelineRevisionId,
    ProviderProfileId,
};

use crate::{InfrastructureFailure, PortFailure, PortResult, role_matches_port};

const HASH_BUFFER_BYTES: usize = 65_536;

/// Adapter-specific diagnostic labels for [`hash_bounded_file`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BoundedFileHashDiagnostics {
    pub code_prefix: &'static str,
    pub field: &'static str,
    pub subject: &'static str,
}

/// Stream-hash a regular file at an absolute path under an explicit byte bound.
pub fn hash_bounded_file(
    path: &Path,
    max_bytes: u64,
    diagnostics: BoundedFileHashDiagnostics,
) -> PortResult<ContentId> {
    let bound_code = format!("{}_bound", diagnostics.code_prefix);
    if max_bytes == 0 || !path.is_absolute() {
        return Err(PortFailure::domain(
            bound_code,
            diagnostics.field,
            format!(
                "{} hashing needs an absolute path and a positive bound",
                diagnostics.subject
            ),
        ));
    }
    let mut file = File::open(path).map_err(|_| {
        PortFailure::infrastructure(
            format!("{}_open", diagnostics.code_prefix),
            format!(
                "{} is unavailable at the admitted path",
                diagnostics.subject
            ),
        )
    })?;
    let metadata = file.metadata().map_err(|_| {
        PortFailure::infrastructure(
            format!("{}_metadata", diagnostics.code_prefix),
            format!("{} metadata is unavailable", diagnostics.subject),
        )
    })?;
    if !metadata.is_file() || metadata.len() > max_bytes {
        return Err(PortFailure::domain(
            bound_code,
            diagnostics.field,
            format!("{} is not a bounded regular file", diagnostics.subject),
        ));
    }
    let mut hasher = Blake3ContentHasher::new();
    let mut observed_bytes = 0_u64;
    let mut buffer = [0_u8; HASH_BUFFER_BYTES];
    loop {
        let count = file.read(&mut buffer).map_err(|_| {
            PortFailure::infrastructure(
                format!("{}_read", diagnostics.code_prefix),
                format!(
                    "{} could not be read for identity verification",
                    diagnostics.subject
                ),
            )
        })?;
        if count == 0 {
            break;
        }
        observed_bytes = observed_bytes
            .checked_add(u64::try_from(count).map_err(|_| {
                PortFailure::infrastructure(
                    format!("{}_count", diagnostics.code_prefix),
                    format!("{} byte count is not representable", diagnostics.subject),
                )
            })?)
            .ok_or_else(|| {
                PortFailure::infrastructure(
                    format!("{}_count", diagnostics.code_prefix),
                    format!("{} byte count overflowed", diagnostics.subject),
                )
            })?;
        if observed_bytes > max_bytes {
            return Err(PortFailure::domain(
                bound_code,
                diagnostics.field,
                format!("{} exceeds its named byte bound", diagnostics.subject),
            ));
        }
        let bytes = buffer.get(..count).ok_or_else(|| {
            PortFailure::infrastructure(
                format!("{}_buffer", diagnostics.code_prefix),
                format!(
                    "{} read exceeded the fixed hashing buffer",
                    diagnostics.subject
                ),
            )
        })?;
        hasher.update(bytes);
    }
    hasher.finalize_content_id().map_err(PortFailure::Domain)
}

/// Format a [`ContentId`] with the canonical `b3:` prefix and parse it into a contract identity.
pub fn parse_b3_identity<T, E>(
    content: &ContentId,
    parse: impl FnOnce(String) -> Result<T, E>,
    code: &str,
    field: &str,
    message: &str,
) -> PortResult<T> {
    parse_contract_label(
        &format!("b3:{}", content.as_str()),
        parse,
        code,
        field,
        message,
    )
}

/// Parse a contract string label using `parse`, mapping any failure to a domain diagnostic.
pub fn parse_contract_label<T, E>(
    value: &str,
    parse: impl FnOnce(String) -> Result<T, E>,
    code: &str,
    field: &str,
    message: &str,
) -> PortResult<T> {
    parse(value.to_string()).map_err(|_| PortFailure::domain(code, field, message))
}

/// Narrow a `usize` contract limit into `T`, returning a domain diagnostic on overflow.
pub fn try_contract_int<T: TryFrom<usize>>(
    value: usize,
    code: &str,
    field: &str,
    message: &str,
) -> PortResult<T> {
    T::try_from(value).map_err(|_| PortFailure::domain(code, field, message))
}

/// Strip the canonical `b3:` prefix from a contract identity string and parse a [`ContentId`].
pub fn content_from_b3_identity(
    identity: &str,
    code: &str,
    field: &str,
    message: &str,
) -> PortResult<ContentId> {
    let value = identity
        .strip_prefix("b3:")
        .ok_or_else(|| PortFailure::domain(code, field, message))?;
    ContentId::from_blake3_hex(value).map_err(PortFailure::Domain)
}

/// Verify that an observed content identity matches the profile-pinned expected identity.
pub fn verify_expected_identity(
    observed: &ContentId,
    expected: &ContentId,
    code: &str,
    field: &str,
    message: &str,
) -> PortResult<()> {
    if observed != expected {
        return Err(PortFailure::domain(code, field, message));
    }
    Ok(())
}

/// Pop the next scripted process output from a test runtime queue while incrementing `runs`.
pub fn pop_fixture_output<T>(
    runs: &mut usize,
    outputs: &mut VecDeque<T>,
    message: &str,
) -> PortResult<T> {
    *runs = runs.saturating_add(1);
    outputs.pop_front().ok_or_else(|| {
        PortFailure::Unknown(InfrastructureFailure {
            code: "fixture_output_missing".to_string(),
            message: message.to_string(),
        })
    })
}

/// Record a test runtime invocation and pop the next scripted output from `outputs`.
pub fn record_and_pop_fixture_output<I: Clone, O>(
    invocations: &mut Vec<I>,
    invocation: &I,
    runs: &mut usize,
    outputs: &mut VecDeque<O>,
    message: &str,
) -> PortResult<O> {
    invocations.push(invocation.clone());
    pop_fixture_output(runs, outputs, message)
}

/// Parameters for constructing a deterministic [`BuildEffectPlan`] test fixture.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub struct FixtureBuildPlanSpec<'a> {
    pub effect_id: &'a str,
    pub attempt_id: &'a str,
    pub idempotency_char: char,
    pub candidate_id: &'a str,
    pub pipeline_revision: &'a str,
    pub plan_char: char,
    pub policy_char: char,
    pub provider_profile: &'a str,
    pub required_product: &'a str,
}

/// Construct a deterministic [`BuildEffectPlan`] test fixture from `spec`.
#[doc(hidden)]
pub fn fixture_build_effect_plan(
    spec: FixtureBuildPlanSpec<'_>,
) -> kiln_types::CoreResult<BuildEffectPlan> {
    let cid = |ch: char| ContentId::from_blake3_hex(ch.to_string().repeat(64));
    Ok(BuildEffectPlan {
        effect_id: EffectId::new(spec.effect_id)?,
        attempt_id: AttemptId::new(spec.attempt_id)?,
        idempotency_key: cid(spec.idempotency_char)?,
        candidate_id: CandidateId::new(spec.candidate_id)?,
        pipeline_revision: PipelineRevisionId::new(spec.pipeline_revision)?,
        plan_identity: cid(spec.plan_char)?,
        policy_identity: cid(spec.policy_char)?,
        provider_profile: ProviderProfileId::new(spec.provider_profile)?,
        platform: Alias::new("x86_64-linux")?,
        required_products: vec![Alias::new(spec.required_product)?],
        constraints: None,
    })
}

/// Parameters for validating a provider profile's declared non-claims, capabilities, and limits.
#[derive(Clone, Debug)]
pub struct ProviderBindingExpectation<'a> {
    pub required_non_claims: &'a [String],
    pub expected_non_claims: &'a [&'static str],
    pub expected_operations: &'a BTreeSet<Operation>,
    pub expected_outcomes: &'a BTreeSet<Outcome>,
    pub expected_limits: ProviderLimits,
    pub binding_code: &'static str,
    pub binding_field: &'static str,
    pub binding_message: &'static str,
}

/// Verify that a provider's declared non-claims, operations, outcomes, and limits match
/// the adapter contract.
pub fn verify_provider_binding(
    provider: &CapabilityProfile,
    expectation: &ProviderBindingExpectation<'_>,
) -> PortResult<()> {
    let non_claims_match = expectation.required_non_claims.len()
        == expectation.expected_non_claims.len()
        && expectation
            .required_non_claims
            .iter()
            .zip(expectation.expected_non_claims.iter())
            .all(|(actual, expected)| actual == expected);
    if !non_claims_match
        || provider.operations != *expectation.expected_operations
        || provider.outcomes != *expectation.expected_outcomes
        || provider.limits != expectation.expected_limits
    {
        return Err(PortFailure::domain(
            expectation.binding_code,
            expectation.binding_field,
            expectation.binding_message,
        ));
    }
    Ok(())
}

/// Verify role compatibility and admit every operation declared by `provider`.
pub fn admit_declared_provider_operations(
    provider: &CapabilityProfile,
    role: ProviderRole,
) -> PortResult<()> {
    role_matches_port(provider, role)?;
    for operation in &provider.operations {
        admit_operation(
            provider,
            &OperationRequest {
                contract_version: CONTRACT_VERSION_V1,
                selected_profile: provider.profile_id.clone(),
                role,
                operation: *operation,
                request_bytes: 0,
                required_outcomes: provider.outcomes.clone(),
            },
        )?;
    }
    Ok(())
}

/// Look up a recorded effect observation or return a domain-missing diagnostic.
pub fn observe_recorded_effect<R, O>(
    records: &BTreeMap<EffectId, R>,
    effect_id: &EffectId,
    extract: impl FnOnce(&R) -> O,
    code: &str,
    field: &str,
    message: &str,
) -> PortResult<O> {
    records
        .get(effect_id)
        .map(extract)
        .ok_or_else(|| PortFailure::domain(code, field, message))
}

/// Diagnostic labels for [`reconcile_recorded_effect`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReconcileDiagnostics {
    pub missing_code: &'static str,
    pub conflict_code: &'static str,
    pub field: &'static str,
    pub missing_message: &'static str,
    pub conflict_message: &'static str,
}

/// Reconcile a recorded effect against an expected plan and lowered request.
pub fn reconcile_recorded_effect<R, O>(
    records: &BTreeMap<EffectId, R>,
    effect_id: &EffectId,
    matches: impl FnOnce(&R) -> bool,
    extract: impl FnOnce(&R) -> O,
    diagnostics: ReconcileDiagnostics,
) -> PortResult<O> {
    let record = records.get(effect_id).ok_or_else(|| {
        PortFailure::domain(
            diagnostics.missing_code,
            diagnostics.field,
            diagnostics.missing_message,
        )
    })?;
    if !matches(record) {
        return Err(PortFailure::domain(
            diagnostics.conflict_code,
            diagnostics.field,
            diagnostics.conflict_message,
        ));
    }
    Ok(extract(record))
}

/// Classify whether a `bounded_exec::RunError` occurred after the child process may have started.
#[macro_export]
macro_rules! bounded_exec_may_have_started {
    ($error:expr) => {{
        match $error {
            ::bounded_exec::RunError::InvalidLimits(_)
            | ::bounded_exec::RunError::EmptyProgram
            | ::bounded_exec::RunError::ProgramNotAbsolute
            | ::bounded_exec::RunError::EmptyCurrentDirectory
            | ::bounded_exec::RunError::CurrentDirectoryNotAbsolute
            | ::bounded_exec::RunError::DuplicateEnvironmentName
            | ::bounded_exec::RunError::InputLimitExceeded
            | ::bounded_exec::RunError::Io {
                operation: ::bounded_exec::Operation::Spawn,
                ..
            } => false,
            ::bounded_exec::RunError::MissingPipe(_)
            | ::bounded_exec::RunError::Io { .. }
            | ::bounded_exec::RunError::CaptureCountOverflow(_)
            | ::bounded_exec::RunError::WorkerDisconnected(_)
            | ::bounded_exec::RunError::WorkerPanicked(_)
            | ::bounded_exec::RunError::WorkerTeardownTimedOut(_)
            | ::bounded_exec::RunError::ChildTeardownTimedOut
            | ::bounded_exec::RunError::ProcessIdentifierOverflow => true,
        }
    }};
}

/// Execute a clear-environment, null-stdin, process-group `bounded_exec` invocation and map
/// its outcome into the adapter's process-output enum.
#[macro_export]
macro_rules! execute_bounded_clear_process {
    (
        simple,
        output_type: $output_ty:ident,
        invocation: $invocation:expr,
        cancellation: $cancellation:expr,
        policy_code: $policy_code:expr,
        policy_field: $policy_field:expr,
        policy_message: $policy_message:expr,
        start_code: $start_code:expr,
        start_message: $start_message:expr $(,)?
    ) => {{
        let invocation = $invocation;
        let outcome_policy =
            ::bounded_exec::OutcomePolicy::new(vec![0_i32], true, true).map_err(|_| {
                $crate::PortFailure::domain($policy_code, $policy_field, $policy_message)
            })?;
        let request = ::bounded_exec::RunRequest {
            command: ::bounded_exec::CommandSpec {
                program: invocation.program.clone(),
                args: invocation.args.clone(),
                current_dir: invocation.current_dir.clone(),
                environment_mode: ::bounded_exec::EnvironmentMode::Clear,
                environment: invocation.environment.clone(),
                input: ::bounded_exec::Input::Null,
            },
            limits: invocation.limits,
            termination_scope: ::bounded_exec::TerminationScope::ProcessGroup,
            outcome_policy,
        };
        let output = match $cancellation {
            Some(cancellation) => ::bounded_exec::run_with_cancellation(request, cancellation),
            None => ::bounded_exec::run(request),
        };
        match output {
            Ok(output) => match output.disposition {
                ::bounded_exec::Disposition::Succeeded
                | ::bounded_exec::Disposition::ExitFailed => Ok($output_ty::Exited {
                    process_status: output.exit_code,
                    stdout: output.stdout.bytes,
                    stderr: output.stderr.bytes,
                }),
                ::bounded_exec::Disposition::TimedOut => Ok($output_ty::TimedOut),
                ::bounded_exec::Disposition::Cancelled => Ok($output_ty::Cancelled),
                ::bounded_exec::Disposition::OutputLimitExceeded(_) => {
                    Ok($output_ty::OutputLimitExceeded)
                }
            },
            Err(error) if $crate::bounded_exec_may_have_started!(&error) => Ok($output_ty::Unknown),
            Err(_error) => Err($crate::PortFailure::infrastructure(
                $start_code,
                $start_message,
            )),
        }
    }};
    (
        captured,
        output_type: $output_ty:ident,
        invocation: $invocation:expr,
        cancellation: $cancellation:expr,
        policy_code: $policy_code:expr,
        policy_field: $policy_field:expr,
        policy_message: $policy_message:expr,
        start_code: $start_code:expr,
        start_message: $start_message:expr $(,)?
    ) => {{
        let invocation = $invocation;
        let outcome_policy =
            ::bounded_exec::OutcomePolicy::new(vec![0_i32], true, true).map_err(|_| {
                $crate::PortFailure::domain($policy_code, $policy_field, $policy_message)
            })?;
        let request = ::bounded_exec::RunRequest {
            command: ::bounded_exec::CommandSpec {
                program: invocation.program.clone(),
                args: invocation.args.clone(),
                current_dir: invocation.current_dir.clone(),
                environment_mode: ::bounded_exec::EnvironmentMode::Clear,
                environment: invocation.environment.clone(),
                input: ::bounded_exec::Input::Null,
            },
            limits: invocation.limits,
            termination_scope: ::bounded_exec::TerminationScope::ProcessGroup,
            outcome_policy,
        };
        let output = match $cancellation {
            Some(cancellation) => ::bounded_exec::run_with_cancellation(request, cancellation),
            None => ::bounded_exec::run(request),
        };
        match output {
            Ok(output) => match output.disposition {
                ::bounded_exec::Disposition::Succeeded
                | ::bounded_exec::Disposition::ExitFailed => Ok($output_ty::Exited {
                    process_status: output.exit_code,
                    stdout: output.stdout.bytes,
                    stderr: output.stderr.bytes,
                }),
                ::bounded_exec::Disposition::TimedOut => Ok($output_ty::TimedOut {
                    stdout: output.stdout.bytes,
                    stderr: output.stderr.bytes,
                }),
                ::bounded_exec::Disposition::Cancelled => Ok($output_ty::Cancelled {
                    stdout: output.stdout.bytes,
                    stderr: output.stderr.bytes,
                }),
                ::bounded_exec::Disposition::OutputLimitExceeded(_) => {
                    Ok($output_ty::OutputLimitExceeded {
                        stdout: output.stdout.bytes,
                        stderr: output.stderr.bytes,
                    })
                }
            },
            Err(error) if $crate::bounded_exec_may_have_started!(&error) => Ok($output_ty::Unknown),
            Err(_error) => Err($crate::PortFailure::infrastructure(
                $start_code,
                $start_message,
            )),
        }
    }};
    (
        captured_with_signal,
        output_type: $output_ty:ident,
        invocation: $invocation:expr,
        cancellation: $cancellation:expr,
        policy_code: $policy_code:expr,
        policy_field: $policy_field:expr,
        policy_message: $policy_message:expr,
        start_code: $start_code:expr,
        start_message: $start_message:expr $(,)?
    ) => {{
        let invocation = $invocation;
        let outcome_policy =
            ::bounded_exec::OutcomePolicy::new(vec![0_i32], true, true).map_err(|_| {
                $crate::PortFailure::domain($policy_code, $policy_field, $policy_message)
            })?;
        let request = ::bounded_exec::RunRequest {
            command: ::bounded_exec::CommandSpec {
                program: invocation.program.clone(),
                args: invocation.args.clone(),
                current_dir: invocation.current_dir.clone(),
                environment_mode: ::bounded_exec::EnvironmentMode::Clear,
                environment: invocation.environment.clone(),
                input: ::bounded_exec::Input::Null,
            },
            limits: invocation.limits,
            termination_scope: ::bounded_exec::TerminationScope::ProcessGroup,
            outcome_policy,
        };
        let output = match $cancellation {
            Some(cancellation) => ::bounded_exec::run_with_cancellation(request, cancellation),
            None => ::bounded_exec::run(request),
        };
        match output {
            Ok(output) => match output.disposition {
                ::bounded_exec::Disposition::Succeeded
                | ::bounded_exec::Disposition::ExitFailed => Ok($output_ty::Exited {
                    process_status: output.exit_code,
                    signal: output.signal,
                    stdout: output.stdout.bytes,
                    stderr: output.stderr.bytes,
                }),
                ::bounded_exec::Disposition::TimedOut => Ok($output_ty::TimedOut {
                    stdout: output.stdout.bytes,
                    stderr: output.stderr.bytes,
                }),
                ::bounded_exec::Disposition::Cancelled => Ok($output_ty::Cancelled {
                    stdout: output.stdout.bytes,
                    stderr: output.stderr.bytes,
                }),
                ::bounded_exec::Disposition::OutputLimitExceeded(_) => {
                    Ok($output_ty::OutputLimitExceeded {
                        stdout: output.stdout.bytes,
                        stderr: output.stderr.bytes,
                    })
                }
            },
            Err(error) if $crate::bounded_exec_may_have_started!(&error) => Ok($output_ty::Unknown),
            Err(_error) => Err($crate::PortFailure::infrastructure(
                $start_code,
                $start_message,
            )),
        }
    }};
}

/// Construct standard deterministic build-adapter test limits while allowing adapter-specific
/// limit fields to be supplied inline.
#[macro_export]
macro_rules! standard_test_build_limits {
    (
        $ty:ident,
        max_in_flight: $max_in_flight:expr,
        max_logs: $max_logs:expr,
        $($extra_field:ident : $extra_value:expr),* $(,)?
    ) => {{
        $ty {
            max_required_products: 8,
            max_products: 8,
            max_logs: $max_logs,
            max_request_bytes: 1_048_576,
            max_result_bytes: 1_048_576,
            max_stderr_bytes: 65_536,
            max_log_bytes: 65_536,
            max_executable_bytes: 268_435_456,
            max_in_flight: $max_in_flight,
            stdin_max_bytes: 1,
            timeout_milliseconds: 30_000,
            poll_interval_milliseconds: 5,
            teardown_timeout_milliseconds: 1_000,
            $($extra_field: $extra_value,)*
        }
    }};
}

/// Construct a deterministic test `StoreObjectFacts` fixture when `enabled` is true.
#[macro_export]
macro_rules! fixture_store_object_facts {
    ($enabled:expr, $ch:expr, $size:expr) => {{
        Ok(($enabled).then(|| ::kiln_nix_store::nar::StoreObjectFacts {
            nar_sha256: $ch.repeat(64),
            nar_size: $size,
            references: Vec::new(),
            matches: Vec::new(),
            complete: true,
        }))
    }};
}
