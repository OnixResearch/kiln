use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use bounded_exec::ExecutionLimits;
use kiln_ci_core::build::{
    BuildEffectPlan, BuildEvaluationObservation, BuildEvaluationOutcome, BuildInputObservation,
    BuildLogChunk, BuildLogReadRequest, BuildRebuildObservation, BuildStoreObjectObservation,
    RebuildCheck, admit_build_evaluation,
};
use kiln_types::{ContentId, Diagnostic, EffectId};
use kiln_nix_store::derivation::{DerivationBounds, ExpectedOutput, admit};
use kiln_nix_store::nar::{NarBounds, input_closure_identity};
use kiln_provider_api::{BuildPort, InfrastructureFailure, PortFailure, PortResult};

use crate::mapping::{
    NormalizedBuild, gc_root_directory, log_identity, lower_request, normalize_realisation,
    shell_outcome,
};
use crate::profile::{NixBuildProfile, PINNED_NIX_CONFIG, admit_native_store_root, admit_profile};
use crate::runtime::{NixBuildProcessOutput, NixBuildRuntime, ProcessInvocation};
use crate::wire::{BuildRequest, parse_realisation_roots};

#[derive(Clone, Debug, Eq, PartialEq)]
struct BuildRecord {
    plan: BuildEffectPlan,
    request: BuildRequest,
    observation: BuildEvaluationObservation,
    gc_root: PathBuf,
    log: Option<(ContentId, Vec<u8>)>,
}

#[derive(Debug)]
pub struct NixBuildAdapter<R> {
    profile: NixBuildProfile,
    runtime: R,
    builds: BTreeMap<EffectId, BuildRecord>,
}

impl<R: NixBuildRuntime> NixBuildAdapter<R> {
    pub fn new(profile: NixBuildProfile, runtime: R) -> PortResult<Self> {
        admit_profile(&profile)?;
        admit_native_store_root(profile.runtime.store_root.as_deref())?;
        verify_runtime(&profile, &runtime)?;
        Ok(Self {
            profile,
            runtime,
            builds: BTreeMap::new(),
        })
    }

    #[must_use]
    pub fn profile_binding(&self) -> &NixBuildProfile {
        &self.profile
    }

    #[must_use]
    pub fn runtime(&self) -> &R {
        &self.runtime
    }

    pub fn runtime_mut(&mut self) -> &mut R {
        &mut self.runtime
    }

    #[must_use]
    pub fn into_runtime(self) -> R {
        self.runtime
    }

    pub fn restore(
        &mut self,
        plan: &BuildEffectPlan,
        observation: &BuildEvaluationObservation,
    ) -> PortResult<()> {
        let request = lower_request(&self.profile, plan)?;
        let gc_root = gc_root_directory(&self.profile, &plan.effect_id)?;
        admit_build_evaluation(plan, observation)?;
        if let Some(record) = self.builds.get(&plan.effect_id) {
            if record.plan == *plan
                && record.request == request
                && record.observation == *observation
            {
                return Ok(());
            }
            return Err(domain(
                "nix_restore_conflict",
                "nix.build",
                "Restored Nix build conflicts with the recorded request",
            ));
        }
        self.builds.insert(
            plan.effect_id.clone(),
            BuildRecord {
                plan: plan.clone(),
                request,
                observation: observation.clone(),
                gc_root,
                log: None,
            },
        );
        Ok(())
    }

    /// Removes the run-scoped GC roots for an admitted build.
    ///
    /// Call only after the product set has been handed to durable downstream
    /// state. The operation is idempotent.
    // r[impl kiln.nix_build.retention]
    pub fn release_output_roots(&mut self, effect_id: &EffectId) -> PortResult<()> {
        let record = self.builds.get(effect_id).ok_or_else(|| {
            domain(
                "nix_build_missing",
                "nix.build",
                "Nix GC-root release names an unknown build",
            )
        })?;
        let gc_root = record.gc_root.clone();
        self.runtime
            .cleanup_gc_root_directory(&gc_root, self.profile.limits.max_gc_roots)
    }

