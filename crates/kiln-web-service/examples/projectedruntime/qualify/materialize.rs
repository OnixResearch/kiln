use std::os::unix::fs::PermissionsExt;

pub(super) struct StageArgs<'a> {
    pub(super) directory: std::path::PathBuf,
    pub(super) checkout: std::path::PathBuf,
    pub(super) repository: git2::Repository,
    pub(super) revision: git2::Oid,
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
    pub(super) writable: &'a [String],
}

struct RouteSetup<'a> {
    store: &'a std::path::Path,
    materialized: &'a kiln_review_core::projection::materialization::MaterializationPlan,
    definition: &'a kiln_review_core::projection::AdmittedDefinition,
    write: &'a kiln_review_core::projection::CompleteProjection,
    pin: &'a kiln_review_core::projection::materialization::WorkspacePin,
    build_plan: &'a kiln_review_core::projection::build_inputs::BuildInputPlan,
    writable: &'a [String],
    attempt_fixture: &'a kiln_adapter_basalt::test_support::SourceFixture,
    source_current: &'a kiln_review_core::projection::authority::SourceCurrentness,
}

fn default_profile_and_currentness(
    revision: git2::Oid,
) -> super::super::types::Result<(
    kiln_review_core::projection::materialization::MaterializerProfile,
    kiln_types::ExternalRef,
    kiln_review_core::projection::authority::SourceCurrentness,
)> {
    let profile = kiln_review_core::projection::materialization::MaterializerProfile {
        schema: kiln_review_core::projection::materialization::MATERIALIZER_PROFILE_SCHEMA.into(),
        kind: kiln_review_core::projection::materialization::MaterializerKind::EagerLocalDirectory,
        materializer: kiln_review_core::projection::ComponentVersion {
            name: "kiln-eager-local".into(),
            version: "1".into(),
        },
        platform: kiln_review_core::projection::TargetProfile::POSIX,
    };
    let snapshot_revision =
        kiln_types::ExternalRef::new("git", "commit", &revision.to_string())
            .map_err(|e| e.message)?;
    let source_current = kiln_review_core::projection::authority::SourceCurrentness {
        generation: kiln_adapter_basalt::test_support::GENERATION,
        revocation_generation: 0,
        snapshot: kiln_review_core::projection::authority::SnapshotObservation {
            revision: snapshot_revision.clone(),
            ref_name: None,
            previous: None,
            fast_forward: false,
        },
        attempt: kiln_impl_core::authority::AttemptCurrentness::Current,
    };
    Ok((profile, snapshot_revision, source_current))
}

pub(super) fn stage_case(args: StageArgs<'_>) -> super::super::types::Result<super::PreparedCase> {
    let (profile, snapshot_revision, source_current) =
        default_profile_and_currentness(args.revision)?;
    let materialized = kiln_review_core::projection::materialization::plan(&args.write, &profile)
        .map_err(super::super::repo::diagnostics)?;
    let store = args.directory.join("store");
    std::fs::create_dir(&store)?;
    std::fs::set_permissions(
        &store,
        std::fs::Permissions::from_mode(super::super::types::PRIVATE_DIRECTORY),
    )?;
    let attempt_fence = kiln_review_core::projection::authority::AttemptFence {
        attempt: args.attempt.identity.clone(),
        fence: args.attempt.fence,
    };
    prepare_input_with_basalt(
        &store,
        &materialized,
        &args.repository,
        args.admitted.identity(),
        &source_current,
    )?;
    let attempt_fixture = build_attempt_fixture(args.admitted.identity(), &attempt_fence);
    let pin = materialized
        .pin(&args.attempt.identity, args.attempt.fence)
        .map_err(|error| error.message)?;
    let (routed, overlay) = prepare_attempt_route(&RouteSetup {
        store: &store,
        materialized: &materialized,
        definition: &args.definition,
        write: &args.write,
        pin: &pin,
        build_plan: &args.build_plan,
        writable: args.writable,
        attempt_fixture: &attempt_fixture,
        source_current: &source_current,
    })?;
    let route_file = args.directory.join("route.json");
    super::super::repo::write_json(&route_file, &routed)?;
    Ok(super::PreparedCase {
        directory: args.directory,
        checkout: args.checkout,
        store,
        repository: args.repository,
        admitted: args.admitted,
        source: args.source,
        definition: args.definition,
        write: args.write,
        graph: args.graph,
        build_plan: args.build_plan,
        work: args.work,
        database: args.database,
        enrollment_file: args.enrollment_file,
        attempt: args.attempt,
        snapshot_revision,
        source_current,
        attempt_fence,
        pin,
        routed,
        overlay,
        route_file,
        attempt_fixture,
    })
}

