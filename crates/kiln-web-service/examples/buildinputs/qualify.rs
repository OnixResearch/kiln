struct Context<'a> {
    admitted: &'a kiln_review_core::projection::AdmittedRepository,
    facts: &'a kiln_review_core::projection::ProjectionFacts,
    layout: &'a kiln_review_core::projection::build_inputs::CargoLayoutResult,
    nix_facts: &'a kiln_ci_core::monorepo::GraphFacts,
    profile: &'a kiln_review_core::projection::materialization::MaterializerProfile,
    repository: &'a git2::Repository,
    store: &'a std::path::Path,
    runner: Option<&'a super::runner::Executor>,
}

fn default_profile() -> kiln_review_core::projection::materialization::MaterializerProfile {
    kiln_review_core::projection::materialization::MaterializerProfile {
        schema: kiln_review_core::projection::materialization::MATERIALIZER_PROFILE_SCHEMA.into(),
        kind: kiln_review_core::projection::materialization::MaterializerKind::EagerLocalDirectory,
        materializer: kiln_review_core::projection::ComponentVersion {
            name: "kiln-eager-local".into(),
            version: "1".into(),
        },
        platform: kiln_review_core::projection::TargetProfile::POSIX,
    }
}

pub(super) fn execute_all(
    corpus: &super::types::Corpus,
    bytes: &[u8],
    scratch: &std::path::Path,
    toolchain: Option<super::types::ToolchainInput<'_>>,
) -> super::types::Result<super::types::Receipt> {
    let checkout = super::fsops::private(scratch.join(super::types::CHECKOUT_DIRECTORY))?;
    let repository = git2::Repository::init(&checkout)?;
    let (revision, tree, objects) = super::corpus::commit(&repository, &checkout, corpus)?;
    let admitted =
        kiln_review_core::projection::admit_repositories(&[super::corpus::enrollment(&checkout)?], &[])
            .map_err(super::fsops::diagnostics)?
            .pop()
            .ok_or("the corpus repository was not admitted")?;
    let facts = super::corpus::facts(corpus, admitted.identity(), &revision, &tree, &objects)?;
    let manifests = super::corpus::manifest_tree(corpus);
    let layout = kiln_build_graph::cargo_layout(&manifests);
    let cargo_facts = kiln_build_graph::cargo_graph(&manifests);
    let nix_facts = kiln_build_graph::nix_graph(&manifests);
    let profile = default_profile();
    let store = super::fsops::private(scratch.join("store"))?;
    let runner = toolchain
        .map(|input| super::runner::Executor::new(input, scratch))
        .transpose()?;
    let ctx = Context {
        admitted: &admitted,
        facts: &facts,
        layout: &layout,
        nix_facts: &nix_facts,
        profile: &profile,
        repository: &repository,
        store: &store,
        runner: runner.as_ref(),
    };
    let mut views = std::collections::BTreeMap::new();
    let mut cases = Vec::with_capacity(corpus.cases.len());
    let mut timings = Vec::with_capacity(corpus.cases.len());
    for case in corpus.cases.iter().take(super::types::MAX_CASES) {
        let (record, timing, view) = run_case(case, &ctx)?;
        cases.push(record);
        timings.push(timing);
        if let Some(view) = view
            && views.len() < super::types::MAX_CASES
        {
            views.insert(case.id.clone(), view);
        }
    }
    let shared_edit = super::edit::apply_shared(corpus, &views, &cargo_facts)?;
    Ok(super::types::Receipt {
        schema: super::types::RECEIPT_SCHEMA,
        corpus: super::fsops::digest(bytes)?,
        revision: revision.to_string(),
        toolchain: super::types::Toolchain {
            declared: corpus
                .cases
                .iter()
                .map(|case| case.request.toolchain.version.clone())
                .collect(),
            observed: runner.map(|runner| runner.observed),
        },
        cases,
        shared_edit,
        timings,
        non_claims: super::types::NON_CLAIMS,
    })
}

fn run_case(
    case: &super::types::Case,
    ctx: &Context<'_>,
) -> super::types::Result<(
    super::types::CaseRecord,
    super::types::Timing,
    Option<super::types::View>,
)> {
    let started_ms = kiln_web_service::host::mono_ms();
    let planned = plan_case(case, ctx.admitted, ctx.facts, |complete| {
        match case.request.profile {
            kiln_review_core::projection::build_inputs::BuildProfile::CargoCompatibilityV1 => {
                kiln_review_core::projection::build_inputs::plan_cargo(
                    complete,
                    ctx.facts,
                    ctx.layout,
                    &case.request,
                )
            }
            kiln_review_core::projection::build_inputs::BuildProfile::NixCompatibilityV1 => {
                kiln_review_core::projection::build_inputs::plan_nix(
                    complete,
                    ctx.facts,
                    ctx.nix_facts,
                    &case.request,
                )
            }
        }
    });
    let plan_us = kiln_web_service::host::mono_ms()
        .saturating_sub(started_ms)
        .saturating_mul(1_000);
    let (complete, build_plan) = match planned {
        Ok(planned) => planned,
        Err(refused) => return Ok(refused_case_result(&case.id, refused, plan_us)),
    };
    let (view, materialize_us) = materialize_case(case, complete, ctx)?;
    let started_ms = kiln_web_service::host::mono_ms();
    let execution = match ctx.runner {
        Some(runner) => runner.execute(case, &build_plan, &view.overlay)?,
        None => super::types::Execution::NotRun {
            reason: "execution was not requested",
        },
    };
    let execute_us = ctx.runner.map(|_| {
        kiln_web_service::host::mono_ms()
            .saturating_sub(started_ms)
            .saturating_mul(1_000)
    });
    let record = planned_case_record(&case.id, &build_plan, &view, execution);
    let timing = super::types::Timing {
        case: case.id.clone(),
        plan_us,
        materialize_us: Some(materialize_us),
        execute_us,
    };
    Ok((record, timing, Some(view)))
}

