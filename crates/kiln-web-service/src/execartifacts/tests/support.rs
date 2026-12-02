pub(super) type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(super) fn id(ch: char) -> Result<kiln_core::types::ContentId, String> {
    kiln_core::types::ContentId::from_blake3_hex(std::iter::repeat_n(ch, 64).collect::<String>())
        .map_err(|e| format!("{e:?}"))
}

pub(super) fn ext_ref(
    ns: &str,
    kind: &str,
    native_id: &str,
) -> Result<kiln_core::types::ExternalRef, Box<dyn std::error::Error>> {
    kiln_core::types::ExternalRef::new(ns, kind, native_id)
        .map_err(|err| Box::<dyn std::error::Error>::from(std::io::Error::other(err.message)))
}

pub(super) fn sample_route(dir: &std::path::Path) -> super::super::AdmittedArtifactRoute {
    super::super::AdmittedArtifactRoute {
        provider_namespace: "lattice".into(),
        native_kind: "workflow".into(),
        artifact_directory: dir.to_path_buf(),
        supported: true,
        supports_graph: true,
        supports_logs: true,
    }
}

pub(super) fn sample_attempt(
    work: &kiln_core::types::ContentId,
    attempt: &kiln_core::types::ContentId,
    fence: u64,
    workflow: Option<kiln_core::types::ExternalRef>,
) -> Result<kiln_core::implementation::ImplementationAttempt, Box<dyn std::error::Error>> {
    let value = serde_json::json!({
        "schema": "kiln.implementation-attempt.v2",
        "identity": attempt,
        "canonical_key": work,
        "work_identity": work,
        "work_revision": 1,
        "ordinal": 1,
        "fence": fence,
        "lease_until_ms": 1_000_000,
        "phase": "executing",
        "workflow": workflow,
        "candidate": null,
        "failure": null,
        "cause": null,
        "superseded_by": null
    });
    Ok(serde_json::from_value(value)?)
}

pub(super) fn sample_profile(
    db: &std::path::Path,
    dir: &std::path::Path,
) -> super::super::ExecutionArtifactsProfile {
    super::super::ExecutionArtifactsProfile {
        schema: super::super::PROFILE_SCHEMA.into(),
        implementation_database: db.to_path_buf(),
        routes: vec![sample_route(dir)],
        bounds: super::super::ArtifactBounds::default(),
    }
}

fn sample_work() -> Result<kiln_core::implementation::ImplementationWork, Box<dyn std::error::Error>>
{
    Ok(kiln_core::implementation::ImplementationWork {
        schema: kiln_core::implementation::IMPLEMENTATION_WORK_SCHEMA.into(),
        revision: 1,
        actor: "local:operator".into(),
        repository: "onix/kiln".into(),
        project: "kiln".into(),
        base: Some(ext_ref("git", "commit", &"11".repeat(20))?),
        title: "Stuck execution".into(),
        requested_outcome: "deliver".into(),
        acceptance: vec![kiln_core::implementation::AcceptanceObligation {
            id: "ci".into(),
            statement: "verified".into(),
        }],
        dependencies: Vec::new(),
        aliases: vec![kiln_core::implementation::SourceRef {
            kind: kiln_core::implementation::WorkSourceKind::CairnTask,
            source: ext_ref("cairn", "task", "stuck/t1")?,
            native_id: "stuck/t1".into(),
            version: id('1')?,
        }],
        permitted_paths: vec!["crates".into()],
        permitted_effects: std::collections::BTreeSet::from(["write_source".to_owned()]),
        verification_profile: id('9')?,
        budget: kiln_core::implementation::WorkBudget {
            attempts: 3,
            minutes_per_attempt: 60,
        },
        terminal_policy: kiln_core::implementation::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
    })
}

fn sample_dispatch_plan(
    work_id: &kiln_core::types::ContentId,
    claim: &kiln_core::implementation::ImplementationAttempt,
) -> Result<kiln_core::implementation::ImplementationDispatchPlan, Box<dyn std::error::Error>> {
    Ok(kiln_core::implementation::ImplementationDispatchPlan {
        schema: kiln_core::implementation::DISPATCH_PLAN_SCHEMA.into(),
        work_identity: work_id.clone(),
        work_revision: 1,
        attempt_identity: claim.identity.clone(),
        fence: claim.fence,
        repository: "onix/kiln".into(),
        base: claim.base.clone(),
        workspace: kiln_core::implementation::DispatchWorkspace {
            identity: id('d')?,
            isolation: kiln_core::implementation::WorkspaceIsolation::IsolatedSnapshot,
            network: false,
            credentials: false,
            projection: None,
        },
        provider_profile: kiln_core::types::ProviderProfileId::new("lattice-default")
            .map_err(|err| std::io::Error::other(err.message))?,
        permitted_paths: vec!["crates".into()],
        permitted_effects: std::collections::BTreeSet::from(["write_source".to_owned()]),
        controls: kiln_core::implementation::DispatchControls {
            cancel: true,
            pause: false,
            resume: false,
        },
        deadline_minutes: 30,
        token_budget: 100_000,
        invocation_budget: 50,
        expected_output: id('f')?,
        execution: None,
    })
}

pub(super) fn seed_ledger_db(
    db_path: &std::path::Path,
    workflow: Option<&kiln_core::types::ExternalRef>,
) -> Result<
    (
        kiln_core::types::ContentId,
        kiln_core::types::ContentId,
        u64,
    ),
    Box<dyn std::error::Error>,
> {
    let enrollment = kiln_core::implementation::Enrollment {
        repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["local:operator".to_owned()]),
    };
    let mut implementer = kiln_implementer::Implementer::open_with_local_operator(
        db_path,
        enrollment,
        "local:operator",
    )?;
    let work = sample_work()?;
    let work_id = work
        .identity()
        .map_err(|err| std::io::Error::other(err.message))?;
    implementer.admit(&work, None)?;
    let claim = implementer
        .claim_next(1_000, kiln_core::implementation::DEFAULT_LEASE_MS)?
        .ok_or("missing claim")?;
    let plan = sample_dispatch_plan(&work_id, &claim)?;
    let reservation =
        implementer.reserve_dispatch_plan(&work, &claim.identity, claim.fence, 1_100, &plan)?;
    implementer.bind_campaign_request(&work, &claim.identity, claim.fence, 1_150, b"{}")?;
    implementer.begin_dispatch_transport(
        &claim.identity,
        claim.fence,
        1_200,
        &reservation.plan,
        None,
    )?;
    if let Some(workflow) = workflow {
        implementer.start_execution(&claim.identity, claim.fence, 1_300, workflow)?;
    }
    Ok((work_id, claim.identity, claim.fence))
}
