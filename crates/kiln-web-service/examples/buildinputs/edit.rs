fn changed_origins(
    view: &super::types::View,
    edit: &super::types::SharedEdit,
) -> super::types::Result<std::collections::BTreeSet<String>> {
    let entries = view.materialized.entries();
    if !entries
        .iter()
        .any(|entry| entry.destination == edit.file.path)
    {
        return Err("the shared edit is outside its view".into());
    }
    std::fs::write(view.overlay.join(&edit.file.path), &edit.file.text)?;
    let mut changed = std::collections::BTreeSet::new();
    for entry in entries.iter().take(super::types::MAX_FILES) {
        if std::fs::read(view.overlay.join(&entry.destination))?
            != std::fs::read(view.input.join(&entry.destination))?
        {
            changed.insert(entry.destination.as_str());
        }
    }
    let manifest = view.complete.manifest();
    Ok(manifest
        .entries
        .iter()
        .filter(|entry| changed.contains(entry.destination.as_str()))
        .filter_map(|entry| match &entry.origin {
            kiln_review_core::projection::EntryOrigin::Native { path, .. } => Some(path.clone()),
            kiln_review_core::projection::EntryOrigin::Generated { .. } => None,
        })
        .collect())
}

/// Write the shared edit through its case's overlay, map the changed
/// entries back to their origins and decide the affected projects over the
/// full candidate's Cargo graph.
pub(super) fn apply_shared(
    corpus: &super::types::Corpus,
    views: &std::collections::BTreeMap<String, super::types::View>,
    graph: &kiln_ci_core::monorepo::GraphFacts,
) -> super::types::Result<super::types::EditRecord> {
    let edit = &corpus.shared_edit;
    let view = views
        .get(&edit.case)
        .ok_or("the shared edit names a case that was not planned")?;
    let origins = changed_origins(view, edit)?;
    let manifest = view.complete.manifest();
    let inputs = corpus
        .projects
        .iter()
        .map(|project| {
            Ok(kiln_ci_core::monorepo::ProjectInput {
                project_id: project.id.clone(),
                scope: Some(
                    kiln_ci_core::monorepo::admit_scope(&project.id, &project.scope)
                        .map_err(|error| error.to_string())?,
                ),
            })
        })
        .collect::<super::types::Result<Vec<_>>>()?;
    let decisions = kiln_ci_core::monorepo::affected(
        &inputs,
        &kiln_ci_core::monorepo::ChangedFiles::exact(origins.iter().cloned()),
        std::slice::from_ref(graph),
    );
    let projects = corpus
        .projects
        .iter()
        .map(|project| super::types::ProjectRecord {
            project: project.id.clone(),
            affected: decisions
                .decision(&project.id)
                .is_some_and(kiln_ci_core::monorepo::ProjectDecision::is_affected),
            in_view: manifest.entries.iter().any(|entry| match &entry.origin {
                kiln_review_core::projection::EntryOrigin::Native { path, .. } => {
                    under(&project.scope.root, path)
                }
                kiln_review_core::projection::EntryOrigin::Generated { .. } => false,
            }),
        })
        .collect();
    Ok(super::types::EditRecord {
        case: edit.case.clone(),
        changed: origins.into_iter().collect(),
        projects,
        decisions,
    })
}

/// Whether `path` lies below directory `root` (every path lies below "").
fn under(root: &str, path: &str) -> bool {
    root.is_empty()
        || path
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}
