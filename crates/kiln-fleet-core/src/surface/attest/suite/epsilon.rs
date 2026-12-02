use alloc::string::ToString;

#[test]
fn projects_sync_and_cairn_crud_witnesses() {
    let admin = super::token_caller(crate::tokens::TokenRole::Admin, &[]);
    let writer = super::token_caller(crate::tokens::TokenRole::RepoWriter, &[]);

    assert!(matches!(
        crate::surface::attest::prove_projects_sync_cairns(&writer, 1u64, None),
        Err(crate::surface::attest::ActionBlock::InsufficientRole { .. })
    ));
    assert_eq!(
        crate::surface::attest::prove_projects_sync_cairns(&admin, 0u64, None),
        Err(crate::surface::attest::ActionBlock::NoEnrolledProjects)
    );
    assert!(crate::surface::attest::prove_projects_sync_cairns(&admin, 2usize, None).is_ok());

    let create = crate::surface::attest::CairnCreateInput {
        repository: "onixresearch/kiln",
        change_id: "add-witnesses",
        project_has_checkout: true,
        already_exists: false,
        title: "Add witnesses",
    };
    assert_eq!(
        crate::surface::attest::prove_cairn_create(
            &writer,
            &crate::surface::attest::CairnCreateInput {
                already_exists: true,
                ..create
            }
        ),
        Err(crate::surface::attest::ActionBlock::CairnAlreadyExists)
    );
    assert!(crate::surface::attest::prove_cairn_create(&writer, &create).is_ok());

    let update = crate::surface::attest::CairnArtifactUpdateInput {
        repository: "onixresearch/kiln",
        change_id: "add-witnesses",
        project_has_checkout: true,
        archived: false,
        artifact: "proposal",
        content: "# Proposal\nDetails",
    };
    assert_eq!(
        crate::surface::attest::prove_cairn_artifact_update(
            &writer,
            &crate::surface::attest::CairnArtifactUpdateInput {
                archived: true,
                ..update
            }
        ),
        Err(crate::surface::attest::ActionBlock::CairnArchived)
    );
    assert!(crate::surface::attest::prove_cairn_artifact_update(&writer, &update).is_ok());
}

#[test]
fn cairn_promote_and_depend_witnesses() {
    let writer = super::token_caller(crate::tokens::TokenRole::RepoWriter, &[]);
    let author = super::token_caller(crate::tokens::TokenRole::PrAuthor, &[]);

    let promote = crate::surface::attest::CairnPromoteInput {
        repository: "onixresearch/kiln",
        change_id: "add-witnesses",
        project_has_checkout: true,
        is_dispatchable: true,
        archived: false,
        validation_passed: true,
        task_done: 1,
        task_total: 4,
        priority: 50,
        budget_attempts: 2,
    };
    assert!(matches!(
        crate::surface::attest::prove_cairn_promote(&author, &promote),
        Err(crate::surface::attest::ActionBlock::InsufficientRole { .. })
    ));
    assert_eq!(
        crate::surface::attest::prove_cairn_promote(
            &writer,
            &crate::surface::attest::CairnPromoteInput {
                is_dispatchable: false,
                ..promote
            }
        ),
        Err(crate::surface::attest::ActionBlock::ProjectObservedMode)
    );
    assert_eq!(
        crate::surface::attest::prove_cairn_promote(
            &writer,
            &crate::surface::attest::CairnPromoteInput {
                task_done: 4,
                task_total: 4,
                ..promote
            }
        ),
        Err(crate::surface::attest::ActionBlock::CairnTasksAlreadyCompleted)
    );
    assert!(crate::surface::attest::prove_cairn_promote(&writer, &promote).is_ok());

    let mut graph = alloc::collections::BTreeMap::new();
    graph.insert("a".to_string(), alloc::vec!["b".to_string()]);
    graph.insert("b".to_string(), alloc::vec![]);
    assert_eq!(
        crate::surface::attest::prove_cairn_depend(
            &writer,
            &crate::surface::attest::CairnDependInput {
                repository: "onixresearch/kiln",
                change_id: "b",
                dependency: "a",
                add: true,
                project_has_checkout: true,
                archived: false,
                active_graph: &graph,
            }
        ),
        Err(crate::surface::attest::ActionBlock::CairnDependencyCycle)
    );
}

#[test]
fn slurm_cairn_dag_plan_vs_launch_witnesses() {
    let author = super::token_caller(crate::tokens::TokenRole::PrAuthor, &[]);
    let no_deps: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
    let done_candidates = alloc::vec![crate::cairn_dag::CairnLaunchCandidate {
        repository: "onixresearch/kiln",
        change_id: "done-only",
        archived: false,
        task_done: 3,
        task_total: 3,
        depends_on: &no_deps,
    }];
    let ready = super::slurm_ready();
    let done_input = crate::surface::attest::SlurmCairnDagInput {
        candidates: &done_candidates,
        repository: "onixresearch/kiln",
        root_change_id: Some("done-only"),
        project_has_checkout: true,
        agent_kind: Some("omp"),
        partition: Some("cpu"),
        cpus: None,
        memory_mb: None,
        time_limit_minutes: None,
        slurm: Some(&ready),
    };
    assert!(crate::surface::attest::prove_slurm_cairn_dag_plan(&author, &done_input).is_ok());
    assert_eq!(
        crate::surface::attest::prove_slurm_cairn_dag_launch(&author, &done_input),
        Err(crate::surface::attest::ActionBlock::CairnDag(
            crate::cairn_dag::CairnDagLaunchability::AllTasksCompleted { active_nodes: 1 }
        ))
    );
    assert_eq!(
        crate::surface::attest::prove_slurm_cairn_dag_plan(
            &author,
            &crate::surface::attest::SlurmCairnDagInput {
                project_has_checkout: false,
                ..done_input
            }
        ),
        Err(crate::surface::attest::ActionBlock::ProjectMissingCheckout)
    );
    assert_eq!(
        crate::surface::attest::prove_slurm_cairn_dag_plan(
            &author,
            &crate::surface::attest::SlurmCairnDagInput {
                partition: Some("secret-gpu"),
                ..done_input
            }
        ),
        Err(crate::surface::attest::ActionBlock::SlurmPartitionNotAllowed)
    );
}
