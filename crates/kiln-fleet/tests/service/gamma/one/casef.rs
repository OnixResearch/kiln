fn assert_forbidden_targets(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
) {
    for forbidden_target in ["main", "master"] {
        let resp = service.handle(
            remote_ip,
            &crate::support::bearer::authed_request(
                "POST",
                "/v1/merge-train/enqueue",
                Some(serde_json::json!({
                    "pr_number": 202,
                    "repository": "OnixResearch/kiln",
                    "target_branch": forbidden_target,
                    "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "author": "alice",
                    "actor": "zulip:britton",
                    "reviewed": true,
                    "last_green_ms": 195_000
                })),
                Some(admin_auth),
            ),
        );
        assert_eq!(resp.status, 400, "target {forbidden_target}: {}", resp.body);
        assert_eq!(
            resp.body.get("code"),
            Some(&serde_json::json!("merge_train_target_branch_forbidden"))
        );
    }
}

pub(super) fn assert_forbidden_targets_and_actors(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
) {
    assert_forbidden_targets(service, remote_ip, admin_auth);

    for bad_actor in [
        None,
        Some(""),
        Some("   "),
        Some("anonymous"),
        Some("Unknown"),
    ] {
        let mut pause_body = serde_json::json!({ "reason": "hold" });
        if let (Some(actor), Some(obj)) = (bad_actor, pause_body.as_object_mut()) {
            obj.insert("actor".to_owned(), serde_json::json!(actor));
        }
        let resp = service.handle(
            remote_ip,
            &crate::support::bearer::authed_request(
                "POST",
                "/v1/merge-train/pause",
                Some(pause_body),
                Some(admin_auth),
            ),
        );
        assert_eq!(resp.status, 400, "pause actor={bad_actor:?}: {}", resp.body);
        assert_eq!(
            resp.body.get("code"),
            Some(&serde_json::json!("merge_train_empty_actor"))
        );
    }

    let enqueue_missing_actor = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(serde_json::json!({
                "pr_number": 201,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "author": "alice",
                "reviewed": true,
                "last_green_ms": 195_000
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(
        enqueue_missing_actor.status, 400,
        "{}",
        enqueue_missing_actor.body
    );
    assert_eq!(
        enqueue_missing_actor.body.get("code"),
        Some(&serde_json::json!("merge_train_empty_actor"))
    );
}

pub(super) fn assert_reorder_duplicate_and_unknown_dequeue(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
    valid_enqueue: serde_json::Value,
) {
    let admitted = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(valid_enqueue.clone()),
            Some(admin_auth),
        ),
    );
    assert_eq!(admitted.status, 200, "{}", admitted.body);

    for bad_pos in [0usize, 2usize] {
        let resp = service.handle(
            remote_ip,
            &crate::support::bearer::authed_request(
                "POST",
                "/v1/merge-train/reorder",
                Some(serde_json::json!({
                    "pr_number": 201,
                    "new_position": bad_pos,
                    "actor": "zulip:britton"
                })),
                Some(admin_auth),
            ),
        );
        assert_eq!(resp.status, 400, "pos={bad_pos}: {}", resp.body);
        assert_eq!(
            resp.body.get("code"),
            Some(&serde_json::json!("merge_train_position_out_of_range"))
        );
    }

    let duplicate = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(valid_enqueue),
            Some(admin_auth),
        ),
    );
    assert_eq!(duplicate.status, 409, "{}", duplicate.body);
    assert_eq!(
        duplicate.body.get("code"),
        Some(&serde_json::json!("merge_train_duplicate_entry"))
    );

    let unknown_dequeue = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/dequeue",
            Some(serde_json::json!({
                "pr_number": 999,
                "actor": "zulip:britton",
                "reason": "missing"
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(unknown_dequeue.status, 404, "{}", unknown_dequeue.body);
    assert_eq!(
        unknown_dequeue.body.get("code"),
        Some(&serde_json::json!("merge_train_entry_not_found"))
    );
}