fn prepare_input_with_basalt(
    store: &std::path::Path,
    materialized: &kiln_review_core::projection::materialization::MaterializationPlan,
    repository: &git2::Repository,
    repo_id: &kiln_types::ContentId,
    source_current: &kiln_review_core::projection::authority::SourceCurrentness,
) -> super::super::types::Result {
    let input_fixture = kiln_adapter_basalt::test_support::SourceFixture::direct(
        kiln_adapter_basalt::test_support::COORDINATOR_SEED,
        repo_id,
        None,
        &[(
            kiln_review_core::projection::authority::PathScope::root(),
            vec![kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace],
        )],
        kiln_adapter_basalt::test_support::EXPIRES_S,
    );
    let mut input_authority = input_fixture.authority();
    let input_signer = input_fixture.signer();
    let sign_input = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| -> std::result::Result<
        kiln_impl_core::authority::AuthorityProfile,
        String,
    > {
        input_signer
            .sign(req)
            .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
            .map_err(|error| error.message)
    };
    let mut input_auth = kiln_web_service::worker::source_auth::SourceAuthorization {
        authority: &mut input_authority,
        profile: kiln_web_service::worker::source_auth::RequestProfile::Signer(&sign_input),
        current: source_current,
        now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
    };
    let _input = kiln_web_service::worker::materialize::prepare_input(
        store,
        materialized,
        repository,
        &mut input_auth,
    )?;
    Ok(())
}

fn build_attempt_fixture(
    repo_id: &kiln_types::ContentId,
    attempt_fence: &kiln_review_core::projection::authority::AttemptFence,
) -> kiln_adapter_basalt::test_support::SourceFixture {
    kiln_adapter_basalt::test_support::SourceFixture::direct(
        kiln_adapter_basalt::test_support::VERIFIER_SEED,
        repo_id,
        Some(attempt_fence),
        &[(
            kiln_review_core::projection::authority::PathScope::root(),
            vec![
                kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace,
                kiln_review_core::projection::authority::SourceViewOperation::Discover,
                kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
                kiln_review_core::projection::authority::SourceViewOperation::ModifySource,
                kiln_review_core::projection::authority::SourceViewOperation::CreateSource,
                kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult,
            ],
        )],
        kiln_adapter_basalt::test_support::EXPIRES_S,
    )
}

fn prepare_attempt_route(
    setup: &RouteSetup<'_>,
) -> super::super::types::Result<(
    kiln_review_core::projection::materialization::ProjectedWorkspaceRoute,
    std::path::PathBuf,
)> {
    let mut attempt_authority = setup.attempt_fixture.authority();
    let attempt_signer = setup.attempt_fixture.signer();
    let sign_attempt = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| -> std::result::Result<
        kiln_impl_core::authority::AuthorityProfile,
        String,
    > {
        attempt_signer
            .sign(req)
            .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
            .map_err(|error| error.message)
    };
    {
        let mut attempt_auth = kiln_web_service::worker::source_auth::SourceAuthorization {
            authority: &mut attempt_authority,
            profile: kiln_web_service::worker::source_auth::RequestProfile::Signer(&sign_attempt),
            current: setup.source_current,
            now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
        };
        let _overlay = kiln_web_service::worker::materialize::prepare_overlay(
            setup.store,
            setup.materialized,
            setup.pin,
            &mut attempt_auth,
        )?;
    }
    let routed = kiln_review_core::projection::materialization::route(
        setup.definition,
        setup.write,
        setup.materialized,
        setup.pin,
        kiln_review_core::projection::materialization::RouteRequest {
            store: setup.store.to_str().ok_or("store path is not UTF-8")?,
            writable: setup.writable,
            build_plan: Some(setup.build_plan),
        },
    )
    .map_err(super::super::repo::diagnostics)?;
    let mut attempt_auth = kiln_web_service::worker::source_auth::SourceAuthorization {
        authority: &mut attempt_authority,
        profile: kiln_web_service::worker::source_auth::RequestProfile::Signer(&sign_attempt),
        current: setup.source_current,
        now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
    };
    let overlay = kiln_web_service::worker::materialize::prepare_route(
        setup.store,
        setup.materialized,
        &routed,
        &mut attempt_auth,
    )?;
    Ok((routed, overlay))
}
