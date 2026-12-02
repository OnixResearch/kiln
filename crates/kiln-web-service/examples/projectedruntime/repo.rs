const MAX_CORPUS_FILES: usize = 256;

pub(super) fn read_corpus(path: std::path::PathBuf) -> super::types::Result<super::types::Corpus> {
    let metadata = std::fs::symlink_metadata(&path)?;
    if !metadata.is_file() || metadata.len() > super::types::MAX_CORPUS_BYTES {
        return Err("the corpus must be a bounded ordinary file".into());
    }
    let corpus: super::types::Corpus = serde_json::from_slice(&std::fs::read(&path)?)?;
    if corpus.schema != "kiln.build-input-corpus.v1" {
        return Err("unsupported corpus schema".into());
    }
    Ok(corpus)
}

pub(super) fn content(label: &str) -> super::types::Result<kiln_core::types::ContentId> {
    kiln_core::types::ContentId::from_blake3_hex(
        blake3::hash(label.as_bytes()).to_hex().to_string(),
    )
    .map_err(|error| format!("{}: {}", error.code, error.message).into())
}

pub(super) fn blake3_file(path: &std::path::Path) -> super::types::Result<String> {
    Ok(blake3::hash(&std::fs::read(path)?).to_hex().to_string())
}

pub(super) fn diagnostics(errors: Vec<kiln_core::types::Diagnostic>) -> Box<dyn std::error::Error> {
    errors
        .into_iter()
        .map(|error| format!("{}: {}", error.code, error.message))
        .collect::<Vec<_>>()
        .join("; ")
        .into()
}

pub(super) fn write_json(
    path: &std::path::Path,
    value: &impl serde::Serialize,
) -> super::types::Result {
    std::fs::write(path, serde_json::to_vec_pretty(value)?)?;
    Ok(())
}

pub(super) fn now_ms() -> super::types::Result<u64> {
    Ok(kiln_web_service::host::wall_ms())
}

/// One process run with its exit code, stdout and stderr.
pub(super) fn command(
    program: &std::path::Path,
    args: &[&std::ffi::OsStr],
) -> super::types::Result<(i64, String, String)> {
    let output = std::process::Command::new(program).args(args).output()?;
    Ok((
        i64::from(output.status.code().unwrap_or(-1)),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    ))
}

/// Commit the corpus at a fixed time, with every file also in the checkout.
pub(super) fn commit(
    checkout: &std::path::Path,
    corpus: &super::types::Corpus,
) -> super::types::Result<(
    git2::Repository,
    git2::Oid,
    git2::Oid,
    std::collections::BTreeMap<String, git2::Oid>,
)> {
    let repository = git2::Repository::init(checkout)?;
    let mut objects = std::collections::BTreeMap::new();
    let mut update = git2::build::TreeUpdateBuilder::new();
    for file in corpus.files.iter().take(MAX_CORPUS_FILES) {
        let path = checkout.join(&file.path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, &file.text)?;
        let mode = if file.executable {
            git2::FileMode::BlobExecutable
        } else {
            git2::FileMode::Blob
        };
        let oid = repository.blob(file.text.as_bytes())?;
        update.upsert(file.path.as_str(), oid, mode);
        if objects.len() < MAX_CORPUS_FILES {
            objects.insert(file.path.clone(), oid);
        }
    }
    let empty = repository.find_tree(repository.treebuilder(None)?.write()?)?;
    let tree = update.create_updated(&repository, &empty)?;
    let signature = git2::Signature::new(
        "Kiln corpus",
        "corpus@example.invalid",
        &git2::Time::new(0, 0),
    )?;
    let commit = repository.commit(
        Some("HEAD"),
        &signature,
        &signature,
        "Projected runtime corpus",
        &repository.find_tree(tree)?,
        &[],
    )?;
    drop(empty);
    Ok((repository, commit, tree, objects))
}

pub(super) fn facts(
    corpus: &super::types::Corpus,
    repository: &kiln_core::types::ContentId,
    revision: git2::Oid,
    tree: git2::Oid,
    objects: &std::collections::BTreeMap<String, git2::Oid>,
) -> super::types::Result<kiln_core::projection::ProjectionFacts> {
    let entries = corpus
        .files
        .iter()
        .map(
            |file| -> super::types::Result<kiln_core::projection::SourceEntry> {
                let oid = objects
                    .get(&file.path)
                    .ok_or("a corpus file has no object")?;
                Ok(kiln_core::projection::SourceEntry {
                    path: file.path.clone(),
                    object: kiln_core::types::ExternalRef::new("git", "blob", &oid.to_string())
                        .map_err(|error| error.message)?,
                    kind: if file.executable {
                        kiln_core::projection::EntryKind::Executable
                    } else {
                        kiln_core::projection::EntryKind::File
                    },
                })
            },
        )
        .collect::<super::types::Result<Vec<_>>>()?;
    Ok(kiln_core::projection::ProjectionFacts {
        repository: repository.clone(),
        exact_revision: kiln_core::types::ExternalRef::new("git", "commit", &revision.to_string())
            .map_err(|error| error.message)?,
        canonical_tree: content(&tree.to_string())?,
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
        dependencies: Vec::new(),
        generated: Vec::new(),
    })
}

