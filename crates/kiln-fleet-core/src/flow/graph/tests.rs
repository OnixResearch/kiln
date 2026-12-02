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
    assert_eq!(
        super::evaluate_cairn_dag_launchability(
            &candidates,
            "onixcomputer/onix-core",
            Some("done-with-todo-dep"),
        ),
        super::CairnDagLaunchability::Launchable {
            launchable_nodes: 1,
            total_active_nodes: 2,
        }
    );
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
