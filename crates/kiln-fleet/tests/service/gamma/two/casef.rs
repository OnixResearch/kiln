const MAX_BATCH_HOOK_ATTEMPTS: usize = 350;

fn assert_post_flush_etag_and_hook(
    service: &kiln_fleet::api::Service,
    batch_planned_payload: &std::path::Path,
    ctx: &super::caseb::FlushCtx<'_>,
    mt_etag_pre_flush: &str,
) -> crate::support::harness::TestResult {
    let mut cond_after_flush = crate::support::bearer::authed_request(
        "GET",
        "/v1/merge-train/status",
        None,
        Some(ctx.ro_auth),
    );
    cond_after_flush.if_none_match = Some(mt_etag_pre_flush.to_owned());
    let status2 = service.handle(ctx.remote_ip, &cond_after_flush);
    assert_eq!(status2.status, 200, "ETag must invalidate after flush");
    assert_ne!(status2.etag.as_deref(), Some(mt_etag_pre_flush));

    let second_flush = service.handle(
        ctx.remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/flush",
            Some(serde_json::json!({})),
            Some(ctx.admin_auth),
        ),
    );
    assert_eq!(second_flush.status, 409, "{}", second_flush.body);
    assert_eq!(
        second_flush.body.get("code"),
        Some(&serde_json::json!("merge_train_batch_already_in_flight"))
    );

    for _ in 0..MAX_BATCH_HOOK_ATTEMPTS {
        if batch_planned_payload.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    let hook_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(batch_planned_payload)?)?;
    assert_eq!(
        hook_json.get("kind"),
        Some(&serde_json::json!("batch_planned"))
    );
    assert_eq!(
        hook_json.get("pr_numbers"),
        Some(&serde_json::json!([501, 502]))
    );
    assert_eq!(
        hook_json.get("actor"),
        Some(&serde_json::json!("herdr-zulip"))
    );
    assert_eq!(
        hook_json.get("base_sha"),
        Some(&serde_json::json!(
            "0000000000000000000000000000000000000001"
        ))
    );
    Ok(())
}

pub(super) fn verify_flush_and_batch_hook(
    service: &mut kiln_fleet::api::Service,
    fleet_db: &std::path::Path,
    batch_planned_payload: &std::path::Path,
    ctx: &super::caseb::FlushCtx<'_>,
) -> crate::support::harness::TestResult {
    super::caseb::verify_pause_and_no_base_flush_errors(service, ctx);

    let mt_store = kiln_fleet::merge_train::MergeTrainStore::open(fleet_db)?;
    mt_store
        .apply(
            kiln_review_core::merge_train::MergeTrainCommand::TargetMoved {
                target_branch: "dev".to_owned(),
                new_base_sha: "0000000000000000000000000000000000000001".to_owned(),
                observed_at_ms: 500_500,
            },
            500_500,
        )
        .map_err(|error| error.to_string())?;

    let pre_flush_status = service.handle(
        ctx.remote_ip,
        &crate::support::bearer::authed_request(
            "GET",
            "/v1/merge-train/status",
            None,
            Some(ctx.ro_auth),
        ),
    );
    let mt_etag_pre_flush = pre_flush_status
        .etag
        .clone()
        .ok_or("missing pre-flush ETag")?;

    service.clock = || 501_000;
    let flushed = service.handle(
        ctx.remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/flush",
            None,
            Some(ctx.admin_auth),
        ),
    );
    assert_eq!(flushed.status, 200, "{}", flushed.body);
    assert_eq!(
        flushed.body.get("actor"),
        Some(&serde_json::json!("herdr-zulip"))
    );
    assert_eq!(
        flushed.body.get("authenticated_as"),
        Some(&serde_json::json!("token:herdr-zulip"))
    );
    assert_eq!(
        flushed
            .body
            .pointer("/outcome/planned_batch/entries/0/pr_number"),
        Some(&serde_json::json!(501))
    );
    assert_eq!(
        flushed
            .body
            .pointer("/outcome/planned_batch/entries/1/pr_number"),
        Some(&serde_json::json!(502))
    );
    assert_eq!(
        flushed
            .body
            .pointer("/status/active_batch/entries/0/pr_number"),
        Some(&serde_json::json!(501))
    );
    assert_eq!(
        flushed.body.pointer("/status/queue"),
        Some(&serde_json::json!([]))
    );

    assert_post_flush_etag_and_hook(service, batch_planned_payload, ctx, &mt_etag_pre_flush)
}
