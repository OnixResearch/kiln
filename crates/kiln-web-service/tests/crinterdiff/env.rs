use std::os::unix::fs::PermissionsExt as _;

pub(super) type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) const ALICE: &str = "local:author";
pub(super) const BOB: &str = "local:reviewer";
pub(super) const MAIN: &str = "refs/heads/main";

pub(super) const LIB_BASE: &str = "fn a() -> u32 { 1 }\nfn b() -> u32 { 2 }\n";
// Reformats `a` and changes one literal in `b`.
pub(super) const LIB_NEW: &str = "fn a() -> u32 {\n    1\n}\nfn b() -> u32 { 3 }\n";

pub(super) fn lines(edits: &[(usize, &str)]) -> String {
    (1..=20)
        .map(|n| {
            edits
                .iter()
                .find(|(line, _)| *line == n)
                .map_or_else(|| format!("l{n}\n"), |(_, text)| format!("{text}\n"))
        })
        .collect()
}

pub(super) struct Fixture {
    pub(super) temp: tempfile::TempDir,
    pub(super) repository: git2::Repository,
    pub(super) profile: kiln_web_service::code_review::Profile,
    pub(super) base1: git2::Oid,
    pub(super) middle: git2::Oid,
    pub(super) rev1: git2::Oid,
}

impl Fixture {
    pub(super) fn new() -> TestResult<Self> {
        let temp = tempfile::tempdir()?;
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700))?;
        let path = temp.path().join("review.git");
        let repository = git2::Repository::init_bare(&path)?;
        let (base1, middle, rev1) = seed_commits(&repository)?;
        repository.reference(MAIN, base1, false, "fixture")?;
        let canonical = path.canonicalize()?;
        let repository_id =
            kiln_codec::identity_from_bytes(canonical.to_str().ok_or("path")?.as_bytes())?
                .as_str()
                .to_owned();
        let profile = build_profile(temp.path(), &path, &repository_id)?;
        Ok(Self {
            temp,
            repository,
            profile,
            base1,
            middle,
            rev1,
        })
    }

    pub(super) fn workspace(&self) -> TestResult<kiln_web_service::code_review::Workspace> {
        Ok(kiln_web_service::code_review::Workspace::new(Some(
            self.profile.clone(),
        ))?)
    }

    pub(super) fn move_main(&self, to: git2::Oid) -> TestResult {
        self.repository.reference(MAIN, to, true, "target moved")?;
        Ok(())
    }
}

fn seed_commits(repository: &git2::Repository) -> TestResult<(git2::Oid, git2::Oid, git2::Oid)> {
    let base1 = commit(
        repository,
        None,
        &[
            ("file.txt", &lines(&[])),
            ("other.txt", "target\n"),
            ("lib.rs", LIB_BASE),
        ],
    )?;
    // Revision 1 has two commits: line 2, then line 15 and lib.rs.
    let middle = commit(
        repository,
        Some(base1),
        &[
            ("file.txt", &lines(&[(2, "author-2")])),
            ("other.txt", "target\n"),
            ("lib.rs", LIB_BASE),
        ],
    )?;
    let rev1 = commit(
        repository,
        Some(middle),
        &[
            ("file.txt", &lines(&[(2, "author-2"), (15, "author-15")])),
            ("other.txt", "target\n"),
            ("lib.rs", LIB_NEW),
        ],
    )?;
    Ok((base1, middle, rev1))
}

fn build_profile(
    root: &std::path::Path,
    path: &std::path::Path,
    repository_id: &str,
) -> TestResult<kiln_web_service::code_review::Profile> {
    Ok(serde_json::from_value(serde_json::json!({
        "schema": "kiln.code-review-profile.v1",
        "database": root.join("review.sqlite"),
        "project": "project",
        "provider": {
            "repository_id": repository_id,
            "repository_path": path,
            "target_refs": [MAIN],
            "capabilities": ["inspect", "compare", "register"]
        },
        "policy": {
            "id": "policy",
            "eligible_reviewers": [BOB],
            "submitters": [ALICE],
            "minimum_approvals": 1,
            "require_ci": false
        },
        "read_principals": [ALICE, BOB],
        "write_principals": [ALICE, BOB],
        "signature_name": "Review service",
        "signature_email": "review@example.invalid"
    }))?)
}