    // r[impl kiln.nix_build.execution] r[impl kiln.nix_build.preflight]
    pub fn preflight(&mut self) -> PortResult<()> {
        let invocation = preflight_invocation(&self.profile);
        match self.runtime.run(&invocation)? {
            NixBuildProcessOutput::Exited {
                process_status: Some(0),
                ..
            } => Ok(()),
            NixBuildProcessOutput::Exited {
                process_status: Some(_),
                stderr,
                ..
            } => Err(domain(
                "nix_preflight_failed",
                "nix.preflight",
                &format!(
                    "Nix local-input preflight failed: {}",
                    String::from_utf8_lossy(&stderr)
                ),
            )),
            NixBuildProcessOutput::Exited {
                process_status: None,
                ..
            } => Err(domain(
                "nix_preflight_signalled",
                "nix.preflight",
                "Nix local-input preflight ended without a process status",
            )),
            NixBuildProcessOutput::TimedOut { .. } => {
                Err(PortFailure::TimedOut(InfrastructureFailure {
                    code: "nix_preflight_timeout".to_string(),
                    message: "Nix local-input preflight timed out".to_string(),
                }))
            }
            NixBuildProcessOutput::Cancelled { .. } => {
                Err(PortFailure::Cancelled(InfrastructureFailure {
                    code: "nix_preflight_cancelled".to_string(),
                    message: "Nix local-input preflight was cancelled".to_string(),
                }))
            }
            NixBuildProcessOutput::OutputLimitExceeded { .. } => Err(domain(
                "nix_preflight_output",
                "nix.preflight",
                "Nix local-input preflight exceeded its output bound",
            )),
            NixBuildProcessOutput::Unknown => Err(PortFailure::Unknown(InfrastructureFailure {
                code: "nix_preflight_unknown".to_string(),
                message: "Nix local-input preflight outcome is ambiguous".to_string(),
            })),
        }
    }

    fn dispatch_inner(
        &mut self,
        plan: &BuildEffectPlan,
        cancellation: Option<&AtomicBool>,
    ) -> PortResult<BuildEvaluationObservation> {
        // r[impl kiln.nix_build.reconciliation]
        let request = lower_request(&self.profile, plan)?;
        if let Some(record) = self.builds.get(&plan.effect_id) {
            if record.plan != *plan || record.request != request {
                return Err(domain(
                    "nix_build_conflict",
                    "nix.build",
                    "Repeated Nix build differs from the recorded request",
                ));
            }
            return Ok(record.observation.clone());
        }
        let unknown_count = self
            .builds
            .values()
            .filter(|record| record.observation.outcome == BuildEvaluationOutcome::Unknown)
            .count();
        if unknown_count >= self.profile.limits.max_in_flight {
            return Err(PortFailure::Retryable(InfrastructureFailure {
                code: "nix_in_flight_bound".to_string(),
                message: "Nix adapter reached its unknown build bound".to_string(),
            }));
        }
        validate_profile_derivation(&self.profile, &self.runtime)?;
        verify_runtime(&self.profile, &self.runtime)?;
        let encoded_request = serde_json::to_vec(&request).map_err(|_| {
            infrastructure(
                "nix_request_encoding",
                "Nix request could not be encoded for its byte-bound check",
            )
        })?;
        if encoded_request.len() > self.profile.limits.max_request_bytes {
            return Err(domain(
                "nix_request_bound",
                "nix.request",
                "Nix request exceeds the selected profile bound",
            ));
        }
        let gc_root = gc_root_directory(&self.profile, &plan.effect_id)?;
        self.runtime
            .prepare_gc_root_directory(&self.profile.runtime.gc_root_base)?;
        self.runtime
            .cleanup_gc_root_directory(&gc_root, self.profile.limits.max_gc_roots)?;
        self.runtime.prepare_gc_root_directory(&gc_root)?;
        let invocation = invocation(&self.profile, &gc_root);
        let output = match cancellation {
            Some(cancellation) => self
                .runtime
                .run_with_cancellation(&invocation, cancellation)?,
            None => self.runtime.run(&invocation)?,
        };
        let normalized = interpret_output(
            &self.profile,
            plan,
            &request,
            output,
            &gc_root,
            &mut self.runtime,
        )?;
        admit_build_evaluation(plan, &normalized.observation)?;
        let observation = normalized.observation.clone();
        self.builds.insert(
            plan.effect_id.clone(),
            BuildRecord {
                plan: plan.clone(),
                request,
                observation: observation.clone(),
                gc_root,
                log: Some((normalized.log_identity, normalized.log)),
            },
        );
        Ok(observation)
    }
}

