use base64::Engine as _;

mod capture;
mod materialize;
mod prepare;

pub(super) struct PreparedCase {
    pub(super) directory: std::path::PathBuf,
    pub(super) checkout: std::path::PathBuf,
    pub(super) store: std::path::PathBuf,
    pub(super) repository: git2::Repository,
    pub(super) admitted: kiln_review_core::projection::AdmittedRepository,
    pub(super) source: kiln_review_core::projection::ProjectionFacts,
    pub(super) definition: kiln_review_core::projection::AdmittedDefinition,
    pub(super) write: kiln_review_core::projection::CompleteProjection,
    pub(super) graph: kiln_ci_core::monorepo::GraphFacts,
    pub(super) build_plan: kiln_review_core::projection::build_inputs::BuildInputPlan,
    pub(super) work: kiln_impl_core::ImplementationWork,
    pub(super) database: std::path::PathBuf,
    pub(super) enrollment_file: std::path::PathBuf,
    pub(super) attempt: kiln_impl_core::ImplementationAttempt,
    pub(super) snapshot_revision: kiln_types::ExternalRef,
    pub(super) source_current: kiln_review_core::projection::authority::SourceCurrentness,
    pub(super) attempt_fence: kiln_review_core::projection::authority::AttemptFence,
    pub(super) pin: kiln_review_core::projection::materialization::WorkspacePin,
    pub(super) routed: kiln_review_core::projection::materialization::ProjectedWorkspaceRoute,
    pub(super) overlay: std::path::PathBuf,
    pub(super) route_file: std::path::PathBuf,
    pub(super) attempt_fixture: kiln_adapter_basalt::test_support::SourceFixture,
}

pub(super) fn run_case(
    programs: &super::types::Programs,
    corpus: &super::types::Corpus,
    case: &super::types::Case,
    writable: &[String],
    endpoint_port: u16,
) -> super::types::Result<super::types::CaseReceipt> {
    let prep = prepare::setup_case(programs, corpus, case, writable)?;
    let probe_plan = super::probes::build_plan(
        programs,
        corpus,
        case,
        &super::probes::Context {
            directory: &prep.directory,
            checkout: &prep.checkout,
            store: &prep.store,
            overlay: &prep.overlay,
            pin: &prep.pin,
            routed: &prep.routed,
            build_plan: &prep.build_plan,
        },
    )?;
    let (request_file, plan_file, observations_file) =
        super::bind::prepare_execution(&super::bind::ExecInput {
            directory: &prep.directory,
            programs,
            database: &prep.database,
            enrollment: &prep.enrollment_file,
            attempt: &prep.attempt,
            work: &prep.work,
            routed: &prep.routed,
            prompt: &probe_plan.prompt_text,
            endpoint_port,
        })?;
    let dispatch_out = super::probes::dispatch::run_all(&super::probes::dispatch::RunContext {
        directory: &prep.directory,
        programs,
        database: &prep.database,
        enrollment_file: &prep.enrollment_file,
        plan_file: &plan_file,
        request_file: &request_file,
        observations_file: &observations_file,
        route_file: &prep.route_file,
        routed: &prep.routed,
        overlay: &prep.overlay,
        checkout: &prep.checkout,
        read_only: &probe_plan.read_only,
    })?;
    drop(probe_plan.unix_guard);
    drop(probe_plan.abstract_guard);
    drop(probe_plan.tcp_guard);
    finish_receipt(case, prep, dispatch_out, &probe_plan.expected, corpus)
}

fn finish_receipt(
    case: &super::types::Case,
    prep: PreparedCase,
    dispatch_out: super::probes::dispatch::RunOutcome,
    expected: &[serde_json::Value],
    corpus: &super::types::Corpus,
) -> super::types::Result<super::types::CaseReceipt> {
    let (command_exit, command_tail, is_probes_complete, missing_probes, unexpected_probes) =
        summarize_observations(&dispatch_out.observations, expected);
    let capture_json = capture::record_writeback(&prep, corpus)?;
    let source_authority_checks = super::authcheck::verify_negative_source_authority(
        prep.admitted.identity(),
        &prep.snapshot_revision,
        &prep.pin.manifest,
        &prep.attempt_fence,
        &prep.source_current,
    );
    Ok(super::types::CaseReceipt {
        case: case.id.clone(),
        attempt: prep.attempt.identity,
        fence: prep.attempt.fence,
        route: prep.routed,
        refused_dispatches: dispatch_out.refused_dispatches,
        dispatch: dispatch_out.dispatched,
        observations: dispatch_out.observations,
        command_exit,
        command_tail,
        probes_complete: is_probes_complete,
        missing_probes,
        unexpected_probes,
        host_checks: dispatch_out.host_checks,
        source_authority_checks,
        capture: capture_json,
    })
}

fn summarize_observations(
    observations: &[serde_json::Value],
    expected: &[serde_json::Value],
) -> (
    Option<i64>,
    Option<String>,
    bool,
    Vec<serde_json::Value>,
    Vec<serde_json::Value>,
) {
    let commands: Vec<&serde_json::Value> = observations
        .iter()
        .filter(|event| event.get("probe").and_then(serde_json::Value::as_str) == Some("command"))
        .collect();
    let (command_exit, command_tail) = match commands.as_slice() {
        [only] => (
            only.get("exit").and_then(serde_json::Value::as_i64),
            only.get("tail")
                .and_then(serde_json::Value::as_str)
                .and_then(|tail| base64::engine::general_purpose::STANDARD.decode(tail).ok())
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
        ),
        _ => (None, None),
    };
    let probed: Vec<&serde_json::Value> = observations
        .iter()
        .filter(|event| event.get("probe").and_then(serde_json::Value::as_str) != Some("command"))
        .collect();
    let (missing_probes, unexpected_probes) = super::types::probe_difference(expected, &probed);
    let is_probes_complete =
        missing_probes.is_empty() && unexpected_probes.is_empty() && commands.len() == 1;
    (
        command_exit,
        command_tail,
        is_probes_complete,
        missing_probes,
        unexpected_probes,
    )
}