pub(super) fn commit(
    repository: &git2::Repository,
    parent: Option<git2::Oid>,
    files: &[(&str, &str)],
) -> TestResult<git2::Oid> {
    let mut builder = repository.treebuilder(None)?;
    for (path, content) in files {
        builder.insert(*path, repository.blob(content.as_bytes())?, 0o100644)?;
    }
    let tree = repository.find_tree(builder.write()?)?;
    let signature = git2::Signature::new(
        "Fixture",
        "fixture@example.invalid",
        &git2::Time::new(1_700_000_000, 0),
    )?;
    let parent = parent.map(|id| repository.find_commit(id)).transpose()?;
    let parents: Vec<_> = parent.iter().collect();
    Ok(repository.commit(None, &signature, &signature, "fixture", &tree, &parents)?)
}

/// A commit carrying a Jujutsu `change-id` header, as jj writes it.
pub(super) fn change_commit(
    repository: &git2::Repository,
    parent: git2::Oid,
    files: &[(&str, &str)],
    change_id: &str,
) -> TestResult<git2::Oid> {
    let mut builder = repository.treebuilder(None)?;
    for (path, content) in files {
        builder.insert(*path, repository.blob(content.as_bytes())?, 0o100644)?;
    }
    let tree = builder.write()?;
    let text = format!(
        "tree {tree}\nparent {parent}\nauthor Fixture <f@example.invalid> 1700000000 +0000\ncommitter Fixture <f@example.invalid> 1700000000 +0000\nchange-id {change_id}\n\n{change_id}\n"
    );
    Ok(repository
        .odb()?
        .write(git2::ObjectType::Commit, text.as_bytes())?)
}

pub(super) struct Uploaded {
    pub(super) id: String,
    pub(super) r1: String,
    pub(super) r2: String,
    pub(super) base2: git2::Oid,
    pub(super) rev2: git2::Oid,
}

fn build_rebased_rev2(fixture: &Fixture) -> TestResult<(git2::Oid, git2::Oid)> {
    let base2 = commit(
        &fixture.repository,
        Some(fixture.base1),
        &[
            ("file.txt", &lines(&[(9, "target-9")])),
            ("other.txt", "target moved\n"),
            ("lib.rs", LIB_BASE),
        ],
    )?;
    fixture.move_main(base2)?;
    let rev2 = commit(
        &fixture.repository,
        Some(base2),
        &[
            (
                "file.txt",
                &lines(&[
                    (2, "author-2"),
                    (9, "target-9"),
                    (15, "author-15-edited"),
                    (19, "author-19"),
                ]),
            ),
            ("other.txt", "target moved\n"),
            ("lib.rs", LIB_NEW),
        ],
    )?;
    Ok((base2, rev2))
}

/// Revision 1 (two commits on base 1), then the target moves and revision 2
/// rebases it, keeping the line 2 hunk and editing line 15 and line 19 (one hunk).
pub(super) fn uploaded(
    fixture: &Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
) -> TestResult<Uploaded> {
    let created = super::rpc::ok(super::rpc::post(
        workspace,
        &serde_json::json!({
            "request_id": "create",
            "change_id": null,
            "expected_version": null,
            "action": {
                "type": "create",
                "commit": fixture.rev1.to_string(),
                "target_ref": MAIN,
                "title": "Interdiff",
                "description": "",
                "wip": false
            }
        }),
        ALICE,
    )?)?;
    let id = super::rpc::str_at(&created, "/change/id")?;
    let r1 = super::rpc::str_at(
        &super::rpc::detail(workspace, &id, ALICE)?,
        "/change/revisions/0/id",
    )?;
    for (index, file) in ["file.txt", "lib.rs"].iter().enumerate() {
        super::rpc::ok(super::rpc::act(
            workspace,
            &id,
            &format!("mark-{index}"),
            BOB,
            serde_json::json!({"type": "mark_reviewed", "file": file, "reviewed": true}),
        )?)?;
    }
    let (base2, rev2) = build_rebased_rev2(fixture)?;
    super::rpc::ok(super::rpc::act(
        workspace,
        &id,
        "upload",
        ALICE,
        serde_json::json!({"type": "upload", "commit": rev2.to_string()}),
    )?)?;
    let r2 = super::rpc::str_at(
        &super::rpc::detail(workspace, &id, ALICE)?,
        "/change/revisions/1/id",
    )?;
    Ok(Uploaded {
        id,
        r1,
        r2,
        base2,
        rev2,
    })
}
