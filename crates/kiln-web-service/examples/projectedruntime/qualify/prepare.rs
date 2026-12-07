use std::os::unix::fs::PermissionsExt;

pub(super) fn setup_case(
    programs: &super::super::types::Programs,
    corpus: &super::super::types::Corpus,
    case: &super::super::types::Case,
    writable: &[String],
) -> super::super::types::Result<super::PreparedCase> {
    let short: String = case
        .id
        .split('-')
        .filter_map(|part| part.chars().next())
        .collect();
    let directory = programs.scratch.join(short);
    std::fs::create_dir(&directory)?;
    std::fs::set_permissions(
        &directory,
        std::fs::Permissions::from_mode(super::super::types::PRIVATE_DIRECTORY),
    )?;
    let checkout = directory.join("checkout");
    let (repository, revision, tree, objects) = super::super::repo::commit(&checkout, corpus)?;
    let admitted = admit_corpus_repo(&checkout)?;
    let source = super::super::repo::facts(corpus, admitted.identity(), revision, tree, &objects)?;
    let manifests = super::super::repo::manifests(corpus);
    let mut raw_def = case.definition.clone();
    raw_def.profile = kiln_review_core::projection::ProjectionProfile::Writable;
    raw_def.creation_destinations = writable
        .iter()
        .filter(|path| path.starts_with("projects/"))
        .cloned()
        .collect();
    let definition = kiln_review_core::projection::admit_definition(&raw_def)
        .map_err(super::super::repo::diagnostics)?;
    let resolve_for = |operation| {
        kiln_review_core::projection::resolve(&definition, &admitted, &source)
            .map_err(super::super::repo::diagnostics)?
            .require_complete(operation)
            .map_err(|incomplete| super::super::repo::diagnostics(incomplete.diagnostics))
    };
    let build = resolve_for(kiln_review_core::projection::ProjectionOperation::Build)?;
    let write = resolve_for(kiln_review_core::projection::ProjectionOperation::Write)?;
    let (graph, build_plan) = plan_build_for_case(case, &build, &source, &manifests)?;
    let work = super::super::repo::work(revision, &case.id, writable)?;
    let (database, enrollment_file, attempt) =
        super::super::repo::claim(&directory, programs, &work)?;
    super::materialize::stage_case(super::materialize::StageArgs {
        directory,
        checkout,
        repository,
        revision,
        admitted,
        source,
        definition,
        write,
        graph,
        build_plan,
        work,
        database,
        enrollment_file,
        attempt,
        writable,
    })
}

fn plan_build_for_case(
    case: &super::super::types::Case,
    build: &kiln_review_core::projection::CompleteProjection,
    source: &kiln_review_core::projection::ProjectionFacts,
    manifests: &kiln_build_graph::ManifestTree,
) -> super::super::types::Result<(
    kiln_ci_core::monorepo::GraphFacts,
    kiln_review_core::projection::build_inputs::BuildInputPlan,
)> {
    let graph = match case.request.profile {
        kiln_review_core::projection::build_inputs::BuildProfile::CargoCompatibilityV1 => {
            kiln_build_graph::cargo_graph(manifests)
        }
        kiln_review_core::projection::build_inputs::BuildProfile::NixCompatibilityV1 => {
            kiln_build_graph::nix_graph(manifests)
        }
    };
    let build_plan = match case.request.profile {
        kiln_review_core::projection::build_inputs::BuildProfile::CargoCompatibilityV1 => {
            kiln_review_core::projection::build_inputs::plan_cargo(
                build,
                source,
                &kiln_build_graph::cargo_layout(manifests),
                &case.request,
            )
        }
        kiln_review_core::projection::build_inputs::BuildProfile::NixCompatibilityV1 => {
            kiln_review_core::projection::build_inputs::plan_nix(build, source, &graph, &case.request)
        }
    }
    .map_err(super::super::repo::diagnostics)?;
    Ok((graph, build_plan))
}

fn admit_corpus_repo(
    checkout: &std::path::Path,
) -> super::super::types::Result<kiln_review_core::projection::AdmittedRepository> {
    kiln_review_core::projection::admit_repositories(
        &[kiln_review_core::projection::RepositoryEnrollment {
            repository_id: "projected-runtime-corpus".into(),
            binding: kiln_review_core::projection::ProviderBinding {
                source_provider: kiln_types::ProviderProfileId::new("git-source-v1")
                    .map_err(|e| e.message)?,
                native_repository: kiln_types::ExternalRef::new(
                    "git",
                    "repository",
                    "projected-runtime-corpus",
                )
                .map_err(|e| e.message)?,
            },
            locators: vec![kiln_review_core::projection::RepositoryLocator::LocalPath {
                path: checkout.to_string_lossy().into_owned(),
            }],
        }],
        &[],
    )
    .map_err(super::super::repo::diagnostics)?
    .pop()
    .ok_or_else(|| "the corpus repository was not admitted".into())
}
