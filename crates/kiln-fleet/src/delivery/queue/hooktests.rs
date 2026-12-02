//! Unit tests for merge train command hook filtering, delivery, and timeout enforcement.

use std::os::unix::fs::PermissionsExt;

fn write_executable(path: &std::path::Path, content: &str) -> Result<(), String> {
    std::fs::write(path, content).map_err(|error| error.to_string())?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .map_err(|error| error.to_string())
}

#[test]
fn hook_filtering_and_execution_delivers_payload_and_enforces_timeout() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let out_payload = dir.path().join("payload.json");
    let out_env = dir.path().join("env.txt");
    let hook_script = dir.path().join("capture-hook.sh");
    let script = format!(
        "#!/bin/sh\nset -eu\ncat > '{}'\nprintf '%s|%s|%s|%s|%s\\n' \"$KILN_MERGE_TRAIN_HOOK_ID\" \"$KILN_MERGE_TRAIN_EVENT_KIND\" \"$KILN_MERGE_TRAIN_REPO\" \"$KILN_MERGE_TRAIN_TARGET\" \"$*\" > '{}'\n",
        out_payload.display(),
        out_env.display()
    );
    write_executable(&hook_script, &script)?;

    let paused_hook = crate::config::MergeTrainHookConfig {
        id: "pause-only".to_owned(),
        events: std::collections::BTreeSet::from([
            kiln_review_core::merge_train::MergeTrainEventKind::Paused,
        ]),
        executable: hook_script,
        args: vec!["--flag".to_owned(), "v1".to_owned()],
        timeout_ms: 5_000,
        enabled: true,
    };
    let disabled_hook = crate::config::MergeTrainHookConfig {
        id: "disabled-wildcard".to_owned(),
        events: std::collections::BTreeSet::new(),
        executable: std::path::PathBuf::from("/usr/bin/true"),
        args: Vec::new(),
        timeout_ms: 5_000,
        enabled: false,
    };

    let hooks = vec![paused_hook.clone(), disabled_hook];
    assert!(
        super::matching_merge_train_hooks(
            &hooks,
            kiln_review_core::merge_train::MergeTrainEventKind::Enqueued,
        )
        .is_empty()
    );
    let matched = super::matching_merge_train_hooks(
        &hooks,
        kiln_review_core::merge_train::MergeTrainEventKind::Paused,
    );
    assert_eq!(matched.len(), 1);
    assert_eq!(
        matched.first().map(|hook| hook.id.as_str()),
        Some("pause-only")
    );

    let event = kiln_review_core::merge_train::MergeTrainEvent::new(
        kiln_review_core::merge_train::MergeTrainEventKind::Paused,
        "OnixResearch/kiln",
        "dev",
        123_456,
    )
    .with_actor("operator:alice")
    .with_details("maintenance window");
    let payload = serde_json::to_vec(&event).map_err(|error| error.to_string())?;
    super::execute_merge_train_hook(&paused_hook, &event, &payload)?;

    let captured_payload = std::fs::read(&out_payload).map_err(|error| error.to_string())?;
    let decoded: kiln_review_core::merge_train::MergeTrainEvent =
        serde_json::from_slice(&captured_payload).map_err(|error| error.to_string())?;
    assert_eq!(decoded, event);
    let captured_env = std::fs::read_to_string(&out_env).map_err(|error| error.to_string())?;
    assert_eq!(
        captured_env.trim(),
        "pause-only|paused|OnixResearch/kiln|dev|--flag v1"
    );
    assert_slow_hook_times_out(dir.path(), &event, &payload)
}

fn assert_slow_hook_times_out(
    dir: &std::path::Path,
    event: &kiln_review_core::merge_train::MergeTrainEvent,
    payload: &[u8],
) -> Result<(), String> {
    let slow_script = dir.join("slow-hook.sh");
    write_executable(&slow_script, "#!/bin/sh\nsleep 10\n")?;
    let slow_hook = crate::config::MergeTrainHookConfig {
        id: "slow".to_owned(),
        events: std::collections::BTreeSet::new(),
        executable: slow_script,
        args: Vec::new(),
        timeout_ms: 50,
        enabled: true,
    };
    let timeout_err = super::execute_merge_train_hook(&slow_hook, event, payload);
    assert!(
        matches!(timeout_err, Err(ref msg) if msg.contains("timed out")),
        "expected timeout error, got {timeout_err:?}"
    );
    Ok(())
}
