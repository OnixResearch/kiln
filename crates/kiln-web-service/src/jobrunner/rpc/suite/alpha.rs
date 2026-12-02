use std::os::unix::fs::PermissionsExt;

fn mutate_callback_field(
    wrong: &mut serde_json::Value,
    field: &str,
    replacement: serde_json::Value,
) -> super::harness::TestResult {
    let is_repo_field = [
        "native_id",
        "provider_namespace",
        "native_kind",
        "contract_version",
        "extra_repository_field",
    ]
    .contains(&field);
    if is_repo_field {
        wrong
            .get_mut("repository")
            .and_then(serde_json::Value::as_object_mut)
            .ok_or("repository object missing")?
            .insert(field.into(), replacement);
    } else {
        let slot = wrong.get_mut(field).ok_or("callback field missing")?;
        *slot = replacement;
    }
    Ok(())
}

fn assert_wrong_callback_rejected(
    field: &str,
    replacement: serde_json::Value,
) -> super::harness::TestResult {
    let mut data = super::harness::fixture()?;
    let clone = data.root_path.join("worker-clone");
    let source_path = data
        .profile
        .repository_path
        .to_str()
        .ok_or("repository path non-UTF8")?;
    git2::Repository::clone(source_path, &clone)?;
    data.profile.repository_path = clone;
    std::fs::create_dir(&data.profile.work_root)?;
    std::fs::set_permissions(
        &data.profile.work_root,
        std::fs::Permissions::from_mode(0o700),
    )?;
    let marker = data.root_path.join("command-executed");
    let step = data.profile.steps.first_mut().ok_or("step missing")?;
    step.program = "/bin/sh".into();
    step.argv = vec![
        "-c".into(),
        ": > \"$1\"".into(),
        "denial-probe".into(),
        marker.to_str().ok_or("marker path non-UTF8")?.into(),
    ];
    let context = crate::worker::SourceContext {
        provider: "git".into(),
        repository: data.profile.source_repository.clone(),
        revision: data.source.exact_revision.native_id.as_str().into(),
    };
    let mut wrong = serde_json::to_value(data.binding)?;
    mutate_callback_field(&mut wrong, field, replacement)?;
    let server = super::tls::receiver(vec![(
        std::time::Duration::ZERO,
        serde_json::json!({"runs": [wrong]}),
    )])?;
    data.profile.service_origin = server.origin.clone();
    let result = crate::worker::run_job(
        &data.profile,
        &context,
        &std::sync::atomic::AtomicBool::new(false),
    );
    assert_eq!(
        server.finish()?,
        1,
        "unexpected callback/upload request for {field}"
    );
    assert!(result.is_err(), "wrong callback {field} was admitted");
    assert!(!marker.exists(), "command executed for rejected {field}");
    assert_eq!(std::fs::read_dir(&data.profile.work_root)?.count(), 0);
    Ok(())
}

// r[verify kiln.web.remote_workers.source]
// r[verify kiln.web.remote_workers.source.scenario.denied]
#[test]
fn independent_clone_rejects_wrong_callback_source_before_commands_or_uploads()
-> super::harness::TestResult {
    for (field, replacement) in [
        ("native_id", serde_json::json!("f".repeat(64))),
        ("provider_namespace", serde_json::json!("pijul")),
        ("native_kind", serde_json::json!("commit")),
        ("contract_version", serde_json::json!(2)),
        ("extra_repository_field", serde_json::json!(true)),
        ("repository", serde_json::Value::Null),
        ("source_revision", serde_json::json!("f".repeat(40))),
        ("canonical_tree", serde_json::json!("f".repeat(64))),
    ] {
        assert_wrong_callback_rejected(field, replacement)?;
    }
    Ok(())
}

