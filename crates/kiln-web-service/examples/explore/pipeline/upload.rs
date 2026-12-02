//! Synthetic Git revision advancement and retained log/report/artifact/telemetry attachment.

use base64::Engine;

pub(crate) fn call(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    body: serde_json::Value,
    role: kiln_web_service::engine::Role,
) -> crate::app::Result<serde_json::Value> {
    crate::app::accepted(engine.api("POST", path, &serde_json::to_vec(&body)?, role)?)
        .map_err(|error| format!("CI seed {path}: {error}").into())
}

pub(crate) fn exact<'a>(run: &'a serde_json::Value, key: &str) -> crate::app::Result<&'a str> {
    Ok(run
        .get(key)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("Run lacks {key}"))?)
}

pub(crate) fn advance(repository: &git2::Repository, number: usize) -> crate::app::Result<String> {
    let root = repository
        .workdir()
        .ok_or("Example source has no worktree")?;
    std::fs::create_dir_all(root.join("src"))?;
    std::fs::write(
        root.join("README.md"),
        format!(
            "# Example application\n\nSynthetic CI revision {number}. No source command is executed.\n"
        ),
    )?;
    std::fs::write(
        root.join("src/lib.rs"),
        format!("pub fn release_version() -> u32 {{ {number} }}\n"),
    )?;
    let mut index = repository.index()?;
    index.add_all(["*"], git2::IndexAddOption::DEFAULT, None)?;
    let tree_id = index.write_tree()?;
    let tree = repository.find_tree(tree_id)?;
    let parent = repository
        .head()
        .ok()
        .and_then(|head| head.target())
        .map(|id| repository.find_commit(id))
        .transpose()?;
    let parents: Vec<_> = parent.iter().collect();
    let signature = git2::Signature::now("Synthetic contributor", "example@examples.invalid")?;
    let id = repository.commit(
        Some("refs/heads/main"),
        &signature,
        &signature,
        &format!("Example change {number}: retain exact CI input"),
        &tree,
        &parents,
    )?;
    repository.set_head("refs/heads/main")?;
    Ok(id.to_string())
}

fn attach_logs(
    engine: &mut kiln_web_service::engine::Engine,
    run: &serde_json::Value,
    id: &str,
    is_failed: bool,
) -> crate::app::Result {
    for node in run
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .ok_or("Run nodes absent")?
    {
        let node = node
            .get("id")
            .and_then(serde_json::Value::as_str)
            .or_else(|| node.get("node_id").and_then(serde_json::Value::as_str))
            .ok_or("Run node id absent")?;
        let stderr = if is_failed && node == "test" {
            "[synthetic example]\nerror: release_version_matches_manifest failed\nassertion failed at src/lib.rs:1: expected 2, observed 3\ntest result: FAILED. 2 passed; 1 failed; 1 ignored\n".to_owned()
        } else {
            "[synthetic example] No diagnostic error recorded.\n".to_owned()
        };
        let stdout = format!(
            "[synthetic example; no process executed]\nPreparing {node} on exact source {}\nstep 1/2: read admitted inputs\nstep 2/2: retain example output\n",
            exact(run, "source_revision")?
        );
        for (stream, content) in [("stdout", stdout), ("stderr", stderr)] {
            let body = serde_json::json!({
                "attempt_id": run.get("attempt_id"),
                "execution": run.get("execution"),
                "source_revision": run.get("source_revision"),
                "node_id": node,
                "stream": stream,
                "cursor": 0,
                "body_base64": base64::engine::general_purpose::STANDARD.encode(content.as_bytes()),
                "blake3": blake3::hash(content.as_bytes()).to_hex().to_string(),
                "truncated": false
            });
            call(
                engine,
                &format!("/api/runs/{id}/logs"),
                body,
                kiln_web_service::engine::Role::Worker,
            )?;
        }
    }
    Ok(())
}