pub(super) fn manifests(corpus: &super::types::Corpus) -> kiln_build_graph::ManifestTree {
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

pub(super) fn work(
    base: git2::Oid,
    case: &str,
    writable: &[String],
) -> super::types::Result<kiln_core::implementation::ImplementationWork> {
    let source_id = format!("projected-runtime/task:{case}");
    Ok(kiln_core::implementation::ImplementationWork {
        schema: kiln_core::implementation::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: 1,
        actor: "operator".into(),
        repository: super::types::REPOSITORY.into(),
        project: "qualification".into(),
        base: Some(
            kiln_core::types::ExternalRef::new("git", "commit", &base.to_string())
                .map_err(|e| e.message)?,
        ),
        title: format!("Projected runtime qualification: {case}"),
        requested_outcome: "run the planned build in the projected workspace".into(),
        acceptance: vec![kiln_core::implementation::AcceptanceObligation {
            id: "build".into(),
            statement: "the planned command succeeds in the restricted runtime".into(),
        }],
        dependencies: Vec::new(),
        permitted_paths: writable.to_vec(),
        permitted_effects: std::collections::BTreeSet::from(["write_source".to_string()]),
        verification_profile: content("projected-runtime-verification")?,
        budget: kiln_core::implementation::WorkBudget {
            attempts: 3,
            minutes_per_attempt: super::types::DEADLINE_MINUTES,
        },
        terminal_policy: kiln_core::implementation::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: vec![kiln_core::implementation::SourceRef {
            kind: kiln_core::implementation::WorkSourceKind::CairnTask,
            source: kiln_core::types::ExternalRef::new("cairn", "task", &source_id)
                .map_err(|e| e.message)?,
            native_id: source_id.clone(),
            version: content(&format!("readiness:{source_id}"))?,
        }],
    })
}

/// Admit, set up the fixture's local admission, and claim one attempt.
pub(super) fn claim(
    directory: &std::path::Path,
    programs: &super::types::Programs,
    work: &kiln_core::implementation::ImplementationWork,
) -> super::types::Result<(
    std::path::PathBuf,
    std::path::PathBuf,
    kiln_core::implementation::ImplementationAttempt,
)> {
    let enrollment = kiln_core::implementation::Enrollment {
        repositories: std::collections::BTreeSet::from([super::types::REPOSITORY.to_string()]),
        actors: std::collections::BTreeSet::from(["operator".to_string()]),
    };
    let database = directory.join("kiln.sqlite");
    let enrollment_file = directory.join("enrollment.json");
    write_json(&enrollment_file, &enrollment)?;
    let mut owner = kiln_implementer::Implementer::open(&database, enrollment.clone())?;
    owner.admit(work, None)?;
    drop(owner);
    let (exit, _, stderr) = command(
        &programs.fixture,
        &[
            "prepare-intake".as_ref(),
            "--database".as_ref(),
            database.as_os_str(),
            "--enrollment".as_ref(),
            enrollment_file.as_os_str(),
        ],
    )?;
    if exit != 0 {
        return Err(format!("prepare-intake failed: {stderr}").into());
    }
    let mut owner = kiln_implementer::Implementer::open(&database, enrollment)?;
    owner.select_local_operator(super::types::OPERATOR)?;
    let now = now_ms()?;
    let inputs: Vec<kiln_core::fair_admission::EligibilityInput> = owner
        .admission_snapshot()?
        .eligibility
        .into_values()
        .collect();
    match owner.admission_apply(
        kiln_implementer::admission::AdmissionCommand::Claim {
            inputs,
            lease_ms: super::types::LEASE_MS,
        },
        now,
    )? {
        kiln_implementer::admission::AdmissionResult::Claimed {
            attempt: Some(attempt),
        } => Ok((database, enrollment_file, *attempt)),
        other => Err(format!("claim did not produce an attempt: {other:?}").into()),
    }
}