fn refused_case_result(
    case_id: &str,
    refused: super::types::PlanRecord,
    plan_us: u64,
) -> (
    super::types::CaseRecord,
    super::types::Timing,
    Option<super::types::View>,
) {
    (
        super::types::CaseRecord {
            id: case_id.to_owned(),
            plan: refused,
            execution: super::types::Execution::NotRun {
                reason: "the plan was refused",
            },
        },
        super::types::Timing {
            case: case_id.to_owned(),
            plan_us,
            materialize_us: None,
            execute_us: None,
        },
        None,
    )
}

fn planned_case_record(
    case_id: &str,
    build_plan: &kiln_review_core::projection::build_inputs::BuildInputPlan,
    view: &super::types::View,
    execution: super::types::Execution,
) -> super::types::CaseRecord {
    super::types::CaseRecord {
        id: case_id.to_owned(),
        plan: super::types::PlanRecord::Planned {
            identity: build_plan.identity().clone(),
            build_root: build_plan.build_root().to_string(),
            packages: build_plan.packages().to_vec(),
            inputs: build_plan
                .inputs()
                .iter()
                .map(|input| super::types::InputRecord {
                    path: input.path.clone(),
                    role: input.role,
                })
                .collect(),
            external_packages: build_plan.external_packages(),
            materialized: view.materialized.input_identity().clone(),
        },
        execution,
    }
}

fn materialize_case(
    case: &super::types::Case,
    complete: kiln_review_core::projection::CompleteProjection,
    ctx: &Context<'_>,
) -> super::types::Result<(super::types::View, u64)> {
    let started_ms = kiln_web_service::host::mono_ms();
    let materialized = kiln_review_core::projection::materialization::plan(&complete, ctx.profile)
        .map_err(super::fsops::diagnostics)?;
    let mut local_auth = kiln_review_core::projection::authority::LocalSourceAuthority::new(
        "build-inputs-harness",
        kiln_review_core::projection::authority::LocalSourceGrant {
            repositories: std::collections::BTreeSet::from([materialized.repository().clone()]),
            operations: std::collections::BTreeSet::from([
                kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace,
            ]),
        },
    )
    .map_err(super::fsops::diagnostic)?;
    let local_profile = kiln_impl_core::authority::AuthorityProfile::LocalOperator {
        operator: "build-inputs-harness".into(),
    };
    let current = kiln_review_core::projection::authority::SourceCurrentness {
        generation: 0,
        revocation_generation: 0,
        snapshot: kiln_review_core::projection::authority::SnapshotObservation {
            revision: materialized.source().clone(),
            ref_name: None,
            previous: None,
            fast_forward: false,
        },
        attempt: kiln_impl_core::authority::AttemptCurrentness::Current,
    };
    let mut auth = kiln_web_service::worker::source_auth::SourceAuthorization {
        authority: &mut local_auth,
        profile: kiln_web_service::worker::source_auth::RequestProfile::Static(&local_profile),
        current: &current,
        now_unix_s: 1,
    };
    let input = kiln_web_service::worker::materialize::prepare_input(
        ctx.store,
        &materialized,
        ctx.repository,
        &mut auth,
    )?;
    let pin = materialized
        .pin(
            &super::fsops::digest(case.id.as_bytes())?,
            super::types::FENCE,
        )
        .map_err(super::fsops::diagnostic)?;
    let overlay = kiln_web_service::worker::materialize::prepare_overlay(
        ctx.store,
        &materialized,
        &pin,
        &mut auth,
    )?;
    let materialize_us = kiln_web_service::host::mono_ms()
        .saturating_sub(started_ms)
        .saturating_mul(1_000);
    Ok((
        super::types::View {
            complete,
            materialized,
            input,
            overlay,
        },
        materialize_us,
    ))
}

/// Resolve, complete and plan one case, naming the stage that refused it.
fn plan_case(
    case: &super::types::Case,
    admitted: &kiln_review_core::projection::AdmittedRepository,
    facts: &kiln_review_core::projection::ProjectionFacts,
    planner: impl FnOnce(&kiln_review_core::projection::CompleteProjection) -> super::types::Planned,
) -> std::result::Result<
    (
        kiln_review_core::projection::CompleteProjection,
        kiln_review_core::projection::build_inputs::BuildInputPlan,
    ),
    super::types::PlanRecord,
> {
    let refused = |stage, diagnostics| super::types::PlanRecord::Refused { stage, diagnostics };
    let definition = kiln_review_core::projection::admit_definition(&case.definition)
        .map_err(|d| refused("definition", d))?;
    let view = kiln_review_core::projection::resolve(&definition, admitted, facts)
        .map_err(|d| refused("resolution", d))?;
    let complete = view
        .require_complete(kiln_review_core::projection::ProjectionOperation::Build)
        .map_err(|incomplete| refused("completeness", incomplete.diagnostics))?;
    let build_plan = planner(&complete).map_err(|d| refused("planning", d))?;
    Ok((complete, build_plan))
}
