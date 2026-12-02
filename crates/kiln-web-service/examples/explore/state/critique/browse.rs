//! Disposable source repositories, Patchgate receipt files, and raw COB history seeding.

fn commit_source(
    repository: &git2::Repository,
    message: &str,
    version: u32,
) -> crate::app::Result<git2::Oid> {
    let path = repository.workdir().ok_or("Source worktree unavailable")?;
    std::fs::create_dir_all(path.join("src"))?;
    std::fs::create_dir_all(path.join("config"))?;
    std::fs::write(
        path.join("README.md"),
        "# Example release service\n\nA source-browsing example, never executed.\n\n## Explore\nBrowse files, history, commits and exact changes.\n",
    )?;
    std::fs::write(
        path.join("src/lib.rs"),
        format!(
            "/// The example release version.\npub fn version() -> u32 {{\n    {version}\n}}\n\npub fn greeting(name: &str) -> String {{\n    format!(\"Hello, {{name}}\")\n}}\n"
        ),
    )?;
    std::fs::write(
        path.join("config/release.ncl"),
        format!("{{ version = {version}, channel = \"example\", publish = false }}\n"),
    )?;
    if version < 2 {
        std::fs::write(path.join("notes.txt"), "Release notes are illustrative.\n")?;
    } else if path.join("notes.txt").exists() {
        std::fs::rename(path.join("notes.txt"), path.join("release-notes.txt"))?;
    }
    let version_byte = u8::try_from(version)?;
    std::fs::write(path.join("sample.bin"), [0_u8, 1, 2, 255, version_byte])?;
    let mut index = repository.index()?;
    index.add_all(["*"], git2::IndexAddOption::DEFAULT, None)?;
    index.update_all(["*"], None)?;
    let tree = repository.find_tree(index.write_tree()?)?;
    let parent = repository
        .head()
        .ok()
        .and_then(|head| head.target())
        .map(|id| repository.find_commit(id))
        .transpose()?;
    let parents: Vec<_> = parent.iter().collect();
    let signature = git2::Signature::now("Synthetic source author", "author@examples.invalid")?;
    let commit = repository.commit(
        Some("refs/heads/main"),
        &signature,
        &signature,
        message,
        &tree,
        &parents,
    )?;
    repository.set_head("refs/heads/main")?;
    Ok(commit)
}

fn raw_operation(
    repository: &git2::Repository,
    kind: &str,
    title: &str,
    parent: Option<git2::Oid>,
) -> crate::app::Result<git2::Oid> {
    let mut builder = repository.treebuilder(None)?;
    let manifest = serde_json::to_vec(&serde_json::json!({"typeName": kind, "version": 1}))?;
    builder.insert("manifest", repository.blob(&manifest)?, 0o100644)?;
    let action = serde_json::to_vec(&serde_json::json!({
        "type": if parent.is_some() { "comment" } else { "create" },
        "title": title,
        "body": "Synthetic local operation. Raw history is not reduced lifecycle state; signatures and actor authority are not verified by this browser."
    }))?;
    builder.insert("0", repository.blob(&action)?, 0o100644)?;
    let tree = repository.find_tree(builder.write()?)?;
    let signature = git2::Signature::now("Synthetic raw history", "history@examples.invalid")?;
    let parent = parent.map(|id| repository.find_commit(id)).transpose()?;
    let parents: Vec<_> = parent.iter().collect();
    Ok(repository.commit(None, &signature, &signature, title, &tree, &parents)?)
}

pub(crate) fn seed_sources(
    root: &std::path::Path,
) -> crate::app::Result<(
    kiln_web_service::sources::Browser,
    Vec<crate::app::cases::Example>,
)> {
    let source_path = root.join("source-examples");
    let source = git2::Repository::init(&source_path)?;
    let first = commit_source(&source, "Initial example service", 1)?;
    let second = commit_source(&source, "Rename release notes and update version", 2)?;
    let latest = commit_source(&source, "Explain the release helper", 3)?;
    source.reference("refs/heads/stable", first, false, "Synthetic stable branch")?;
    source.reference("refs/tags/v0.1.0-example", second, false, "Synthetic tag")?;
    let browser =
        kiln_web_service::sources::Browser::new(Some(kiln_web_service::sources::Profile {
            schema: "kiln.web-sources.v1".into(),
            sources: vec![
                kiln_web_service::sources::SourcePolicy {
                    id: "example-service".into(),
                    label: "Example release service · synthetic Git".into(),
                    kind: "git".into(),
                    path: source_path,
                    channel: None,
                    executable: None,
                },
                kiln_web_service::sources::SourcePolicy {
                    id: "ci-inputs".into(),
                    label: "Exact CI/review inputs · synthetic Git".into(),
                    kind: "git".into(),
                    path: root.join("ci-source"),
                    channel: None,
                    executable: None,
                },
            ],
        }))?;
    let examples = [
        ("Source repositories, refs and directories", String::new(), "Choose a local Git repository, branch/tag and directory. Source browsing performs no checkout, fetch or write."),
        ("Source file: highlighted Rust and exact line", format!("&rev={latest}&spath=src&sfile=src%2Flib.rs&sline=3"), "Read the exact file and copy a line permalink; inspect its history and commit."),
        ("Source history and exact commits", "&sview=history".into(), "Browse three retained commits and follow the commit/file links."),
        ("Source changes: rename and binary file", format!("&rev={second}&sview=changes"), "Inspect the exact commit diff, a renamed text file and the explicit binary-file state."),
        ("Source configuration and Markdown", format!("&rev={latest}&spath=config&sfile=config%2Frelease.ncl"), "Read Nickel source and return to the Markdown README; neither file is evaluated/executed."),
    ]
    .into_iter()
    .map(|(title, suffix, note)| {
        crate::app::cases::Example::new(
            title,
            format!("/?page=source&src=example-service{suffix}"),
            note,
        )
    })
    .collect();
    Ok((browser, examples))
}

