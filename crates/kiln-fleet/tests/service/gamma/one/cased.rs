use std::os::unix::fs::PermissionsExt as _;

const MAX_HOOK_POLL_ATTEMPTS: usize = 350;

fn write_hook_script(
    root: &std::path::Path,
    name: &str,
    payload_path: &std::path::Path,
    meta_path: &std::path::Path,
) -> crate::support::harness::TestResult<std::path::PathBuf> {
    let script_path = root.join(name);
    let body = format!(
        "#!/bin/sh\nset -eu\ntmp_payload='{}.tmp'\ncat > \"$tmp_payload\"\nmv \"$tmp_payload\" '{}'\ntmp_meta='{}.tmp'\nprintf '%s|%s|%s|%s|%s\\n' \"$KILN_MERGE_TRAIN_HOOK_ID\" \"$KILN_MERGE_TRAIN_EVENT_KIND\" \"$KILN_MERGE_TRAIN_REPO\" \"$KILN_MERGE_TRAIN_TARGET\" \"$*\" > \"$tmp_meta\"\nmv \"$tmp_meta\" '{}'\n",
        payload_path.display(),
        payload_path.display(),
        meta_path.display(),
        meta_path.display(),
    );
    std::fs::write(&script_path, body)?;
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))?;
    Ok(script_path)
}

fn wait_for_hook_file(path: &std::path::Path) -> crate::support::harness::TestResult<String> {
    for _ in 0..MAX_HOOK_POLL_ATTEMPTS {
        if path.exists() {
            return Ok(std::fs::read_to_string(path)?);
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    Err(format!("timed out waiting for hook output {}", path.display()).into())
}

fn configure_hook_service(
    root: &std::path::Path,
    paused_exec: &std::path::Path,
    enqueued_exec: &std::path::Path,
    disabled_exec: &std::path::Path,
) -> crate::support::harness::TestResult<kiln_fleet::api::Service> {
    let mut document =
        crate::support::harness::config(root, crate::support::harness::fake_tailscale()?);
    if let Some(obj) = document.as_object_mut() {
        obj.insert(
            "merge_train_hooks".to_owned(),
            serde_json::json!([
                {
                    "id": "on-paused",
                    "events": ["paused"],
                    "executable": paused_exec,
                    "args": ["--mode", "pause"],
                    "timeout_ms": 5_000,
                    "enabled": true
                },
                {
                    "id": "on-enqueued",
                    "events": ["enqueued"],
                    "executable": enqueued_exec,
                    "args": ["--mode", "enqueue"],
                    "timeout_ms": 5_000
                },
                {
                    "id": "off-hook",
                    "executable": disabled_exec,
                    "enabled": false
                }
            ]),
        );
    }
    let cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let mut service = kiln_fleet::api::Service::new(cfg)?;
    service.clock = || 300_000;
    Ok(service)
}

fn assert_enqueue_hook_delivery(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
    enqueued_meta: &std::path::Path,
    enqueued_payload: &std::path::Path,
) -> crate::support::harness::TestResult {
    let enq = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(serde_json::json!({
                "pr_number": 401,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "dddddddddddddddddddddddddddddddddddddddd",
                "author": "alice",
                "actor": "operator:alice",
                "reviewed": true,
                "last_green_ms": 295_000
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(enq.status, 200, "{}", enq.body);
    let enq_meta_text = wait_for_hook_file(enqueued_meta)?;
    assert_eq!(
        enq_meta_text.trim(),
        "on-enqueued|enqueued|OnixResearch/kiln|dev|--mode enqueue"
    );
    let enq_event: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(enqueued_payload)?)?;
    assert_eq!(enq_event.get("kind"), Some(&serde_json::json!("enqueued")));
    assert_eq!(
        enq_event.get("repository"),
        Some(&serde_json::json!("OnixResearch/kiln"))
    );
    assert_eq!(
        enq_event.get("target_branch"),
        Some(&serde_json::json!("dev"))
    );
    assert_eq!(enq_event.get("pr_numbers"), Some(&serde_json::json!([401])));
    assert_eq!(
        enq_event.get("actor"),
        Some(&serde_json::json!("operator:alice"))
    );
    Ok(())
}

fn assert_pause_hook_delivery(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
    paused_meta: &std::path::Path,
    paused_payload: &std::path::Path,
) -> crate::support::harness::TestResult {
    let paused = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/pause",
            Some(serde_json::json!({
                "actor": "operator:britton",
                "reason": "cut release"
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(paused.status, 200, "{}", paused.body);
    let pause_meta_text = wait_for_hook_file(paused_meta)?;
    assert_eq!(
        pause_meta_text.trim(),
        "on-paused|paused|OnixResearch/kiln|dev|--mode pause"
    );
    let pause_event: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(paused_payload)?)?;
    assert_eq!(pause_event.get("kind"), Some(&serde_json::json!("paused")));
    assert_eq!(
        pause_event.get("repository"),
        Some(&serde_json::json!("OnixResearch/kiln"))
    );
    assert_eq!(
        pause_event.get("target_branch"),
        Some(&serde_json::json!("dev"))
    );
    assert_eq!(
        pause_event.get("actor"),
        Some(&serde_json::json!("operator:britton"))
    );
    assert_eq!(
        pause_event.get("details"),
        Some(&serde_json::json!("cut release"))
    );
    Ok(())
}

#[test]
fn merge_train_event_hooks_invoke_matching_and_skip_filtered_events()
-> crate::support::harness::TestResult {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    crate::support::harness::write_enrollment(root)?;

    let paused_payload = root.join("paused-payload.json");
    let paused_meta = root.join("paused-meta.txt");
    let enqueued_payload = root.join("enqueued-payload.json");
    let enqueued_meta = root.join("enqueued-meta.txt");
    let disabled_marker = root.join("disabled-ran.txt");

    let paused_exec = write_hook_script(root, "hook-paused.sh", &paused_payload, &paused_meta)?;
    let enqueued_exec =
        write_hook_script(root, "hook-enqueued.sh", &enqueued_payload, &enqueued_meta)?;
    let disabled_exec = root.join("hook-disabled.sh");
    std::fs::write(
        &disabled_exec,
        format!("#!/bin/sh\necho ran > '{}'\n", disabled_marker.display()),
    )?;
    std::fs::set_permissions(&disabled_exec, std::fs::Permissions::from_mode(0o755))?;

    let service = configure_hook_service(root, &paused_exec, &enqueued_exec, &disabled_exec)?;
    let remote_ip: std::net::IpAddr = "203.0.113.42".parse()?;
    let admin_auth =
        crate::support::bearer::mint_token(&service, "hook-admin", "hook-admin", "admin")?;

    assert_enqueue_hook_delivery(
        &service,
        remote_ip,
        &admin_auth,
        &enqueued_meta,
        &enqueued_payload,
    )?;
    assert!(
        !paused_meta.exists(),
        "filtered-out paused hook should not run"
    );
    assert!(!disabled_marker.exists(), "disabled hook should not run");

    assert_pause_hook_delivery(
        &service,
        remote_ip,
        &admin_auth,
        &paused_meta,
        &paused_payload,
    )?;
    assert!(!disabled_marker.exists(), "disabled hook should not run");
    Ok(())
}