fn attach_reports(
    engine: &mut kiln_web_service::engine::Engine,
    run: &serde_json::Value,
    id: &str,
    is_failed: bool,
) -> crate::app::Result {
    let junit = if is_failed {
        b"<testsuite name='release' tests='4' failures='1' skipped='1'><testcase classname='release' name='identity_is_exact' time='0.02'/><testcase classname='release' name='artifact_is_bounded' time='0.01'/><testcase classname='release' name='release_version_matches_manifest' file='src/lib.rs' line='1' time='0.03'><failure message='expected 2, observed 3'>Synthetic regression: version mismatch</failure></testcase><testcase classname='release' name='remote_publication'><skipped message='No remote effects in examples'/></testcase></testsuite>".as_slice()
    } else {
        b"<testsuite name='release' tests='4' skipped='1'><testcase classname='release' name='identity_is_exact' time='0.02'/><testcase classname='release' name='artifact_is_bounded' time='0.01'/><testcase classname='release' name='release_version_matches_manifest' file='src/lib.rs' line='1' time='0.03'/><testcase classname='release' name='remote_publication'><skipped message='No remote effects in examples'/></testcase></testsuite>".as_slice()
    };
    let native = serde_json::to_vec(&serde_json::json!({
        "schema": "kiln.example.evidence.v1",
        "verdict": if is_failed { "block" } else { "pass" },
        "synthetic": true,
        "message": "Illustrative retained observation, not an executed check or acceptance",
        "non_claims": ["No source command executed", "No merge or release authority"]
    }))?;
    let review = serde_json::to_vec(&crate::pipeline::receipt_document(
        if is_failed { "rejected" } else { "accepted" },
        0,
    )?)?;
    let lcov = b"TN:synthetic-example\nSF:src/lib.rs\nDA:1,1\nDA:2,0\nLF:2\nLH:1\nend_of_record\n";
    for (kind, name, content) in [
        ("junit", "tests.xml", junit),
        ("lcov", "coverage.info", lcov.as_slice()),
        ("review", "review.json", review.as_slice()),
        ("gate", "gate.json", native.as_slice()),
        ("provenance", "provenance.json", native.as_slice()),
    ] {
        let body = serde_json::json!({
            "run_id": id,
            "attempt_id": run.get("attempt_id"),
            "execution": run.get("execution"),
            "source_revision": run.get("source_revision"),
            "node_id": "test",
            "kind": kind,
            "name": name,
            "body_base64": base64::engine::general_purpose::STANDARD.encode(content),
            "blake3": blake3::hash(content).to_hex().to_string()
        });
        call(
            engine,
            &format!("/api/runs/{id}/reports"),
            body,
            kiln_web_service::engine::Role::Worker,
        )?;
    }
    Ok(())
}

pub(crate) fn attach_all(
    engine: &mut kiln_web_service::engine::Engine,
    run: &serde_json::Value,
    is_failed: bool,
) -> crate::app::Result {
    let id = exact(run, "id")?;
    attach_logs(engine, run, id, is_failed)?;
    attach_reports(engine, run, id, is_failed)?;
    let artifact =
        b"Synthetic release notes\nThis is a downloadable example artifact, not a built product.\n";
    call(
        engine,
        &format!("/api/runs/{id}/artifacts"),
        serde_json::json!({
            "attempt_id": run.get("attempt_id"),
            "execution": run.get("execution"),
            "source_revision": run.get("source_revision"),
            "node_id": "test",
            "name": "release-notes.txt",
            "body_base64": base64::engine::general_purpose::STANDARD.encode(artifact),
            "blake3": blake3::hash(artifact).to_hex().to_string()
        }),
        kiln_web_service::engine::Role::Worker,
    )?;
    let time = crate::app::now_ms()?;
    call(
        engine,
        &format!("/api/runs/{id}/telemetry"),
        serde_json::json!({
            "binding": {
                "run_id": id,
                "source_revision": run.get("source_revision"),
                "attempt_id": run.get("attempt_id"),
                "execution": run.get("execution"),
                "node_id": "test"
            },
            "sequence": 1,
            "step": {
                "step_index": 0,
                "started_at_ms": time.saturating_sub(45),
                "completed_at_ms": time,
                "duration_ms": 45,
                "exit_code": if is_failed { 101 } else { 0 },
                "cpu_time_us": 12000,
                "peak_memory_bytes": 8_388_608
            }
        }),
        kiln_web_service::engine::Role::Worker,
    )?;
    Ok(())
}
