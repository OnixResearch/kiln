const SEAL_NAME: &str = "Kiln projected writeback";
const SEAL_EMAIL: &str = "writeback@kiln.invalid";

// r[impl kiln.source.projection.writeback.scenario.sealed]
/// Seal `candidate` into a commit whose parent is its base revision in
/// `repository`, reading captured bytes from `overlay`, after admitting and
/// revalidating per-operation `SourceAuthority` (`ModifySource`,
/// `CreateSource`, `ReadContent`) bound to the candidate's attempt fence and
/// exact base revision. `base` must be the candidate's base facts. No
/// reference moves, and no Git blob or tree is written on authority denial.
pub fn seal(
    repository: &git2::Repository,
    overlay: &std::path::Path,
    base: &kiln_review_core::projection::ProjectionFacts,
    candidate: &kiln_review_core::projection::writeback::SealedCandidate,
    auth: &mut crate::worker::source_auth::SourceAuthorization<'_>,
) -> Result<git2::Oid, String> {
    let expected = candidate
        .reconstruct(base)
        .map_err(super::support::diagnostics)?;
    authorize_candidate_operations(candidate, auth)?;
    let base_commit = repository
        .find_commit(super::support::git_oid(
            candidate.base_revision(),
            "commit",
        )?)
        .map_err(|_| "the candidate's base commit is unavailable")?;
    let base_tree = base_commit.tree().map_err(|error| error.to_string())?;
    // Read and check every captured file before anything is written.
    let contents = collect_captured_contents(overlay, candidate)?;
    let tree = build_updated_tree(repository, &base_tree, candidate, contents)?;
    let changed = changed_paths(repository, &base_tree, &tree)?;
    let operated = candidate.changed_paths();
    if changed != operated {
        return Err(
            "the candidate tree differs from its base outside the captured operations".into(),
        );
    }
    if super::support::listing(&tree)? != expected {
        return Err("the candidate tree does not list the reconstructed candidate".into());
    }
    let signature = git2::Signature::new(SEAL_NAME, SEAL_EMAIL, &git2::Time::new(0, 0))
        .map_err(|error| error.to_string())?;
    repository
        .commit(
            None,
            &signature,
            &signature,
            &format!("Projected writeback {}\n", candidate.identity().as_str()),
            &tree,
            &[&base_commit],
        )
        .map_err(|error| error.to_string())
}

type CapturedEntry<'a> = (&'a str, Vec<u8>, git2::FileMode);

fn collect_captured_contents<'a>(
    overlay: &std::path::Path,
    candidate: &'a kiln_review_core::projection::writeback::SealedCandidate,
) -> Result<Vec<CapturedEntry<'a>>, String> {
    let max_entries = kiln_review_core::projection::writeback::MAX_OBSERVED_FILES;
    let mut contents = Vec::new();
    for operation in candidate.operations() {
        let (destination, object, kind) = match operation {
            kiln_review_core::projection::writeback::SourceOperation::Edit {
                destination,
                object,
                kind,
                ..
            }
            | kiln_review_core::projection::writeback::SourceOperation::Create {
                destination,
                object,
                kind,
                ..
            } => (destination, object, kind),
            // A rename or fork carries its origin's exact bytes to its new path.
            kiln_review_core::projection::writeback::SourceOperation::Rename {
                destination,
                expected,
                kind,
                ..
            }
            | kiln_review_core::projection::writeback::SourceOperation::Fork {
                destination,
                expected,
                kind,
                ..
            } => (destination, expected, kind),
            kiln_review_core::projection::writeback::SourceOperation::Delete { .. } => continue,
        };
        let bytes =
            super::support::read_file(&overlay.join(super::support::relative(destination)?))?;
        if super::support::blob_ref(&bytes)? != *object {
            return Err(format!("{destination}: the overlay changed after capture"));
        }
        if contents.len() >= max_entries {
            return Err("the candidate holds more operations than the observation bound".into());
        }
        contents.push((operation.path(), bytes, super::support::file_mode(*kind)?));
    }
    Ok(contents)
}

