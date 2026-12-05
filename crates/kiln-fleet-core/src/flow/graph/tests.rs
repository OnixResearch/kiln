use alloc::string::ToString;

struct SampleDeps {
    no_deps: alloc::vec::Vec<alloc::string::String>,
    dep_base: alloc::vec::Vec<alloc::string::String>,
    dep_a: alloc::vec::Vec<alloc::string::String>,
    dep_b: alloc::vec::Vec<alloc::string::String>,
}

fn sample_deps() -> SampleDeps {
    SampleDeps {
        no_deps: alloc::vec::Vec::new(),
        dep_base: alloc::vec!["todo-base".to_string()],
        dep_a: alloc::vec!["cyc-a".to_string()],
        dep_b: alloc::vec!["cyc-b".to_string()],
    }
}

fn sample_candidates(deps: &SampleDeps) -> alloc::vec::Vec<super::CairnLaunchCandidate<'_>> {
    alloc::vec![
        super::CairnLaunchCandidate {
            repository: "onixcomputer/onix-core",
            change_id: "done-standalone",
            archived: false,
            task_done: 60,
            task_total: 60,
            depends_on: &deps.no_deps,
        },
        super::CairnLaunchCandidate {
            repository: "onixcomputer/onix-core",
            change_id: "todo-base",
            archived: false,
            task_done: 2,
            task_total: 5,
            depends_on: &deps.no_deps,
        },
        super::CairnLaunchCandidate {
            repository: "onixcomputer/onix-core",
            change_id: "done-with-todo-dep",
            archived: false,
            task_done: 4,
            task_total: 4,
            depends_on: &deps.dep_base,
        },
        super::CairnLaunchCandidate {
            repository: "onixcomputer/onix-core",
            change_id: "archived-change",
            archived: true,
            task_done: 0,
            task_total: 3,
            depends_on: &deps.no_deps,
        },
        super::CairnLaunchCandidate {
            repository: "onixresearch/all-done",
            change_id: "only-done",
            archived: false,
            task_done: 5,
            task_total: 5,
            depends_on: &deps.no_deps,
        },
        super::CairnLaunchCandidate {
            repository: "onixresearch/cyclic",
            change_id: "cyc-a",
            archived: false,
            task_done: 0,
            task_total: 2,
            depends_on: &deps.dep_b,
        },
        super::CairnLaunchCandidate {
            repository: "onixresearch/cyclic",
            change_id: "cyc-b",
            archived: false,
            task_done: 0,
            task_total: 2,
            depends_on: &deps.dep_a,
        },
    ]
}

#[test]
fn evaluates_launchable_completed_archived_and_missing_dags() {
    let deps = sample_deps();
    let candidates = sample_candidates(&deps);

    assert_eq!(
        super::evaluate_cairn_dag_launchability(&candidates, "", None),
        super::CairnDagLaunchability::RepositoryEmpty
    );
    assert_eq!(
        super::evaluate_cairn_dag_launchability(&candidates, "onixresearch/empty", None),
        super::CairnDagLaunchability::NoActiveChanges
    );
    assert_eq!(
        super::evaluate_cairn_dag_launchability(
            &candidates,
            "onixcomputer/onix-core",
            Some("done-standalone"),
        ),
        super::CairnDagLaunchability::AllTasksCompleted { active_nodes: 1 }
    );
    let done_with_dep = super::evaluate_cairn_dag_launchability(
        &candidates,
        "onixcomputer/onix-core",
        Some("done-with-todo-dep"),
    );
    assert_eq!(
        done_with_dep,
        super::CairnDagLaunchability::RootAlreadyCompleted {
            incomplete_ancestors: 1,
        }
    );
    assert!(!done_with_dep.is_launchable());
    assert!(!done_with_dep.root_ready());
    assert_eq!(done_with_dep.launchable_nodes(), 0);
    assert_eq!(done_with_dep.incomplete_ancestors(), 1);
    assert!(
        done_with_dep
            .block_reason()
            .is_some_and(|reason| reason.contains("complete"))
    );
    assert_eq!(done_with_dep.badge_label(), "ROOT TASKS DONE");
    assert_eq!(
        super::evaluate_cairn_dag_launchability(
            &candidates,
            "onixcomputer/onix-core",
            Some("archived-change"),
        ),
        super::CairnDagLaunchability::RootArchived
    );
    assert_eq!(
        super::evaluate_cairn_dag_launchability(
            &candidates,
            "onixcomputer/onix-core",
            Some("does-not-exist"),
        ),
        super::CairnDagLaunchability::RootNotFound
    );
}