impl<R: NixBuildRuntime> BuildPort for NixBuildAdapter<R> {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile {
        &self.profile.provider
    }

    fn dispatch(&mut self, plan: &BuildEffectPlan) -> PortResult<BuildEvaluationObservation> {
        self.dispatch_inner(plan, None)
    }

    fn dispatch_with_cancellation(
        &mut self,
        plan: &BuildEffectPlan,
        cancellation: &AtomicBool,
    ) -> PortResult<BuildEvaluationObservation> {
        self.dispatch_inner(plan, Some(cancellation))
    }

    fn observe(&mut self, effect_id: &EffectId) -> PortResult<BuildEvaluationObservation> {
        self.builds
            .get(effect_id)
            .map(|record| record.observation.clone())
            .ok_or_else(|| {
                domain(
                    "nix_build_missing",
                    "nix.build",
                    "Nix build has no recorded observation",
                )
            })
    }

    fn read_log(&mut self, request: &BuildLogReadRequest) -> PortResult<BuildLogChunk> {
        if request.max_bytes == 0 || request.max_bytes > self.profile.limits.max_log_bytes {
            return Err(domain(
                "nix_log_bound",
                "nix.log.max_bytes",
                "Nix log request exceeds the profile byte bound",
            ));
        }
        let record = self.builds.get(&request.effect_id).ok_or_else(|| {
            domain(
                "nix_build_missing",
                "nix.build",
                "Nix log request names an unknown build",
            )
        })?;
        let Some((identity, bytes)) = record.log.as_ref() else {
            return Err(domain(
                "nix_log_unavailable",
                "nix.log",
                "Nix log bytes are unavailable after an observation-only restore",
            ));
        };
        if *identity != request.log_identity {
            return Err(domain(
                "nix_log_identity",
                "nix.log.identity",
                "Nix log identity is not bound to this build",
            ));
        }
        let end = request
            .offset
            .saturating_add(request.max_bytes)
            .min(bytes.len());
        let chunk = bytes
            .get(request.offset..end)
            .map_or_else(Vec::new, <[u8]>::to_vec);
        Ok(BuildLogChunk {
            effect_id: request.effect_id.clone(),
            log_identity: request.log_identity.clone(),
            offset: request.offset,
            bytes: chunk,
            end_of_log: end >= bytes.len(),
        })
    }

    fn reconcile(&mut self, plan: &BuildEffectPlan) -> PortResult<BuildEvaluationObservation> {
        let request = lower_request(&self.profile, plan)?;
        let record = self.builds.get(&plan.effect_id).ok_or_else(|| {
            domain(
                "nix_build_missing",
                "nix.build",
                "Nix build has no recorded outcome to reconcile",
            )
        })?;
        if record.plan != *plan || record.request != request {
            return Err(domain(
                "nix_reconciliation_conflict",
                "nix.build",
                "Nix reconciliation differs from the recorded build request",
            ));
        }
        Ok(record.observation.clone())
    }
}

pub(crate) fn physical_store_path(
    profile: &NixBuildProfile,
    logical: &std::path::Path,
) -> PortResult<PathBuf> {
    let Some(root) = profile.runtime.store_root.as_ref() else {
        return Ok(logical.to_path_buf());
    };
    let relative = logical
        .strip_prefix(&profile.runtime.store_path)
        .map_err(|_| {
            domain(
                "nix_store_path",
                "nix.store_path",
                "Nix path is outside the logical store",
            )
        })?;
    let mut components = relative.components();
    if !matches!(components.next(), Some(std::path::Component::Normal(_)))
        || components.next().is_some()
    {
        return Err(domain(
            "nix_store_path",
            "nix.store_path",
            "Nix physical-path mapping requires one direct logical store member",
        ));
    }
    Ok(root.join("nix/store").join(relative))
}

