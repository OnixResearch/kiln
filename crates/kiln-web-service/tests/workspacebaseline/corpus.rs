pub(super) fn admit(corpus: &super::types::Corpus) -> super::types::Result {
    let is_safe = |path: &str| {
        !path.is_empty()
            && std::path::Path::new(path)
                .components()
                .all(|component| matches!(component, std::path::Component::Normal(_)))
    };
    let is_unique = |values: Vec<&str>| {
        values
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == values.len()
    };
    let file_paths: Vec<&str> = corpus.files.iter().map(|f| f.path.as_str()).collect();
    let projection_ids: Vec<&str> = corpus.projections.iter().map(|d| d.id.as_str()).collect();
    let attempt_ids: Vec<&str> = corpus.attempts.iter().map(String::as_str).collect();
    let dep_names: Vec<&str> = corpus
        .dependencies
        .iter()
        .map(|d| d.name.as_str())
        .collect();
    let is_files_valid = corpus
        .files
        .iter()
        .all(|file| is_safe(&file.path) && file.text.len() <= super::types::MAX_TEXT_BYTES);
    if corpus.schema != super::types::CORPUS_SCHEMA
        || corpus.files.is_empty()
        || corpus.files.len() > super::types::MAX_FILES
        || !(2..=super::types::MAX_PROJECTIONS).contains(&corpus.projections.len())
        || !(2..=super::types::MAX_ATTEMPTS).contains(&corpus.attempts.len())
        || !is_files_valid
        || !is_unique(file_paths)
        || !is_unique(projection_ids)
        || !is_unique(attempt_ids)
        || !is_unique(dep_names)
    {
        return Err("the corpus is malformed, duplicated or over bound".into());
    }
    Ok(())
}

/// One commit of the whole corpus at a fixed time and signature.
pub(super) fn commit(
    repository: &git2::Repository,
    corpus: &super::types::Corpus,
) -> super::types::Result<(
    git2::Oid,
    git2::Oid,
    std::collections::BTreeMap<String, git2::Oid>,
)> {
    let mut objects = std::collections::BTreeMap::new();
    let mut update = git2::build::TreeUpdateBuilder::new();
    for file in corpus.files.iter().take(super::types::MAX_FILES) {
        let oid = repository.blob(file.text.as_bytes())?;
        let mode = if file.executable {
            git2::FileMode::BlobExecutable
        } else {
            git2::FileMode::Blob
        };
        update.upsert(file.path.as_str(), oid, mode);
        if objects.len() < super::types::MAX_FILES {
            objects.insert(file.path.clone(), oid);
        }
    }
    let empty = repository.find_tree(repository.treebuilder(None)?.write()?)?;
    let tree = update.create_updated(repository, &empty)?;
    let signature = git2::Signature::new(
        "Kiln corpus",
        "corpus@example.invalid",
        &git2::Time::new(0, 0),
    )?;
    let commit = repository.commit(
        None,
        &signature,
        &signature,
        "Shared projected-workspace corpus",
        &repository.find_tree(tree)?,
        &[],
    )?;
    Ok((commit, tree, objects))
}

pub(super) fn enrollment(
    source: &std::path::Path,
) -> super::types::Result<kiln_core::projection::RepositoryEnrollment> {
    Ok(kiln_core::projection::RepositoryEnrollment {
        repository_id: "workspace-corpus".into(),
        binding: kiln_core::projection::ProviderBinding {
            source_provider: kiln_core::types::ProviderProfileId::new("git-source-v1")
                .map_err(super::fsops::diagnostic)?,
            native_repository: kiln_core::types::ExternalRef::new(
                "git",
                "repository",
                "workspace-corpus",
            )
            .map_err(super::fsops::diagnostic)?,
        },
        locators: vec![kiln_core::projection::RepositoryLocator::LocalPath {
            path: source.to_string_lossy().into_owned(),
        }],
    })
}

pub(super) fn facts(
    corpus: &super::types::Corpus,
    repository: &kiln_core::types::ContentId,
    revision: &git2::Oid,
    tree: &git2::Oid,
    objects: &std::collections::BTreeMap<String, git2::Oid>,
) -> super::types::Result<kiln_core::projection::ProjectionFacts> {
    let entries = corpus
        .files
        .iter()
        .map(|file| {
            let oid = objects
                .get(&file.path)
                .ok_or("a corpus file has no object")?;
            Ok(kiln_core::projection::SourceEntry {
                path: file.path.clone(),
                object: kiln_core::types::ExternalRef::new("git", "blob", &oid.to_string())
                    .map_err(super::fsops::diagnostic)?,
                kind: if file.executable {
                    kiln_core::projection::EntryKind::Executable
                } else {
                    kiln_core::projection::EntryKind::File
                },
            })
        })
        .collect::<super::types::Result<Vec<_>>>()?;
    Ok(kiln_core::projection::ProjectionFacts {
        repository: repository.clone(),
        exact_revision: kiln_core::types::ExternalRef::new("git", "commit", &revision.to_string())
            .map_err(super::fsops::diagnostic)?,
        canonical_tree: super::fsops::digest(tree.to_string().as_bytes())?,
        evaluator: kiln_core::projection::ComponentVersion {
            name: "kiln-projection".into(),
            version: "1".into(),
        },
        adapter: kiln_core::projection::ComponentVersion {
            name: "git-source".into(),
            version: "1".into(),
        },
        source_capabilities: vec![
            kiln_core::projection::SourceCapability::ExactTree,
            kiln_core::projection::SourceCapability::ExecutableBit,
            kiln_core::projection::SourceCapability::Symlinks,
        ],
        coverage: kiln_core::projection::Coverage::Complete,
        entries,
        dependencies: corpus
            .dependencies
            .iter()
            .map(|dependency| kiln_core::projection::DependencyFact {
                name: dependency.name.clone(),
                status: kiln_core::projection::DependencyStatus::Present {
                    identity: dependency.identity.clone(),
                },
            })
            .collect(),
        generated: Vec::new(),
    })
}

pub(super) fn baseline_auth(
    plan: &kiln_core::projection::materialization::MaterializationPlan,
) -> super::types::Result<(
    kiln_core::projection::authority::LocalSourceAuthority,
    kiln_core::implementation::authority::AuthorityProfile,
    kiln_core::projection::authority::SourceCurrentness,
)> {
    let authority = kiln_core::projection::authority::LocalSourceAuthority::new(
        "workspace-baseline-harness",
        kiln_core::projection::authority::LocalSourceGrant {
            repositories: std::collections::BTreeSet::from([plan.repository().clone()]),
            operations: std::collections::BTreeSet::from([
                kiln_core::projection::authority::SourceViewOperation::PrepareWorkspace,
            ]),
        },
    )
    .map_err(super::fsops::diagnostic)?;
    let profile = kiln_core::implementation::authority::AuthorityProfile::LocalOperator {
        operator: "workspace-baseline-harness".into(),
    };
    let current = kiln_core::projection::authority::SourceCurrentness {
        generation: 0,
        revocation_generation: 0,
        snapshot: kiln_core::projection::authority::SnapshotObservation {
            revision: plan.source().clone(),
            ref_name: None,
            previous: None,
            fast_forward: false,
        },
        attempt: kiln_core::implementation::authority::AttemptCurrentness::Current,
    };
    Ok((authority, profile, current))
}
