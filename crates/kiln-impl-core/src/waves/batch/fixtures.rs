use alloc::string::ToString;

pub(super) fn external(ns: &str, kind: &str, id: &str) -> crate::types::ExternalRef {
    crate::types::ExternalRef::new(ns, kind, id).unwrap_or_else(|_| unreachable!())
}

pub(super) fn sample_source(repo: &str, rev: &str) -> crate::source::SourceResolution {
    let exact = external("git", "revision", rev);
    let sym = external("git", "reference", "refs/heads/main");
    let repository = external("git", "repository", repo);
    let tree =
        crate::types::ContentId::from_blake3_hex("a".repeat(64)).unwrap_or_else(|_| unreachable!());
    crate::source::SourceResolution {
        source_provider: crate::types::ProviderProfileId::new("web-git-fixture")
            .unwrap_or_else(|_| unreachable!()),
        repository: repository.clone(),
        symbolic_reference: sym.clone(),
        exact_revision: exact.clone(),
        canonical_tree: tree,
        native_facts: crate::source::SourceNativeFacts::Git(crate::source::GitResolutionFacts {
            repository,
            symbolic_reference: sym,
            exact_commit: exact.clone(),
            native_tree: external("git", "tree", &"b".repeat(40)),
            observed_ref_before: exact.clone(),
            observed_ref_after: exact,
            object_format: crate::source::GitObjectFormat::Sha1,
            partial_repository: false,
            replacement_objects: false,
            alternate_object_database: false,
            signature_observed: false,
        }),
    }
}

pub(super) fn sample_child(
    index: u16,
    project_id: &str,
    repo: &str,
    is_mutating: bool,
) -> crate::waves::batch::model::FanoutChild {
    let rev = "0123456789abcdef0123456789abcdef01234567";
    crate::waves::batch::model::FanoutChild {
        index,
        target: alloc::format!("{repo}@refs/heads/main"),
        repository: repo.to_string(),
        project_id: project_id.to_string(),
        resolved_reference: "refs/heads/main".to_string(),
        source_revision: rev.to_string(),
        source: sample_source(repo, rev),
        write_scope: is_mutating
            .then(|| crate::fleet_scope::parse_scope(repo, ".").unwrap_or_else(|_| unreachable!())),
        status: crate::waves::batch::model::FanoutChildStatus::Pending,
        run_id: None,
        outcome_detail: None,
        reason: None,
        admitted_at_ms: None,
        completed_at_ms: None,
    }
}

pub(super) fn sample_run(
    count: u16,
    max_concurrency: u16,
    ceiling_units: u64,
) -> crate::waves::batch::model::FanOutRun {
    let children = (0..count)
        .map(|i| {
            sample_child(
                i,
                &alloc::format!("proj-{i}"),
                &alloc::format!("onixresearch/repo-{i}"),
                true,
            )
        })
        .collect();
    crate::waves::batch::model::FanOutRun {
        schema: crate::waves::batch::model::FANOUT_RUN_SCHEMA.to_string(),
        id: "web-fanout-1".to_string(),
        ordinal: 1,
        runbook_id: "flake-update".to_string(),
        mode: crate::waves::batch::model::FanoutMode::Mutating,
        principal_id: "local:operator".to_string(),
        request_id: "req-1".to_string(),
        target_selectors: alloc::vec!["onixresearch/*@refs/heads/main".to_string()],
        max_concurrency,
        budget: crate::waves::batch::model::FanoutBudget::new(ceiling_units, 1)
            .unwrap_or_else(|_| unreachable!()),
        claim_policy: crate::waves::batch::model::FanoutClaimPolicy::Refuse,
        admission: crate::waves::batch::model::FanoutAdmissionState::Open,
        phase: crate::waves::batch::model::FanoutPhase::Active,
        stop_reason: None,
        lattice_bundle_id: None,
        lattice_bundle_identity: "a".repeat(64),
        lattice_workflow_name: "flake-update".to_string(),
        lattice_workflow_revision: "b".repeat(64),
        params_identity: "c".repeat(64),
        params: alloc::collections::BTreeMap::new(),
        env_bindings: alloc::collections::BTreeMap::new(),
        children,
        created_at_ms: 100,
        updated_at_ms: 100,
        completed_at_ms: None,
    }
}