#[test]
fn binding_lookup_budget_bounds_slow_valid_https_response() -> super::harness::TestResult {
    let mut data = super::harness::fixture()?;
    data.profile.lookup_timeout_ms = 1000;
    data.profile.http_timeout_ms = 5000;
    let server = super::tls::receiver(vec![(
        std::time::Duration::from_millis(3500),
        serde_json::json!({"runs": [data.binding]}),
    )])?;
    data.profile.service_origin = server.origin.clone();
    data.profile.admit()?;
    let clock = crate::host::Clock::stepped(0, 0, 10);
    let client = crate::jobrunner::rpc::ServiceClient::new_with_clock(&data.profile, clock)?;
    let result = client.await_binding(
        &data.profile,
        &data.source,
        &std::sync::atomic::AtomicBool::new(false),
    );
    assert_eq!(server.finish()?, 1);
    assert!(result.is_err(), "late valid binding was accepted");
    Ok(())
}

#[test]
fn binding_lookup_does_not_start_request_after_poll_sleep_exhausts_budget()
-> super::harness::TestResult {
    let mut data = super::harness::fixture()?;
    data.profile.lookup_timeout_ms = 300;
    data.profile.poll_interval_ms = 300;
    data.profile.http_timeout_ms = 3000;
    let server = super::tls::receiver(vec![
        (std::time::Duration::ZERO, serde_json::json!({"runs": []})),
        (
            std::time::Duration::ZERO,
            serde_json::json!({"runs": [data.binding]}),
        ),
    ])?;
    data.profile.service_origin = server.origin.clone();
    data.profile.admit()?;
    let clock = crate::host::Clock::stepped(0, 0, 100);
    let client = crate::jobrunner::rpc::ServiceClient::new_with_clock(&data.profile, clock)?;
    let result = client.await_binding(
        &data.profile,
        &data.source,
        &std::sync::atomic::AtomicBool::new(false),
    );
    assert_eq!(server.finish()?, 1, "expired poll issued another request");
    assert!(result.is_err(), "expired poll accepted a binding");
    Ok(())
}

#[test]
fn binding_lookup_admits_exact_source_within_budget_after_pending_dispatch()
-> super::harness::TestResult {
    let mut data = super::harness::fixture()?;
    data.profile.lookup_timeout_ms = 2000;
    data.profile.http_timeout_ms = 3000;
    let server = super::tls::receiver(vec![
        (std::time::Duration::ZERO, serde_json::json!({"runs": []})),
        (
            std::time::Duration::from_millis(20),
            serde_json::json!({"runs": [data.binding.clone()]}),
        ),
    ])?;
    data.profile.service_origin = server.origin.clone();
    data.profile.admit()?;
    let clock = crate::host::Clock::stepped(0, 0, 10);
    let client = crate::jobrunner::rpc::ServiceClient::new_with_clock(&data.profile, clock)?;
    let result = client.await_binding(
        &data.profile,
        &data.source,
        &std::sync::atomic::AtomicBool::new(false),
    );
    assert_eq!(server.finish()?, 2);
    let admitted = result?;
    crate::jobrunner::rpc::http::exact_binding(&data.binding, &admitted)?;
    let mut stale = admitted;
    stale.attempt_id = "different-attempt".into();
    assert!(crate::jobrunner::rpc::http::exact_binding(&data.binding, &stale).is_err());
    Ok(())
}

#[test]
fn binding_lookup_keeps_shorter_http_timeout_and_never_retries_failure()
-> super::harness::TestResult {
    let mut data = super::harness::fixture()?;
    data.profile.lookup_timeout_ms = 2000;
    data.profile.http_timeout_ms = 300;
    let server = super::tls::receiver(vec![
        (
            std::time::Duration::from_millis(1500),
            serde_json::json!({"runs": [data.binding]}),
        ),
        (std::time::Duration::ZERO, serde_json::json!({"runs": []})),
    ])?;
    data.profile.service_origin = server.origin.clone();
    data.profile.admit()?;
    let clock = crate::host::Clock::fixed(0, 0);
    let client = crate::jobrunner::rpc::ServiceClient::new_with_clock(&data.profile, clock)?;
    let result = client.await_binding(
        &data.profile,
        &data.source,
        &std::sync::atomic::AtomicBool::new(false),
    );
    assert_eq!(server.finish()?, 1, "failed HTTP request was retried");
    assert!(result.is_err(), "binding ignored the shorter HTTP timeout");
    Ok(())
}