// r[impl kiln.nix_build.execution]
// r[impl kiln.nix_store.derivation]
fn validate_profile_derivation<R: NixBuildRuntime>(
    profile: &NixBuildProfile,
    runtime: &R,
) -> PortResult<()> {
    let physical_derivation = physical_store_path(profile, &profile.runtime.derivation_path)?;
    let Ok(bytes) =
        runtime.read_derivation(&physical_derivation, profile.limits.max_derivation_bytes)
    else {
        // Runtimes that cannot read derivation bytes keep the pre-existing
        // contract; the composition path performs a hard admission.
        return Ok(());
    };
    let expected = profile
        .runtime
        .expected_outputs
        .iter()
        .map(|output| ExpectedOutput {
            name: output.name.as_str().to_owned(),
            path: output.path.clone(),
        })
        .collect::<Vec<_>>();
    let bounds = DerivationBounds {
        max_bytes: usize::try_from(profile.limits.max_derivation_bytes).unwrap_or(usize::MAX),
        max_outputs: profile.limits.max_required_products,
        ..DerivationBounds::DEFAULT
    };
    admit(
        &bytes,
        &profile.runtime.derivation_path,
        &profile.platform,
        &expected,
        bounds,
    )
    .map(|_| ())
    .map_err(PortFailure::Domain)
}

// r[impl kiln.nix_store.nar] r[impl kiln.nix_store.refscan]
fn attach_store_facts<R: NixBuildRuntime>(
    profile: &NixBuildProfile,
    plan: &BuildEffectPlan,
    runtime: &R,
    realisations: &[(PathBuf, PathBuf)],
    observation: &mut BuildEvaluationObservation,
) -> PortResult<()> {
    let expected = profile
        .runtime
        .expected_outputs
        .iter()
        .map(|output| ExpectedOutput {
            name: output.name.as_str().to_owned(),
            path: output.path.clone(),
        })
        .collect::<Vec<_>>();
    let bounds = DerivationBounds {
        max_bytes: usize::try_from(profile.limits.max_derivation_bytes).unwrap_or(usize::MAX),
        max_outputs: profile.limits.max_required_products,
        ..DerivationBounds::DEFAULT
    };
    let physical_derivation = physical_store_path(profile, &profile.runtime.derivation_path)?;
    let admitted = match runtime
        .read_derivation(&physical_derivation, profile.limits.max_derivation_bytes)
        .and_then(|bytes| {
            admit(
                &bytes,
                &profile.runtime.derivation_path,
                &profile.platform,
                &expected,
                bounds,
            )
            .map_err(PortFailure::Domain)
        }) {
        Ok(admitted) => admitted,
        // The dispatch path admitted the derivation before process start. A
        // runtime that cannot re-read it still returns the build observation,
        // but it does not claim store facts it did not observe.
        Err(_) => return Ok(()),
    };
    let nar_bounds = NarBounds::DEFAULT;
    for product in &mut observation.products {
        let Some(expected_output) = profile
            .runtime
            .expected_outputs
            .iter()
            .find(|output| output.name == product.name)
        else {
            continue;
        };
        let Some((_root, target)) = realisations
            .iter()
            .find(|(_root, target)| target == &expected_output.path)
        else {
            continue;
        };
        let physical_target = physical_store_path(profile, target)?;
        let Ok(Some(facts)) = runtime.store_object_facts(
            &physical_target,
            &admitted.reference_candidates,
            admitted.reference_complete,
            nar_bounds,
        ) else {
            continue;
        };
        let content_address = admitted
            .outputs
            .iter()
            .find(|output| output.name == product.name.as_str())
            .and_then(|output| output.content_address.clone());
        product.store = Some(BuildStoreObjectObservation {
            nar_sha256: facts.nar_sha256,
            nar_size: facts.nar_size,
            references: facts.references,
            references_complete: facts.complete,
            deriver: Some(
                profile
                    .runtime
                    .derivation_path
                    .to_string_lossy()
                    .into_owned(),
            ),
            content_address,
            signatures: Vec::new(),
        });
    }
    let mut inputs = Vec::<BuildInputObservation>::new();
    for input in &admitted.input_sources {
        let Ok(Some(facts)) = runtime.input_facts(std::path::Path::new(input), nar_bounds) else {
            continue;
        };
        inputs.push(facts);
    }
    inputs.sort_by(|left, right| left.path.cmp(&right.path));
    inputs.dedup_by(|left, right| left.path == right.path);
    inputs.truncate(kiln_ci_core::build::MAX_BUILD_INPUTS);
    observation.input_closure_identity = input_closure_identity(&inputs);
    observation.input_closure_complete = admitted.input_derivations.is_empty();
    observation.inputs = inputs;
    observation.derivation_identity = Some(admitted.identity.clone());
    if plan.constraints.as_ref() == Some(&admitted.constraints) {
        observation.constraints = Some(admitted.constraints.clone());
    }
    Ok(())
}

