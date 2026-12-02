//! Shared test fixtures and command runners for `kiln-linear-intake`.

pub(crate) struct IssueSpec<'a> {
    pub(crate) id: &'a str,
    pub(crate) identifier: &'a str,
    pub(crate) title: &'a str,
    pub(crate) description: &'a str,
    pub(crate) priority: u8,
    pub(crate) state_name: &'a str,
    pub(crate) state_type: &'a str,
    pub(crate) team_key: &'a str,
    pub(crate) labels: &'a [&'a str],
    pub(crate) updated_at: &'a str,
}

pub(crate) fn write_bytes(path: &std::path::Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap_or_else(|_| unreachable!());
}

pub(crate) fn sample_enrollment() -> kiln_core::implementation::Enrollment {
    kiln_core::implementation::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    }
}

pub(crate) fn sample_policy() -> kiln_adapter_linear::policy::LinearIntakePolicy {
    kiln_adapter_linear::policy::LinearIntakePolicy {
        repository: "onixresearch/kiln".to_owned(),
        project: "kiln".to_owned(),
        actor: "operator".to_owned(),
        team_key: Some("ENG".to_owned()),
        team_id: None,
        state_types: std::collections::BTreeSet::from([
            "unstarted".to_owned(),
            "started".to_owned(),
        ]),
        state_names: std::collections::BTreeSet::new(),
        labels: std::collections::BTreeSet::from(["kiln".to_owned()]),
        exclude_labels: std::collections::BTreeSet::from(["blocked-manual".to_owned()]),
        base: Some(
            kiln_core::types::ExternalRef::new("git", "commit", &"a".repeat(40))
                .unwrap_or_else(|_| unreachable!()),
        ),
        base_branch: Some("main".to_owned()),
        requested_outcome: "implement the admitted Linear issue".to_owned(),
        acceptance: vec![kiln_core::implementation::AcceptanceObligation {
            id: "accepted".to_owned(),
            statement: "verified by canonical Kiln checks".to_owned(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["crates".to_owned()],
        permitted_effects: std::collections::BTreeSet::from(["write_source".to_owned()]),
        verification_profile: kiln_core::types::ContentId::from_blake3_hex("b".repeat(64))
            .unwrap_or_else(|_| unreachable!()),
        budget: kiln_core::implementation::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: kiln_core::implementation::TerminalPolicy::VerifiedPullRequest,
        priority_map: kiln_adapter_linear::policy::LinearPriorityMap::standard(),
    }
}

pub(crate) fn issue_json(spec: &IssueSpec<'_>) -> serde_json::Value {
    serde_json::json!({
        "id": spec.id,
        "identifier": spec.identifier,
        "title": spec.title,
        "description": spec.description,
        "priority": spec.priority,
        "url": format!("https://linear.app/onix/issue/{}", spec.identifier),
        "branchName": format!("eng/{}", spec.identifier.to_ascii_lowercase()),
        "updatedAt": spec.updated_at,
        "team": { "id": format!("team-{}", spec.team_key), "key": spec.team_key },
        "state": { "name": spec.state_name, "type": spec.state_type },
        "labels": {
            "nodes": spec.labels.iter().map(|name| serde_json::json!({ "name": name })).collect::<Vec<_>>()
        },
        "relations": { "nodes": [] },
        "inverseRelations": { "nodes": [] }
    })
}

pub(crate) struct WorkspaceFiles {
    pub(crate) _dir: tempfile::TempDir,
    pub(crate) database: std::path::PathBuf,
    pub(crate) enrollment_file: std::path::PathBuf,
    pub(crate) policy_file: std::path::PathBuf,
    pub(crate) snapshot_file: std::path::PathBuf,
    pub(crate) secret_file: std::path::PathBuf,
    pub(crate) empty_secret: std::path::PathBuf,
    pub(crate) missing_secret: std::path::PathBuf,
}

pub(crate) fn create_workspace(db_name: &str) -> WorkspaceFiles {
    let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let database = dir.path().join(db_name);
    let enrollment_file = dir.path().join("enrollment.json");
    let policy_file = dir.path().join("policy.json");
    let snapshot_file = dir.path().join("snapshot.json");
    let secret_file = dir.path().join("linear.key");
    let empty_secret = dir.path().join("empty.key");
    let missing_secret = dir.path().join("does-not-exist.key");

    write_bytes(
        &enrollment_file,
        &serde_json::to_vec(&sample_enrollment()).unwrap_or_else(|_| unreachable!()),
    );
    write_bytes(
        &policy_file,
        &serde_json::to_vec(&sample_policy()).unwrap_or_else(|_| unreachable!()),
    );
    write_bytes(&secret_file, b"lin_api_cli_test_token_999\n");
    write_bytes(&empty_secret, b"\n");

    WorkspaceFiles {
        _dir: dir,
        database,
        enrollment_file,
        policy_file,
        snapshot_file,
        secret_file,
        empty_secret,
        missing_secret,
    }
}

pub(crate) fn run_admit(ws: &WorkspaceFiles, sequence: &str) -> serde_json::Value {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_kiln-linear-intake"))
        .args(["admit", "--database"])
        .arg(&ws.database)
        .arg("--enrollment")
        .arg(&ws.enrollment_file)
        .arg("--policy")
        .arg(&ws.policy_file)
        .arg("--snapshot")
        .arg(&ws.snapshot_file)
        .args(["--sequence", sequence])
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| unreachable!())
}

pub(crate) fn run_poll_raw(
    ws: &WorkspaceFiles,
    secret: &std::path::Path,
    endpoint: &str,
    extra: &[&str],
) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_kiln-linear-intake"))
        .args(["poll", "--database"])
        .arg(&ws.database)
        .arg("--enrollment")
        .arg(&ws.enrollment_file)
        .arg("--policy")
        .arg(&ws.policy_file)
        .arg("--secret-file")
        .arg(secret)
        .args(["--endpoint", endpoint])
        .args(extra)
        .output()
        .unwrap_or_else(|_| unreachable!())
}
