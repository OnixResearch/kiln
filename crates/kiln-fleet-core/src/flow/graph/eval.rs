/// Evaluate whether a live Slurm Cairn DAG launch for `repository` (optionally
/// scoped to `root_change_id` and its transitive active `depends_on` ancestors)
/// is valid and has at least one incomplete node to submit.
///
/// When `root_change_id` is selected and the root itself already has 100% completed
/// tasks, the selection is never launchable (`AllTasksCompleted` if all transitive
/// prerequisites are also complete, or `RootAlreadyCompleted` if unfinished
/// prerequisites remain).
#[must_use]
pub fn evaluate_cairn_dag_launchability(
    candidates: &[super::CairnLaunchCandidate<'_>],
    repository: &str,
    root_change_id: Option<&str>,
) -> super::CairnDagLaunchability {
    let repo = repository.trim();
    if repo.is_empty() {
        return super::CairnDagLaunchability::RepositoryEmpty;
    }

    let (active, archived) = partition_repo_candidates(candidates, repo);
    let (included, resolved_root) = match select_subgraph(&active, &archived, root_change_id) {
        Ok(selected) => selected,
        Err(verdict) => return verdict,
    };

    if has_dependency_cycle(&active, &included) {
        return super::CairnDagLaunchability::DependencyCycle;
    }

    if let Some(root_key) = resolved_root {
        let is_root_complete = active.get(root_key).is_some_and(|node| {
            super::cairn_change_tasks_complete(node.task_done, node.task_total)
        });
        let incomplete_ancestors = included
            .iter()
            .filter(|&&id| id != root_key)
            .filter_map(|id| active.get(id))
            .filter(|node| !super::cairn_change_tasks_complete(node.task_done, node.task_total))
            .count();

        if is_root_complete {
            return if incomplete_ancestors == 0 {
                super::CairnDagLaunchability::AllTasksCompleted {
                    active_nodes: included.len(),
                }
            } else {
                super::CairnDagLaunchability::RootAlreadyCompleted {
                    incomplete_ancestors,
                }
            };
        }

        return super::CairnDagLaunchability::Launchable {
            launchable_nodes: incomplete_ancestors.saturating_add(1),
            total_active_nodes: included.len(),
            incomplete_ancestors,
        };
    }

    let launchable_nodes = included
        .iter()
        .filter_map(|id| active.get(id))
        .filter(|node| !super::cairn_change_tasks_complete(node.task_done, node.task_total))
        .count();

    if launchable_nodes == 0 {
        super::CairnDagLaunchability::AllTasksCompleted {
            active_nodes: included.len(),
        }
    } else {
        super::CairnDagLaunchability::Launchable {
            launchable_nodes,
            total_active_nodes: included.len(),
            incomplete_ancestors: 0,
        }
    }
}

fn partition_repo_candidates<'a>(
    candidates: &'a [super::CairnLaunchCandidate<'a>],
    repo: &str,
) -> (
    alloc::collections::BTreeMap<&'a str, super::CairnLaunchCandidate<'a>>,
    alloc::collections::BTreeSet<&'a str>,
) {
    let matching = candidates
        .iter()
        .filter(|candidate| candidate.repository.trim().eq_ignore_ascii_case(repo));
    let active = matching
        .clone()
        .filter(|candidate| !candidate.archived)
        .filter_map(|candidate| {
            let id = candidate.change_id.trim();
            (!id.is_empty()).then_some((id, *candidate))
        })
        .collect();
    let archived = matching
        .filter(|candidate| candidate.archived)
        .filter_map(|candidate| {
            let id = candidate.change_id.trim();
            (!id.is_empty()).then_some(id)
        })
        .collect();
    (active, archived)
}

type SelectedSubgraph<'a> = (alloc::collections::BTreeSet<&'a str>, Option<&'a str>);

fn select_subgraph<'a>(
    active: &alloc::collections::BTreeMap<&'a str, super::CairnLaunchCandidate<'a>>,
    archived: &alloc::collections::BTreeSet<&'a str>,
    root_change_id: Option<&str>,
) -> Result<SelectedSubgraph<'a>, super::CairnDagLaunchability> {
    let Some(root) = root_change_id.map(str::trim).filter(|s| !s.is_empty()) else {
        if active.is_empty() {
            return Err(super::CairnDagLaunchability::NoActiveChanges);
        }
        return Ok((active.keys().copied().collect(), None));
    };
    let Some((&root_key, _)) = active.get_key_value(root) else {
        return Err(if archived.contains(root) {
            super::CairnDagLaunchability::RootArchived
        } else {
            super::CairnDagLaunchability::RootNotFound
        });
    };
    let mut visited = alloc::collections::BTreeSet::new();
    let mut queue = alloc::collections::VecDeque::with_capacity(active.len());
    visited.insert(root_key);
    queue.push_back(root_key);
    while let Some(curr) = queue.pop_front() {
        let Some(node) = active.get(curr) else {
            continue;
        };
        for dep in node.depends_on {
            if visited.len() >= active.len() {
                break;
            }
            let dep_trimmed = dep.trim();
            if let Some((&dep_key, _)) = active.get_key_value(dep_trimmed)
                && visited.insert(dep_key)
            {
                queue.push_back(dep_key);
            }
        }
    }
    Ok((visited, Some(root_key)))
}

fn has_dependency_cycle<'a>(
    active: &alloc::collections::BTreeMap<&'a str, super::CairnLaunchCandidate<'a>>,
    included: &alloc::collections::BTreeSet<&'a str>,
) -> bool {
    let mut in_degree: alloc::collections::BTreeMap<&'a str, usize> =
        included.iter().map(|&id| (id, 0usize)).collect();
    let mut dependents: alloc::collections::BTreeMap<&'a str, alloc::vec::Vec<&'a str>> = included
        .iter()
        .map(|&id| (id, alloc::vec::Vec::new()))
        .collect();
    populate_dependency_edges(active, included, &mut in_degree, &mut dependents);

    let mut ready: alloc::collections::BTreeSet<&'a str> = in_degree
        .iter()
        .filter_map(|(&id, &deg)| (deg == 0).then_some(id))
        .collect();
    let mut processed = 0usize;
    while let Some(next) = ready.pop_first() {
        processed = processed.saturating_add(1);
        let Some(children) = dependents.get(next) else {
            continue;
        };
        for &child in children {
            if let Some(deg) = in_degree.get_mut(child) {
                *deg = deg.saturating_sub(1);
                if *deg == 0 && ready.len() < included.len() {
                    ready.insert(child);
                }
            }
        }
    }
    processed != included.len()
}

fn populate_dependency_edges<'a>(
    active: &alloc::collections::BTreeMap<&'a str, super::CairnLaunchCandidate<'a>>,
    included: &alloc::collections::BTreeSet<&'a str>,
    in_degree: &mut alloc::collections::BTreeMap<&'a str, usize>,
    dependents: &mut alloc::collections::BTreeMap<&'a str, alloc::vec::Vec<&'a str>>,
) {
    for &id in included {
        let Some(node) = active.get(id) else {
            continue;
        };
        let unique_parents: alloc::collections::BTreeSet<&'a str> = node
            .depends_on
            .iter()
            .filter_map(|dep| included.get(dep.trim()).copied())
            .collect();
        if let Some(deg) = in_degree.get_mut(id) {
            *deg = unique_parents.len();
        }
        for parent in unique_parents {
            if let Some(children) = dependents.get_mut(parent)
                && children.len() < included.len()
            {
                children.push(id);
            }
        }
    }
}
