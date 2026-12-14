use alloc::string::ToString;

/// Input parameters for proving a Cairn artifact markdown update.
#[derive(Clone, Copy, Debug)]
pub struct CairnArtifactUpdateInput<'a> {
    pub repository: &'a str,
    pub change_id: &'a str,
    pub project_has_checkout: bool,
    pub archived: bool,
    pub artifact: &'a str,
    pub content: &'a str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CairnArtifactUpdatePayload {
    pub repository: crate::wire_types::RepoSlug,
    pub change_id: crate::wire_types::CairnChangeId,
    pub artifact: alloc::string::String,
    pub content: alloc::string::String,
}
pub type VerifiedCairnArtifactUpdate =
    crate::surface::attest::VerifiedAction<CairnArtifactUpdatePayload>;

/// Prove that updating a Cairn markdown artifact is authorized and on an active change.
pub fn prove_cairn_artifact_update(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    input: &CairnArtifactUpdateInput<'_>,
) -> Result<VerifiedCairnArtifactUpdate, crate::surface::attest::ActionBlock> {
    let (repo, cid) = crate::surface::attest::primer::epsilon::prove_active_cairn_change(
        auth,
        input.repository,
        input.change_id,
        input.project_has_checkout,
        input.archived,
    )?;
    let artifact_norm = input.artifact.trim().to_ascii_lowercase();
    if !matches!(artifact_norm.as_str(), "proposal" | "design" | "tasks") {
        return Err(crate::surface::attest::ActionBlock::InvalidInput {
            field: "artifact",
            detail: "must be one of `proposal`, `design`, or `tasks`".to_string(),
        });
    }
    let content = crate::surface::attest::primer::epsilon::validate_bounded_multiline(
        input.content,
        "content",
        crate::surface::attest::MAX_CAIRN_ARTIFACT_BYTES,
    )?;
    Ok(crate::surface::attest::VerifiedAction::new(
        CairnArtifactUpdatePayload {
            repository: repo,
            change_id: cid,
            artifact: artifact_norm,
            content,
        },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CairnValidatePayload {
    pub repository: crate::wire_types::RepoSlug,
    pub change_id: crate::wire_types::CairnChangeId,
}
pub type VerifiedCairnValidate = crate::surface::attest::VerifiedAction<CairnValidatePayload>;

/// Prove that validating a Cairn change's gates is authorized and targeting an active change.
pub fn prove_cairn_validate(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    repository: &str,
    change_id: &str,
    project_has_checkout: bool,
    archived: bool,
) -> Result<VerifiedCairnValidate, crate::surface::attest::ActionBlock> {
    let (repository, change_id) =
        crate::surface::attest::primer::epsilon::prove_active_cairn_change(
            auth,
            repository,
            change_id,
            project_has_checkout,
            archived,
        )?;
    Ok(crate::surface::attest::VerifiedAction::new(
        CairnValidatePayload {
            repository,
            change_id,
        },
    ))
}

/// Input parameters for proving a Cairn dependency mutation.
#[derive(Clone, Copy, Debug)]
pub struct CairnDependInput<'a> {
    pub repository: &'a str,
    pub change_id: &'a str,
    pub dependency: &'a str,
    pub add: bool,
    pub project_has_checkout: bool,
    pub archived: bool,
    pub active_graph: &'a alloc::collections::BTreeMap<
        alloc::string::String,
        alloc::vec::Vec<alloc::string::String>,
    >,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CairnDependPayload {
    pub repository: crate::wire_types::RepoSlug,
    pub change_id: crate::wire_types::CairnChangeId,
    pub dependency: crate::wire_types::CairnChangeId,
    pub add: bool,
}
pub type VerifiedCairnDepend = crate::surface::attest::VerifiedAction<CairnDependPayload>;

fn graph_reaches(
    graph: &alloc::collections::BTreeMap<
        alloc::string::String,
        alloc::vec::Vec<alloc::string::String>,
    >,
    start: &str,
    target: &str,
) -> bool {
    let mut visited = alloc::collections::BTreeSet::new();
    let max_entries = graph
        .values()
        .map(alloc::vec::Vec::len)
        .sum::<usize>()
        .saturating_add(1);
    let mut stack = alloc::vec::Vec::with_capacity(max_entries);
    stack.push(start);
    while let Some(node) = stack.pop() {
        if node == target {
            return true;
        }
        if !visited.insert(node) {
            continue;
        }
        if let Some(neighbors) = graph.get(node) {
            for next in neighbors {
                if stack.len() < max_entries {
                    stack.push(next.as_str());
                }
            }
        }
    }
    false
}

fn validate_cairn_depend_add(
    cid: &crate::wire_types::CairnChangeId,
    dep: &crate::wire_types::CairnChangeId,
    active_graph: &alloc::collections::BTreeMap<
        alloc::string::String,
        alloc::vec::Vec<alloc::string::String>,
    >,
) -> Result<(), crate::surface::attest::ActionBlock> {
    if dep == cid {
        return Err(crate::surface::attest::ActionBlock::CairnSelfDependency);
    }
    if !active_graph.contains_key(dep.as_str()) {
        return Err(crate::surface::attest::ActionBlock::CairnDependencyMissing);
    }
    let current_deps = active_graph
        .get(cid.as_str())
        .map(alloc::vec::Vec::as_slice)
        .unwrap_or(&[]);
    if current_deps.iter().any(|existing| existing == dep.as_str()) {
        return Err(crate::surface::attest::ActionBlock::InvalidInput {
            field: "dependency",
            detail: "dependency is already present".to_string(),
        });
    }
    if current_deps.len() >= crate::surface::attest::MAX_CAIRN_DEPS {
        return Err(crate::surface::attest::ActionBlock::CairnDependencyLimit);
    }
    if graph_reaches(active_graph, dep.as_str(), cid.as_str()) {
        return Err(crate::surface::attest::ActionBlock::CairnDependencyCycle);
    }
    Ok(())
}

/// Prove that adding or removing a Cairn `depends_on` edge is authorized,
/// non-archived, non-self, non-missing, bounded, and acyclic.
pub fn prove_cairn_depend(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    input: &CairnDependInput<'_>,
) -> Result<VerifiedCairnDepend, crate::surface::attest::ActionBlock> {
    let (repo, cid) = crate::surface::attest::primer::epsilon::prove_cairn_change_base(
        auth,
        input.repository,
        input.change_id,
        input.project_has_checkout,
    )?;
    let dep = crate::surface::attest::primer::epsilon::parse_cairn_change_id(
        input.dependency,
        "dependency",
    )?;
    if input.archived {
        return Err(crate::surface::attest::ActionBlock::CairnArchived);
    }
    if input.add {
        validate_cairn_depend_add(&cid, &dep, input.active_graph)?;
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        CairnDependPayload {
            repository: repo,
            change_id: cid,
            dependency: dep,
            add: input.add,
        },
    ))
}