fn interpret_output<R: NixBuildRuntime>(
    profile: &NixBuildProfile,
    plan: &BuildEffectPlan,
    request: &BuildRequest,
    output: NixBuildProcessOutput,
    gc_root: &std::path::Path,
    runtime: &mut R,
) -> PortResult<NormalizedBuild> {
    match output {
        NixBuildProcessOutput::Exited {
            process_status: Some(0),
            stdout,
            stderr,
        } => {
            let roots = match parse_realisation_roots(&stdout, profile.limits.max_gc_roots) {
                Ok(roots) => roots,
                Err(_) => {
                    let identity = log_identity(&stderr)?;
                    return shell_outcome(
                        profile,
                        plan,
                        request,
                        BuildEvaluationOutcome::ProviderError,
                        &stdout,
                        &stderr,
                        identity,
                    );
                }
            };
            let mut realisations = Vec::with_capacity(roots.len());
            for root in roots {
                match runtime.read_link(&root) {
                    Ok(target) => realisations.push((root, target)),
                    Err(_) => {
                        let identity = log_identity(&stderr)?;
                        return shell_outcome(
                            profile,
                            plan,
                            request,
                            BuildEvaluationOutcome::ProviderError,
                            &stdout,
                            &stderr,
                            identity,
                        );
                    }
                }
            }
            let mut normalized = normalize_realisation(
                profile,
                plan,
                request,
                gc_root,
                &realisations,
                &stdout,
                &stderr,
            )?;
            attach_store_facts(
                profile,
                plan,
                runtime,
                &realisations,
                &mut normalized.observation,
            )?;
            if profile.rebuild_check {
                attach_rebuild_check(profile, runtime, &mut normalized.observation);
            }
            admit_build_evaluation(plan, &normalized.observation)?;
            Ok(normalized)
        }
        NixBuildProcessOutput::Exited {
            process_status: Some(_),
            stdout,
            stderr,
        } => {
            let identity = log_identity(&stderr)?;
            shell_outcome(
                profile,
                plan,
                request,
                BuildEvaluationOutcome::Failed,
                &stdout,
                &stderr,
                identity,
            )
        }
        NixBuildProcessOutput::Exited {
            process_status: None,
            stdout,
            stderr,
        } => {
            let identity = log_identity(&stderr)?;
            shell_outcome(
                profile,
                plan,
                request,
                BuildEvaluationOutcome::ProviderError,
                &stdout,
                &stderr,
                identity,
            )
        }
        NixBuildProcessOutput::TimedOut { stdout, stderr } => {
            let identity = log_identity(&stderr)?;
            shell_outcome(
                profile,
                plan,
                request,
                BuildEvaluationOutcome::TimedOut,
                &stdout,
                &stderr,
                identity,
            )
        }
        NixBuildProcessOutput::Cancelled { stdout, stderr } => {
            let identity = log_identity(&stderr)?;
            shell_outcome(
                profile,
                plan,
                request,
                BuildEvaluationOutcome::Cancelled,
                &stdout,
                &stderr,
                identity,
            )
        }
        NixBuildProcessOutput::OutputLimitExceeded { stdout, stderr } => {
            let identity = log_identity(&stderr)?;
            shell_outcome(
                profile,
                plan,
                request,
                BuildEvaluationOutcome::ProviderError,
                &stdout,
                &stderr,
                identity,
            )
        }
        NixBuildProcessOutput::Unknown => {
            let identity = log_identity(&[])?;
            shell_outcome(
                profile,
                plan,
                request,
                BuildEvaluationOutcome::Unknown,
                &[],
                &[],
                identity,
            )
        }
    }
}