#[test]
fn evaluates_all_done_and_cyclic_dags() {
    let deps = sample_deps();
    let candidates = sample_candidates(&deps);

    assert_eq!(
        super::evaluate_cairn_dag_launchability(&candidates, "onixresearch/all-done", None),
        super::CairnDagLaunchability::AllTasksCompleted { active_nodes: 1 }
    );
    assert_eq!(
        super::evaluate_cairn_dag_launchability(&candidates, "onixresearch/cyclic", None),
        super::CairnDagLaunchability::DependencyCycle
    );
    assert_eq!(
        super::evaluate_cairn_dag_launchability(&candidates, "onixresearch/cyclic", Some("cyc-a")),
        super::CairnDagLaunchability::DependencyCycle
    );
}

#[test]
fn dogfooding_completed_roots_never_launch_and_ancestor_blocked_waves_are_distinguished() {
    let no_deps: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
    let dep_extend = alloc::vec!["extend-ci-triggers".to_string()];
    let dep_fence = alloc::vec!["fence-trusted-workflow-effects".to_string()];
    let dep_shadow = alloc::vec!["shadow-buildbot-parity".to_string()];
    let dep_done_base = alloc::vec!["done-base".to_string()];

    let candidates = alloc::vec![
        super::CairnLaunchCandidate {
            repository: "onixresearch/kiln",
            change_id: "extend-ci-triggers",
            archived: false,
            task_done: 2,
            task_total: 3,
            depends_on: &no_deps,
        },
        super::CairnLaunchCandidate {
            repository: "onixresearch/kiln",
            change_id: "fence-trusted-workflow-effects",
            archived: false,
            task_done: 4,
            task_total: 4,
            depends_on: &dep_extend,
        },
        super::CairnLaunchCandidate {
            repository: "onixresearch/kiln",
            change_id: "qualify-forge-ci-projections",
            archived: false,
            task_done: 3,
            task_total: 3,
            depends_on: &dep_fence,
        },
        super::CairnLaunchCandidate {
            repository: "onixresearch/kiln",
            change_id: "shadow-buildbot-parity",
            archived: false,
            task_done: 1,
            task_total: 3,
            depends_on: &no_deps,
        },
        super::CairnLaunchCandidate {
            repository: "onixresearch/kiln",
            change_id: "cut-over-onix-core-ci",
            archived: false,
            task_done: 0,
            task_total: 3,
            depends_on: &dep_shadow,
        },
        super::CairnLaunchCandidate {
            repository: "onixresearch/kiln",
            change_id: "stream-exact-build-discovery",
            archived: false,
            task_done: 0,
            task_total: 4,
            depends_on: &no_deps,
        },
        super::CairnLaunchCandidate {
            repository: "onixresearch/kiln",
            change_id: "done-base",
            archived: false,
            task_done: 2,
            task_total: 2,
            depends_on: &no_deps,
        },
        super::CairnLaunchCandidate {
            repository: "onixresearch/kiln",
            change_id: "ready-after-done",
            archived: false,
            task_done: 0,
            task_total: 2,
            depends_on: &dep_done_base,
        },
        super::CairnLaunchCandidate {
            repository: "onixresearch/kiln",
            change_id: "done-after-done",
            archived: false,
            task_done: 1,
            task_total: 1,
            depends_on: &dep_done_base,
        },
    ];

    // 100%-completed root with direct incomplete ancestor must never report launchable.
    let fence = super::evaluate_cairn_dag_launchability(
        &candidates,
        "onixresearch/kiln",
        Some("fence-trusted-workflow-effects"),
    );
    assert_eq!(
        fence,
        super::CairnDagLaunchability::RootAlreadyCompleted {
            incomplete_ancestors: 1,
        }
    );
    assert!(!fence.is_launchable());
    assert!(!fence.root_ready());
    assert_eq!(fence.incomplete_ancestors(), 1);
    assert_eq!(fence.launchable_nodes(), 0);
    assert!(fence.block_reason().is_some());

    // 100%-completed root with transitive incomplete ancestor must also report RootAlreadyCompleted.
    let qualify = super::evaluate_cairn_dag_launchability(
        &candidates,
        "onixresearch/kiln",
        Some("qualify-forge-ci-projections"),
    );
    assert_eq!(
        qualify,
        super::CairnDagLaunchability::RootAlreadyCompleted {
            incomplete_ancestors: 1,
        }
    );
    assert!(!qualify.is_launchable());
    assert!(!qualify.root_ready());

    // Incomplete root depending on an incomplete ancestor is launchable as a DAG wave,
    // but root_ready is false and incomplete_ancestors is 1.
    let cut_over = super::evaluate_cairn_dag_launchability(
        &candidates,
        "onixresearch/kiln",
        Some("cut-over-onix-core-ci"),
    );
    assert_eq!(
        cut_over,
        super::CairnDagLaunchability::Launchable {
            launchable_nodes: 2,
            total_active_nodes: 2,
            incomplete_ancestors: 1,
        }
    );
    assert!(cut_over.is_launchable());
    assert!(!cut_over.root_ready());
    assert_eq!(cut_over.incomplete_ancestors(), 1);
    assert_eq!(cut_over.launchable_nodes(), 2);
    assert_eq!(cut_over.badge_label(), "DAG WAVE READY");

    // Incomplete root with no dependencies is both launchable and root_ready.
    let discovery = super::evaluate_cairn_dag_launchability(
        &candidates,
        "onixresearch/kiln",
        Some("stream-exact-build-discovery"),
    );
    assert_eq!(
        discovery,
        super::CairnDagLaunchability::Launchable {
            launchable_nodes: 1,
            total_active_nodes: 1,
            incomplete_ancestors: 0,
        }
    );
    assert!(discovery.is_launchable());
    assert!(discovery.root_ready());
    assert_eq!(discovery.incomplete_ancestors(), 0);
    assert_eq!(discovery.badge_label(), "LAUNCHABLE");

    // Incomplete root whose only ancestor is already 100% complete is immediately root_ready.
    let ready_after_done = super::evaluate_cairn_dag_launchability(
        &candidates,
        "onixresearch/kiln",
        Some("ready-after-done"),
    );
    assert_eq!(
        ready_after_done,
        super::CairnDagLaunchability::Launchable {
            launchable_nodes: 1,
            total_active_nodes: 2,
            incomplete_ancestors: 0,
        }
    );
    assert!(ready_after_done.is_launchable());
    assert!(ready_after_done.root_ready());
    assert_eq!(ready_after_done.incomplete_ancestors(), 0);

    // Completed root whose ancestors are all completed returns AllTasksCompleted.
    let done_after_done = super::evaluate_cairn_dag_launchability(
        &candidates,
        "onixresearch/kiln",
        Some("done-after-done"),
    );
    assert_eq!(
        done_after_done,
        super::CairnDagLaunchability::AllTasksCompleted { active_nodes: 2 }
    );
    assert!(!done_after_done.is_launchable());
    assert!(!done_after_done.root_ready());
    assert_eq!(done_after_done.incomplete_ancestors(), 0);

    // Repo-wide selection still launches all incomplete active nodes.
    let repo_wide = super::evaluate_cairn_dag_launchability(&candidates, "onixresearch/kiln", None);
    assert_eq!(
        repo_wide,
        super::CairnDagLaunchability::Launchable {
            launchable_nodes: 5,
            total_active_nodes: 9,
            incomplete_ancestors: 0,
        }
    );
    assert!(repo_wide.is_launchable());
    assert!(repo_wide.root_ready());
}

