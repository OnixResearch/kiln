use std::os::unix::fs::PermissionsExt;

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
    let is_id = |value: &str| {
        (1..=super::types::MAX_ID_BYTES).contains(&value.len())
            && value
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    let case_ids: Vec<&str> = corpus.cases.iter().map(|case| case.id.as_str()).collect();
    let project_ids: Vec<&str> = corpus.projects.iter().map(|p| p.id.as_str()).collect();
    let file_paths: Vec<&str> = corpus.files.iter().map(|f| f.path.as_str()).collect();
    let is_files_valid = corpus
        .files
        .iter()
        .chain([&corpus.shared_edit.file])
        .all(|file| is_safe(&file.path) && file.text.len() <= super::types::MAX_TEXT_BYTES);
    if corpus.schema != super::types::CORPUS_SCHEMA
        || corpus.files.is_empty()
        || corpus.files.len() > super::types::MAX_FILES
        || corpus.projects.is_empty()
        || corpus.projects.len() > super::types::MAX_PROJECTS
        || corpus.cases.is_empty()
        || corpus.cases.len() > super::types::MAX_CASES
        || !is_files_valid
        || !is_unique(file_paths)
        || !is_unique(project_ids)
        || !is_unique(case_ids.clone())
        || !case_ids.iter().all(|case| is_id(case))
        || !corpus.projects.iter().all(|project| is_id(&project.id))
        || !case_ids.contains(&corpus.shared_edit.case.as_str())
    {
        return Err("the corpus is malformed, duplicated or over bound".into());
    }
    Ok(())
}

/// One commit of the whole corpus at a fixed time and signature, with every
/// file also written into the working checkout.
pub(super) fn commit(
    repository: &git2::Repository,
    checkout: &std::path::Path,
    corpus: &super::types::Corpus,
) -> super::types::Result<(
    git2::Oid,
    git2::Oid,
    std::collections::BTreeMap<String, git2::Oid>,
)> {
    let mut objects = std::collections::BTreeMap::new();
    let mut update = git2::build::TreeUpdateBuilder::new();
    for file in corpus.files.iter().take(super::types::MAX_FILES) {
        let path = checkout.join(&file.path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, &file.text)?;
        let (mode, file_mode) = if file.executable {
            (
                super::types::SOURCE_EXECUTABLE,
                git2::FileMode::BlobExecutable,
            )
        } else {
            (super::types::SOURCE_FILE, git2::FileMode::Blob)
        };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))?;
        let oid = repository.blob(file.text.as_bytes())?;
        update.upsert(file.path.as_str(), oid, file_mode);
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
        Some("HEAD"),
        &signature,
        &signature,
        "Build-input corpus",
        &repository.find_tree(tree)?,
        &[],
    )?;
    Ok((commit, tree, objects))
}

pub(super) fn enrollment(
    source: &std::path::Path,
) -> super::types::Result<kiln_review_core::projection::RepositoryEnrollment> {
    Ok(kiln_review_core::projection::RepositoryEnrollment {
        repository_id: "build-input-corpus".into(),
        binding: kiln_review_core::projection::ProviderBinding {
            source_provider: kiln_types::ProviderProfileId::new("git-source-v1")
                .map_err(super::fsops::diagnostic)?,
            native_repository: kiln_types::ExternalRef::new(
                "git",
                "repository",
                "build-input-corpus",
            )
            .map_err(super::fsops::diagnostic)?,
        },
        locators: vec![kiln_review_core::projection::RepositoryLocator::LocalPath {
            path: source.to_string_lossy().into_owned(),
        }],
    })
}

pub(super) fn facts(
    corpus: &super::types::Corpus,
    repository: &kiln_types::ContentId,
    revision: &git2::Oid,
    tree: &git2::Oid,
    objects: &std::collections::BTreeMap<String, git2::Oid>,
) -> super::types::Result<kiln_review_core::projection::ProjectionFacts> {
    let entries = corpus
        .files
        .iter()
        .map(|file| {
            let oid = objects
                .get(&file.path)
                .ok_or("a corpus file has no object")?;
            Ok(kiln_review_core::projection::SourceEntry {
                path: file.path.clone(),
                object: kiln_types::ExternalRef::new("git", "blob", &oid.to_string())
                    .map_err(super::fsops::diagnostic)?,
                kind: if file.executable {
                    kiln_review_core::projection::EntryKind::Executable
                } else {
                    kiln_review_core::projection::EntryKind::File
                },
            })
        })
        .collect::<super::types::Result<Vec<_>>>()?;
    Ok(kiln_review_core::projection::ProjectionFacts {
        repository: repository.clone(),
        exact_revision: kiln_types::ExternalRef::new("git", "commit", &revision.to_string())
            .map_err(super::fsops::diagnostic)?,
        canonical_tree: super::fsops::digest(tree.to_string().as_bytes())?,
        evaluator: kiln_review_core::projection::ComponentVersion {
            name: "kiln-projection".into(),
            version: "1".into(),
        },
        adapter: kiln_review_core::projection::ComponentVersion {
            name: "git-source".into(),
            version: "1".into(),
        },
        source_capabilities: vec![
            kiln_review_core::projection::SourceCapability::ExactTree,
            kiln_review_core::projection::SourceCapability::ExecutableBit,
            kiln_review_core::projection::SourceCapability::Symlinks,
        ],
        coverage: kiln_review_core::projection::Coverage::Complete,
        entries,
        dependencies: Vec::new(),
        generated: Vec::new(),
    })
}

/// The full candidate listing and the manifests the build graphs read.
pub(super) fn manifest_tree(corpus: &super::types::Corpus) -> kiln_build_graph::ManifestTree {
    let paths: std::collections::BTreeSet<String> =
        corpus.files.iter().map(|file| file.path.clone()).collect();
    let wanted: std::collections::BTreeSet<String> =
        kiln_build_graph::wanted_files(&paths).into_iter().collect();
    kiln_build_graph::ManifestTree {
        files: corpus
            .files
            .iter()
            .filter(|file| wanted.contains(&file.path))
            .map(|file| (file.path.clone(), file.text.clone().into_bytes()))
            .collect(),
        paths,
    }
}