fn verify_runtime<R: NixBuildRuntime>(profile: &NixBuildProfile, runtime: &R) -> PortResult<()> {
    let executable = runtime.file_identity(
        &profile.runtime.executable_path,
        profile.limits.max_executable_bytes,
    )?;
    if executable != profile.runtime.executable_identity {
        return Err(domain(
            "nix_executable_identity",
            "nix.executable",
            "Nix executable identity differs from the admitted profile",
        ));
    }
    let nix_store = runtime.file_identity(
        &profile.runtime.nix_store_executable_path,
        profile.limits.max_executable_bytes,
    )?;
    if nix_store != profile.runtime.nix_store_executable_identity {
        return Err(domain(
            "nix_store_executable_identity",
            "nix.nix_store_executable",
            "Nix store executable identity differs from the admitted profile",
        ));
    }
    let physical_derivation = physical_store_path(profile, &profile.runtime.derivation_path)?;
    let derivation =
        runtime.file_identity(&physical_derivation, profile.limits.max_derivation_bytes)?;
    if derivation != profile.runtime.derivation_identity {
        return Err(domain(
            "nix_derivation_identity",
            "nix.derivation",
            "Nix derivation identity differs from the admitted profile",
        ));
    }
    Ok(())
}

// r[impl kiln.preview.owned_store] Every Nix reader and writer selects the owned root explicitly; none falls back to the host store.
fn store_arguments(profile: &NixBuildProfile) -> Vec<OsString> {
    crate::profile::store_uri(profile.runtime.store_root.as_deref())
        .map(|uri| vec![OsString::from("--store"), OsString::from(uri)])
        .unwrap_or_default()
}

fn preflight_invocation(profile: &NixBuildProfile) -> ProcessInvocation {
    let mut args = store_arguments(profile);
    args.extend([
        OsString::from("--realise"),
        OsString::from("--dry-run"),
        profile.runtime.derivation_path.clone().into_os_string(),
    ]);
    ProcessInvocation {
        program: profile.runtime.nix_store_executable_path.clone(),
        args,
        current_dir: profile.runtime.home_base.clone(),
        environment: vec![
            (
                OsString::from("HOME"),
                profile.runtime.home_base.clone().into_os_string(),
            ),
            (
                OsString::from("NIX_CONF_DIR"),
                profile.runtime.home_base.clone().into_os_string(),
            ),
            (
                OsString::from("NIX_CONFIG"),
                OsString::from(PINNED_NIX_CONFIG),
            ),
        ],
        limits: ExecutionLimits {
            timeout_ms: profile.limits.timeout_milliseconds,
            stdin_max_bytes: profile.limits.stdin_max_bytes,
            stdout_max_bytes: profile.limits.max_result_bytes,
            stderr_max_bytes: profile.limits.max_stderr_bytes,
            poll_interval_ms: profile.limits.poll_interval_milliseconds,
            teardown_timeout_ms: profile.limits.teardown_timeout_milliseconds,
        },
    }
}

fn invocation(profile: &NixBuildProfile, gc_root: &std::path::Path) -> ProcessInvocation {
    let mut args = store_arguments(profile);
    args.extend([
        OsString::from("--add-root"),
        gc_root.join("root").into_os_string(),
        OsString::from("--indirect"),
        OsString::from("--realise"),
        profile.runtime.derivation_path.clone().into_os_string(),
    ]);
    ProcessInvocation {
        program: profile.runtime.nix_store_executable_path.clone(),
        args,
        current_dir: profile.runtime.home_base.clone(),
        environment: vec![
            (
                OsString::from("HOME"),
                profile.runtime.home_base.clone().into_os_string(),
            ),
            (
                OsString::from("NIX_CONF_DIR"),
                profile.runtime.home_base.clone().into_os_string(),
            ),
            (
                OsString::from("NIX_CONFIG"),
                OsString::from(PINNED_NIX_CONFIG),
            ),
        ],
        limits: ExecutionLimits {
            timeout_ms: profile.limits.timeout_milliseconds,
            stdin_max_bytes: profile.limits.stdin_max_bytes,
            stdout_max_bytes: profile.limits.max_result_bytes,
            stderr_max_bytes: profile.limits.max_stderr_bytes,
            poll_interval_ms: profile.limits.poll_interval_milliseconds,
            teardown_timeout_ms: profile.limits.teardown_timeout_milliseconds,
        },
    }
}