#[test]
fn trimmed_depends_on_edges_are_respected_for_cycles_and_ancestors() {
    let dep_root = alloc::vec![alloc::string::String::from(" dep-a ")];
    let dep_cycle = alloc::vec![alloc::string::String::from("\troot-c\n")];
    let no_deps: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();

    let cyclic = [
        super::CairnLaunchCandidate {
            repository: "onixresearch/kiln",
            change_id: " root-c ",
            archived: false,
            task_done: 0,
            task_total: 2,
            depends_on: &dep_root,
        },
        super::CairnLaunchCandidate {
            repository: "onixresearch/kiln",
            change_id: "dep-a",
            archived: false,
            task_done: 0,
            task_total: 2,
            depends_on: &dep_cycle,
        },
    ];
    assert_eq!(
        super::evaluate_cairn_dag_launchability(&cyclic, "onixresearch/kiln", Some("root-c")),
        super::CairnDagLaunchability::DependencyCycle
    );

    let acyclic = [
        super::CairnLaunchCandidate {
            repository: "onixresearch/kiln",
            change_id: "root-c",
            archived: false,
            task_done: 2,
            task_total: 2,
            depends_on: &dep_root,
        },
        super::CairnLaunchCandidate {
            repository: "onixresearch/kiln",
            change_id: "dep-a",
            archived: false,
            task_done: 0,
            task_total: 2,
            depends_on: &no_deps,
        },
    ];
    assert_eq!(
        super::evaluate_cairn_dag_launchability(&acyclic, "onixresearch/kiln", Some("root-c")),
        super::CairnDagLaunchability::RootAlreadyCompleted {
            incomplete_ancestors: 1
        }
    );
}
