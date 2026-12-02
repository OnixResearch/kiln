fn check_swarm_read_and_graph(server: &str, swarm_id: &str) -> crate::fixture::TestResult {
    let read = crate::fixture::kiln_fleet(&[
        "swarm", "read", "--swarm", swarm_id, "--since", "0", "--server", server,
    ])?;
    assert_eq!(read.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&read.stdout).contains("Working cleanly"));

    let bad_member = crate::fixture::kiln_fleet(&[
        "swarm",
        "read",
        "--swarm",
        swarm_id,
        "--member",
        "author-cli&limit=1",
        "--server",
        server,
    ])?;
    assert_eq!(bad_member.status.code(), Some(2));
    let bad_seqs = crate::fixture::kiln_fleet(&[
        "swarm",
        "read",
        "--swarm",
        swarm_id,
        "--seqs",
        "1,2&member=x",
        "--server",
        server,
    ])?;
    assert_eq!(bad_seqs.status.code(), Some(2));

    let graph = crate::fixture::kiln_fleet(&[
        "swarm",
        "graph",
        "--swarm",
        swarm_id,
        "--up-to-seq",
        "2",
        "--server",
        server,
    ])?;
    assert_eq!(graph.status.code(), Some(0));
    assert_eq!(
        crate::fixture::json(&graph.stdout)?.pointer("/graph/up_to_seq"),
        Some(&serde_json::json!(2))
    );

    let status =
        crate::fixture::kiln_fleet(&["swarm", "status", "--swarm", swarm_id, "--server", server])?;
    assert_eq!(status.status.code(), Some(0));
    let list = crate::fixture::kiln_fleet(&["swarm", "list", "--server", server])?;
    assert_eq!(list.status.code(), Some(0));
    Ok(())
}

#[test]
// r[verify kiln.fleet.swarm.surface]
fn swarm_cli_subcommands_round_trip() -> crate::fixture::TestResult {
    let directory = tempfile::tempdir()?;
    let (_service, server, _handles) = crate::fixture::spawn_loopback_service(directory.path())?;

    let created = crate::fixture::kiln_fleet(&[
        "swarm",
        "create",
        "--title",
        "CLI Swarm",
        "--scope",
        "OnixResearch/kiln crates/kiln-fleet",
        "--max-concurrency",
        "3",
        "--server",
        &server,
    ])?;
    assert_eq!(
        created.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let created_json = crate::fixture::json(&created.stdout)?;
    let swarm_id = created_json
        .pointer("/swarm/identity")
        .and_then(serde_json::Value::as_str)
        .ok_or("swarm id")?;

    let spawned = crate::fixture::kiln_fleet(&[
        "swarm",
        "spawn",
        "--swarm",
        swarm_id,
        "--name",
        "author-cli",
        "--role",
        "author",
        "--harness",
        "codex",
        "--model",
        "gpt-5",
        "--scope",
        "OnixResearch/kiln crates/kiln-fleet/src",
        "--brief",
        "Implement CLI",
        "--server",
        &server,
    ])?;
    assert_eq!(spawned.status.code(), Some(0));

    let posted = crate::fixture::kiln_fleet(&[
        "swarm",
        "post",
        "--swarm",
        swarm_id,
        "--sender",
        "author-cli",
        "--kind",
        "status",
        "--mentions",
        "@all",
        "--body",
        "Working cleanly",
        "--server",
        &server,
    ])?;
    assert_eq!(posted.status.code(), Some(0));

    check_swarm_read_and_graph(&server, swarm_id)?;
    Ok(())
}