fn check_invocation(profile: &NixBuildProfile) -> ProcessInvocation {
    let mut args = store_arguments(profile);
    args.extend([
        OsString::from("--realise"),
        OsString::from("--check"),
        // Keep a differing rebuild beside the realised output instead of
        // discarding it; the build's own roots and outputs are untouched.
        OsString::from("-K"),
        profile.runtime.derivation_path.clone().into_os_string(),
    ]);
    ProcessInvocation {
        program: profile.runtime.nix_store_executable_path.clone(),
        args,
        current_dir: profile.runtime.home_base.clone(),
        environment: vec![
            (
                OsString::from("HOME"),
                profile.runtime.home_base.clone().into_os_string(),
            ),
            (
                OsString::from("NIX_CONF_DIR"),
                profile.runtime.home_base.clone().into_os_string(),
            ),
            (
                OsString::from("NIX_CONFIG"),
                OsString::from(PINNED_NIX_CONFIG),
            ),
        ],
        limits: ExecutionLimits {
            timeout_ms: profile.limits.timeout_milliseconds,
            stdin_max_bytes: profile.limits.stdin_max_bytes,
            stdout_max_bytes: profile.limits.max_result_bytes,
            stderr_max_bytes: profile.limits.max_stderr_bytes,
            poll_interval_ms: profile.limits.poll_interval_milliseconds,
            teardown_timeout_ms: profile.limits.teardown_timeout_milliseconds,
        },
    }
}

/// Observe one bounded `--check` comparison per realised output.
///
/// This is an observation over an already successful build. A refused,
/// timed-out, cancelled, output-limited or ambiguous check is `not_checkable`;
/// it never rewrites the build outcome, products, or GC roots.
// r[impl kiln.nix_build.rebuild_check]
fn attach_rebuild_check<R: NixBuildRuntime>(
    profile: &NixBuildProfile,
    runtime: &mut R,
    observation: &mut BuildEvaluationObservation,
) {
    let (status, log) = match runtime.run(&check_invocation(profile)) {
        Ok(NixBuildProcessOutput::Exited {
            process_status,
            stdout,
            stderr,
        }) => (process_status, [stdout, stderr].concat()),
        Ok(NixBuildProcessOutput::TimedOut { stdout, stderr })
        | Ok(NixBuildProcessOutput::Cancelled { stdout, stderr })
        | Ok(NixBuildProcessOutput::OutputLimitExceeded { stdout, stderr }) => {
            (None, [stdout, stderr].concat())
        }
        Ok(NixBuildProcessOutput::Unknown) | Err(_) => (None, Vec::new()),
    };
    let log_identity = match log_identity(&log) {
        Ok(identity) => identity,
        Err(_) => return,
    };
    for expected in &profile.runtime.expected_outputs {
        let Some(path) = expected.path.to_str() else {
            observation.rebuild.clear();
            return;
        };
        let retained = format!("{path}.check");
        let (check, retained_path) = if status == Some(0) {
            (RebuildCheck::Matched, None)
        } else if matches!(
            runtime.path_exists(std::path::Path::new(&retained)),
            Ok(true)
        ) {
            (RebuildCheck::Differed, Some(retained))
        } else {
            (RebuildCheck::NotCheckable, None)
        };
        observation.rebuild.push(BuildRebuildObservation {
            output: expected.name.clone(),
            path: path.to_owned(),
            check,
            retained_path,
            log_identity: log_identity.clone(),
        });
    }
}

fn domain(code: &str, field: &str, message: &str) -> PortFailure {
    PortFailure::Domain(Diagnostic::new(code, field, message))
}

fn infrastructure(code: &str, message: &str) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: code.to_string(),
        message: message.to_string(),
    })
}
