const FAKE_CAIRN_SCRIPT: &str = r#"#!/bin/sh
if [ "$1" = "scaffold" ] && [ "$2" = "change" ]; then
  change_id="$3"
  root=""
  while [ $# -gt 0 ]; do
    if [ "$1" = "--root" ]; then
      root="$2"
      shift 2
    else
      shift
    fi
  done
  mkdir -p "$root/.cairn/changes/$change_id/specs"
  printf '# Proposal: %s\n\n## Why\nScaffolded by cairn CLI\n' "$change_id" > "$root/.cairn/changes/$change_id/proposal.md"
  : > "$root/.cairn/changes/$change_id/design.md"
  : > "$root/.cairn/changes/$change_id/tasks.md"
  exit 0
fi
if [ "$1" = "validate" ]; then
  echo "strict check failed: missing RFD link" >&2
  exit 1
fi
exit 2
"#;

fn check_strict_validate(service: &kiln_fleet::api::Service) {
    // Fill design and tasks so structural gates pass, then verify strict cairn CLI failure propagates.
    assert_eq!(
        service
            .route(
                crate::support::harness::COORDINATOR,
                &crate::support::harness::request(
                    "POST",
                    "/v1/cairn/artifact",
                    Some(serde_json::json!({
                        "repository": "onix/kiln",
                        "change_id": "cli-scaffolded",
                        "artifact": "design",
                        "content": "# Design\nOk.",
                    })),
                ),
                1_100,
            )
            .status,
        200
    );
    assert_eq!(
        service
            .route(
                crate::support::harness::COORDINATOR,
                &crate::support::harness::request(
                    "POST",
                    "/v1/cairn/artifact",
                    Some(serde_json::json!({
                        "repository": "onix/kiln",
                        "change_id": "cli-scaffolded",
                        "artifact": "tasks",
                        "content": "- [ ] Done\n",
                    })),
                ),
                1_200,
            )
            .status,
        200
    );
    let strict_res = service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request(
            "POST",
            "/v1/cairn/validate",
            Some(serde_json::json!({
                "repository": "onix/kiln",
                "change_id": "cli-scaffolded",
            })),
        ),
        1_300,
    );
    assert_eq!(strict_res.status, 200);
    assert_eq!(
        strict_res.body.get("passed"),
        Some(&serde_json::json!(false))
    );
    assert!(
        strict_res
            .body
            .get("errors")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|errs| {
                errs.iter().any(|e| {
                    e.as_str()
                        .is_some_and(|s| s.contains("strict check failed"))
                })
            })
    );
}

#[test]
fn cairn_executable_hook_runs_scaffold_and_strict_validate() -> crate::support::harness::TestResult
{
    let directory = tempfile::tempdir()?;
    crate::support::harness::write_enrollment(directory.path())?;
    let repo_dir = directory.path().join("exec-repo");
    std::fs::create_dir_all(&repo_dir)?;

    let fake_cairn = crate::support::harness::executable("fake-cairn", FAKE_CAIRN_SCRIPT)?;
    let mut document = crate::support::harness::config(
        directory.path(),
        crate::support::harness::fake_tailscale()?,
    );
    if let Some(obj) = document.as_object_mut() {
        obj.insert("cairn_executable".to_owned(), serde_json::json!(fake_cairn));
        obj.insert(
            "cairn_roots".to_owned(),
            serde_json::json!({ "onix/kiln": repo_dir }),
        );
    }
    let cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = kiln_fleet::api::Service::new(cfg)?;

    let created = service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request(
            "POST",
            "/v1/cairn/create",
            Some(serde_json::json!({
                "repository": "onix/kiln",
                "change_id": "cli-scaffolded",
                "request": "Run scaffold CLI",
            })),
        ),
        1_000,
    );
    assert_eq!(created.status, 201, "{}", created.body);
    assert_eq!(
        crate::support::harness::text(&created.body, "/change/summary"),
        "Scaffolded by cairn CLI"
    );

    check_strict_validate(&service);
    Ok(())
}
