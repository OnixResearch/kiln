pub(super) struct FlushCtx<'a> {
    pub(super) remote_ip: std::net::IpAddr,
    pub(super) admin_auth: &'a str,
    pub(super) ro_auth: &'a str,
}

pub(super) fn verify_enqueue_invalidates_etags(
    service: &kiln_fleet::api::Service,
    ctx: &FlushCtx<'_>,
    mt_etag0: &str,
    snap_etag0: &str,
) -> crate::support::harness::TestResult {
    for (pr_number, sha, author) in [
        (501_u64, "1111111111111111111111111111111111111111", "alice"),
        (502_u64, "2222222222222222222222222222222222222222", "bob"),
    ] {
        let enq = service.handle(
            ctx.remote_ip,
            &crate::support::bearer::authed_request(
                "POST",
                "/v1/merge-train/enqueue",
                Some(serde_json::json!({
                    "pr_number": pr_number,
                    "repository": "OnixResearch/kiln",
                    "target_branch": "dev",
                    "head_sha": sha,
                    "author": author,
                    "actor": "zulip:britton",
                    "reviewed": true,
                    "last_green_ms": 499_000
                })),
                Some(ctx.admin_auth),
            ),
        );
        assert_eq!(enq.status, 200, "enqueue #{pr_number}: {}", enq.body);
        assert!(
            enq.body
                .pointer("/status/next_batch_preview/planned_prs")
                .is_some(),
            "enqueue response missing live next_batch_preview: {}",
            enq.body
        );
    }

    assert_etags_invalidated(service, ctx, mt_etag0, snap_etag0)
}

fn assert_etags_invalidated(
    service: &kiln_fleet::api::Service,
    ctx: &FlushCtx<'_>,
    mt_etag0: &str,
    snap_etag0: &str,
) -> crate::support::harness::TestResult {
    let mut cond_status_after_enq = crate::support::bearer::authed_request(
        "GET",
        "/v1/merge-train/status",
        None,
        Some(ctx.ro_auth),
    );
    cond_status_after_enq.if_none_match = Some(mt_etag0.to_owned());
    let status1 = service.handle(ctx.remote_ip, &cond_status_after_enq);
    assert_eq!(status1.status, 200, "ETag must invalidate after enqueue");
    let mt_etag1 = status1.etag.clone().ok_or("missing updated mt ETag")?;
    assert_ne!(mt_etag1.as_str(), mt_etag0);
    assert_eq!(
        status1.body.pointer("/next_batch_preview/planned_prs"),
        Some(&serde_json::json!([501, 502]))
    );
    assert_eq!(
        status1
            .body
            .pointer("/recent_events")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(2)
    );

    let mut cond_snap_after_enq =
        crate::support::bearer::authed_request("GET", "/v1/snapshot", None, Some(ctx.ro_auth));
    cond_snap_after_enq.if_none_match = Some(snap_etag0.to_owned());
    let snap1 = service.handle(ctx.remote_ip, &cond_snap_after_enq);
    assert_eq!(
        snap1.status, 200,
        "snapshot ETag must invalidate after merge-train enqueue"
    );
    assert_eq!(
        snap1
            .body
            .pointer("/merge_train/next_batch_preview/planned_prs"),
        Some(&serde_json::json!([501, 502]))
    );
    assert_eq!(
        snap1
            .body
            .pointer("/merge_train/recent_events")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    Ok(())
}

pub(super) fn verify_pause_and_no_base_flush_errors(
    service: &kiln_fleet::api::Service,
    ctx: &FlushCtx<'_>,
) {
    let paused = service.handle(
        ctx.remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/pause",
            Some(serde_json::json!({ "actor": "zulip:britton", "reason": "hold flush" })),
            Some(ctx.admin_auth),
        ),
    );
    assert_eq!(paused.status, 200, "{}", paused.body);

    let paused_flush = service.handle(
        ctx.remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/flush",
            Some(serde_json::json!({})),
            Some(ctx.admin_auth),
        ),
    );
    assert_eq!(paused_flush.status, 409, "{}", paused_flush.body);
    assert_eq!(
        paused_flush.body.get("code"),
        Some(&serde_json::json!("merge_train_train_paused"))
    );

    let resumed = service.handle(
        ctx.remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/resume",
            Some(serde_json::json!({ "actor": "zulip:britton" })),
            Some(ctx.admin_auth),
        ),
    );
    assert_eq!(resumed.status, 200, "{}", resumed.body);

    let no_base_flush = service.handle(
        ctx.remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/flush",
            None,
            Some(ctx.admin_auth),
        ),
    );
    assert_eq!(no_base_flush.status, 400, "{}", no_base_flush.body);
    assert_eq!(
        no_base_flush.body.get("code"),
        Some(&serde_json::json!("merge_train_invalid_input"))
    );
}
