//! Multi-path discovery and read-content scope aggregation for restricted views.

struct OpPass<'r, 'ra, 'b, 'aa> {
    repo: &'r super::super::model::RestrictedSourceRepo<'ra>,
    payload: &'r [u8],
    access: &'b mut super::super::model::RestrictedSourceAccess<'aa>,
    operation: kiln_review_core::projection::authority::SourceViewOperation,
    ceiling: &'r kiln_review_core::projection::disclosure::ViewCeiling,
    denied_subtrees: std::collections::BTreeSet<kiln_review_core::projection::authority::PathScope>,
}

struct ScopeBatch {
    scopes: Vec<kiln_review_core::projection::authority::EffectiveSourceScope>,
    grant_paths: std::collections::BTreeSet<kiln_review_core::projection::authority::PathScope>,
}

impl ScopeBatch {
    fn new() -> Self {
        Self {
            scopes: Vec::new(),
            grant_paths: std::collections::BTreeSet::new(),
        }
    }

    fn can_add_path(&self, path: &kiln_review_core::projection::authority::PathScope) -> bool {
        self.grant_paths.contains(path)
            || self.grant_paths.len() < kiln_review_core::projection::authority::MAX_SOURCE_GRANTS
    }

    fn push(
        &mut self,
        scope: kiln_review_core::projection::authority::EffectiveSourceScope,
    ) -> bool {
        if scope.grants().is_empty() {
            return false;
        }
        let new_count = scope
            .grants()
            .iter()
            .filter(|grant| !self.grant_paths.contains(&grant.path))
            .count();
        if self.grant_paths.len().saturating_add(new_count)
            > kiln_review_core::projection::authority::MAX_SOURCE_GRANTS
        {
            return false;
        }
        for grant in scope.grants() {
            self.grant_paths.insert(grant.path.clone());
        }
        self.scopes.push(scope);
        true
    }

    fn collect_for_op(
        &mut self,
        pass: &mut OpPass<'_, '_, '_, '_>,
        entries: &[kiln_review_core::projection::SourceEntry],
    ) {
        if pass.operation
            == kiln_review_core::projection::authority::SourceViewOperation::ReadContent
            && (!pass.ceiling.operations().contains(&pass.operation) || entries.is_empty())
        {
            return;
        }
        let root = kiln_review_core::projection::authority::PathScope::root();
        if self.can_add_path(&root)
            && let Some(root_scope) = super::check::authorize_source_op(
                pass.repo,
                pass.operation,
                root.clone(),
                pass.payload,
                pass.access,
            )
            && self.push(root_scope)
        {
            return;
        }
        pass.denied_subtrees.insert(root);
        self.collect_ceiling_paths(pass);
        self.collect_entry_scopes(pass, entries);
    }

    fn collect_ceiling_paths(&mut self, pass: &mut OpPass<'_, '_, '_, '_>) {
        for cpath in pass.ceiling.paths() {
            if !self.can_add_path(cpath) || pass.denied_subtrees.contains(cpath) {
                continue;
            }
            if let Some(scope) = super::check::authorize_source_op(
                pass.repo,
                pass.operation,
                cpath.clone(),
                pass.payload,
                pass.access,
            ) {
                let _ = self.push(scope);
            } else if cpath.subtree {
                pass.denied_subtrees.insert(cpath.clone());
            }
        }
    }

    fn collect_entry_scopes(
        &mut self,
        pass: &mut OpPass<'_, '_, '_, '_>,
        entries: &[kiln_review_core::projection::SourceEntry],
    ) {
        let is_discover = pass.operation
            == kiln_review_core::projection::authority::SourceViewOperation::Discover;
        for entry in entries {
            if is_discover
                && self.grant_paths.len()
                    >= kiln_review_core::projection::authority::MAX_SOURCE_GRANTS
            {
                break;
            }
            if !pass.repo.definition.selects(&entry.path)
                || !pass.ceiling.allows(pass.operation, &entry.path)
                || self
                    .scopes
                    .iter()
                    .any(|scope| scope.permits(pass.operation, &entry.path))
            {
                continue;
            }
            let is_admitted = self.try_entry_prefixes(pass, &entry.path);
            if !is_admitted {
                self.try_exact_entry(pass, &entry.path);
            }
        }
    }

    fn try_entry_prefixes(&mut self, pass: &mut OpPass<'_, '_, '_, '_>, entry_path: &str) -> bool {
        let parts: Vec<&str> = entry_path.split('/').collect();
        for end in 1..parts.len() {
            let prefix = parts
                .get(..end)
                .map(|slice| slice.join("/"))
                .unwrap_or_default();
            let Some(dir_scope) =
                kiln_review_core::projection::authority::PathScope::from_path(&prefix, true)
            else {
                continue;
            };
            if !pass.ceiling.contains(&dir_scope)
                || pass.denied_subtrees.contains(&dir_scope)
                || !self.can_add_path(&dir_scope)
            {
                continue;
            }
            if let Some(scope) = super::check::authorize_source_op(
                pass.repo,
                pass.operation,
                dir_scope.clone(),
                pass.payload,
                pass.access,
            ) {
                if self.push(scope) {
                    return true;
                }
            } else {
                pass.denied_subtrees.insert(dir_scope);
            }
        }
        false
    }

    fn try_exact_entry(&mut self, pass: &mut OpPass<'_, '_, '_, '_>, entry_path: &str) {
        if let Some(entry_scope) =
            kiln_review_core::projection::authority::PathScope::from_path(entry_path, false)
            && self.can_add_path(&entry_scope)
            && let Some(scope) = super::check::authorize_source_op(
                pass.repo,
                pass.operation,
                entry_scope,
                pass.payload,
                pass.access,
            )
        {
            let _ = self.push(scope);
        }
    }
}

pub(super) fn admit_best_discovery_view(
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    payload: &[u8],
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> Option<(
    kiln_review_core::projection::authority::EffectiveSourceScope,
    kiln_review_core::projection::disclosure::AudienceView,
    kiln_review_core::projection::AdmittedPartialView,
)> {
    let ceiling =
        kiln_review_core::projection::disclosure::ViewCeiling::from_definition(repo.definition);
    let mut batch = ScopeBatch::new();
    {
        let mut pass = OpPass {
            repo,
            payload,
            access,
            operation: kiln_review_core::projection::authority::SourceViewOperation::Discover,
            ceiling: &ceiling,
            denied_subtrees: std::collections::BTreeSet::new(),
        };
        batch.collect_for_op(&mut pass, &repo.facts.entries);
    }
    if batch.scopes.is_empty() {
        return None;
    }
    let disc_scope =
        kiln_review_core::projection::authority::EffectiveSourceScope::join(&batch.scopes).ok()?;
    let disc_selection = kiln_review_core::projection::disclosure::ScopedSelection::for_holder(
        &disc_scope,
        &ceiling,
    );
    let disc_filtered = disc_selection.filter_facts(repo.facts).ok()?;
    {
        let mut pass = OpPass {
            repo,
            payload,
            access,
            operation: kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
            ceiling: &ceiling,
            denied_subtrees: std::collections::BTreeSet::new(),
        };
        batch.collect_for_op(&mut pass, &disc_filtered.entries);
    }
    let joined =
        kiln_review_core::projection::authority::EffectiveSourceScope::join(&batch.scopes).ok()?;
    let (partial, view) = super::check::build_restricted_view(repo, &joined, &ceiling, access)?;
    Some((joined, view, partial))
}