fn build_updated_tree<'repo>(
    repository: &'repo git2::Repository,
    base_tree: &git2::Tree<'repo>,
    candidate: &kiln_review_core::projection::writeback::SealedCandidate,
    contents: Vec<(&str, Vec<u8>, git2::FileMode)>,
) -> Result<git2::Tree<'repo>, String> {
    let mut update = git2::build::TreeUpdateBuilder::new();
    for (path, bytes, mode) in contents {
        let oid = repository.blob(&bytes).map_err(|error| error.to_string())?;
        update.upsert(path, oid, mode);
    }
    for operation in candidate.operations() {
        match operation {
            kiln_review_core::projection::writeback::SourceOperation::Delete { path, .. } => {
                update.remove(path.as_str());
            }
            kiln_review_core::projection::writeback::SourceOperation::Rename { from, .. } => {
                update.remove(from.as_str());
            }
            _ => {}
        }
    }
    let tree_oid = update
        .create_updated(repository, base_tree)
        .map_err(|error| error.to_string())?;
    repository
        .find_tree(tree_oid)
        .map_err(|error| error.to_string())
}

/// Every blob path that differs between two trees, without rename detection.
fn changed_paths(
    repository: &git2::Repository,
    base: &git2::Tree<'_>,
    tree: &git2::Tree<'_>,
) -> Result<std::collections::BTreeSet<String>, String> {
    let diff = repository
        .diff_tree_to_tree(Some(base), Some(tree), None)
        .map_err(|error| error.to_string())?;
    diff.deltas()
        .map(|delta| {
            delta
                .new_file()
                .path()
                .or_else(|| delta.old_file().path())
                .and_then(std::path::Path::to_str)
                .map(str::to_owned)
                .ok_or_else(|| "a changed path is not UTF-8".to_string())
        })
        .collect()
}

/// Authorize every `SourceOperation` of `candidate` against `auth` before any
/// Git blob or tree is written.
fn authorize_candidate_operations(
    candidate: &kiln_review_core::projection::writeback::SealedCandidate,
    auth: &mut crate::worker::source_auth::SourceAuthorization<'_>,
) -> Result<(), String> {
    let request_digest = *blake3::hash(candidate.identity().as_str().as_bytes()).as_bytes();
    for operation in candidate.operations() {
        match operation {
            kiln_review_core::projection::writeback::SourceOperation::Edit { path, .. }
            | kiln_review_core::projection::writeback::SourceOperation::Delete { path, .. } => {
                authorize_operation_path(
                    candidate,
                    kiln_review_core::projection::authority::SourceViewOperation::ModifySource,
                    path,
                    request_digest,
                    auth,
                )?;
            }
            kiln_review_core::projection::writeback::SourceOperation::Create { path, .. } => {
                authorize_operation_path(
                    candidate,
                    kiln_review_core::projection::authority::SourceViewOperation::CreateSource,
                    path,
                    request_digest,
                    auth,
                )?;
            }
            kiln_review_core::projection::writeback::SourceOperation::Rename { from, to, .. } => {
                authorize_operation_path(
                    candidate,
                    kiln_review_core::projection::authority::SourceViewOperation::ModifySource,
                    from,
                    request_digest,
                    auth,
                )?;
                authorize_operation_path(
                    candidate,
                    kiln_review_core::projection::authority::SourceViewOperation::CreateSource,
                    to,
                    request_digest,
                    auth,
                )?;
            }
            kiln_review_core::projection::writeback::SourceOperation::Fork { from, to, .. } => {
                authorize_operation_path(
                    candidate,
                    kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
                    from,
                    request_digest,
                    auth,
                )?;
                authorize_operation_path(
                    candidate,
                    kiln_review_core::projection::authority::SourceViewOperation::CreateSource,
                    to,
                    request_digest,
                    auth,
                )?;
            }
        }
    }
    Ok(())
}

fn authorize_operation_path(
    candidate: &kiln_review_core::projection::writeback::SealedCandidate,
    operation: kiln_review_core::projection::authority::SourceViewOperation,
    path: &str,
    request_digest: [u8; 32],
    auth: &mut crate::worker::source_auth::SourceAuthorization<'_>,
) -> Result<(), String> {
    let (manifest, _definition) = candidate.view();
    let scope_path = kiln_review_core::projection::authority::PathScope::from_path(path, false)
        .ok_or_else(|| format!("{path}: unsafe source path in sealed candidate"))?;
    let request = kiln_review_core::projection::authority::SourceAuthorityRequest {
        operation,
        repository: candidate.repository().clone(),
        snapshot: kiln_review_core::projection::authority::SnapshotRule::Exact {
            revision: candidate.base_revision().clone(),
        },
        view_binding: manifest.clone(),
        scope: kiln_review_core::projection::authority::OriginScope::Components { path: scope_path },
        request_digest,
        attempt: Some(kiln_review_core::projection::authority::AttemptFence {
            attempt: candidate.attempt().clone(),
            fence: candidate.fence(),
        }),
    };
    auth.authorize(&request).map(|_| ())
}