pub(crate) fn seed_receipts(
    root: &std::path::Path,
) -> crate::app::Result<(
    kiln_web_service::reviews::Browser,
    Vec<crate::app::cases::Example>,
)> {
    let receipt_directory = root.join("patchgate-receipts");
    std::fs::create_dir(&receipt_directory)?;
    let decisions = [
        "accepted",
        "rejected",
        "escalated",
        "blocked",
        "waiting",
        "pending",
        "removed",
        "reverted",
        "unknown",
    ];
    let examples = decisions
        .iter()
        .enumerate()
        .map(|(index, decision)| {
            let receipt = crate::pipeline::receipt_document(decision, u64::try_from(index)?)?;
            let name = format!("example-{decision}.json");
            std::fs::write(
                receipt_directory.join(&name),
                serde_json::to_vec_pretty(&receipt)?,
            )?;
            Ok(crate::app::cases::Example::new(
                format!("Patchgate decision: {decision}"),
                format!("/?page=reviews&receipt={name}"),
                "Inspect the decision, producer-native reason/time/paths, partial coverage, exact retained bytes and non-claims. This is a synthetic producer record, not a Patchgate run.",
            ))
        })
        .collect::<crate::app::Result<Vec<_>>>()?;
    let browser =
        kiln_web_service::reviews::Browser::new(Some(kiln_web_service::reviews::Profile {
            schema: "kiln.web-reviews.v1".into(),
            label: "Synthetic Patchgate decision examples".into(),
            directory: receipt_directory,
        }))?;
    Ok((browser, examples))
}

pub(crate) fn seed_cobs(
    root: &std::path::Path,
) -> crate::app::Result<(
    kiln_web_service::cobs::Browser,
    Vec<crate::app::cases::Example>,
)> {
    let cob_path = root.join("raw-history.git");
    let raw = git2::Repository::init_bare(&cob_path)?;
    let entries = [
        ("xyz.radicle.issue", "Example issue discussion"),
        (
            "xyz.onixresearch.cairn-change",
            "Example lifecycle proposal",
        ),
        ("xyz.radicle.patch", "Example exact-source patch"),
    ];
    let examples = entries
        .into_iter()
        .map(|(kind, title)| {
            let initial = raw_operation(&raw, kind, title, None)?;
            let update = raw_operation(&raw, kind, "Retain the follow-up explanation", Some(initial))?;
            let concurrent = raw_operation(&raw, kind, "Independent local observation", Some(initial))?;
            raw.reference(&format!("refs/cobs/{kind}/{initial}"), update, false, "Synthetic raw history")?;
            raw.reference(&format!("refs/namespaces/example-peer/refs/cobs/{kind}/{initial}"), concurrent, false, "Synthetic peer history")?;
            Ok(crate::app::cases::Example::new(
                format!("Raw collaboration: {title}"),
                format!("/?page=cobs&cob_repository=examples&cob_type={kind}&cob={initial}&cob_repo=examples&cob_kind={kind}"),
                "Inspect branches, ref tips and raw operations. These deliberately unverified local records are not Cairn-reduced lifecycle state or remote completeness evidence.",
            ))
        })
        .collect::<crate::app::Result<Vec<_>>>()?;
    let browser = kiln_web_service::cobs::Browser::new(Some(kiln_web_service::cobs::Profile {
        schema: "kiln.web-cobs.v1".into(),
        repositories: vec![kiln_web_service::cobs::RepositoryPolicy {
            id: "examples".into(),
            label: "Synthetic collaboration histories".into(),
            repository_id: "example-local-history".into(),
            git_directory: cob_path,
        }],
    }))?;
    Ok((browser, examples))
}
