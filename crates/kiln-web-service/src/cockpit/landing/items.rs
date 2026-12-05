struct TableCtx<'a> {
    op_cap: Option<&'a kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    barrier_pr: Option<u64>,
    speculative: Option<&'a super::staging::SpeculativeTrainSummary>,
    hidden_modules_input: &'a str,
}

pub(super) fn render_merge_queue_table(
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    mt: &serde_json::Map<String, serde_json::Value>,
    active_batch: Option<&serde_json::Map<String, serde_json::Value>>,
    barrier_pr: Option<u64>,
    speculative: Option<&super::staging::SpeculativeTrainSummary>,
    hidden_modules_input: &str,
) -> String {
    let ctx = TableCtx {
        op_cap,
        barrier_pr,
        speculative,
        hidden_modules_input,
    };
    let mut rows_html = String::new();
    let mut displayed = 0usize;
    if let Some(batch) = active_batch {
        rows_html.push_str(&render_inflight_rows(&mut displayed, batch, &ctx));
    }
    if let Some(queue) = mt.get("queue").and_then(serde_json::Value::as_array) {
        rows_html.push_str(&render_queued_rows(&mut displayed, queue, &ctx));
    }
    if rows_html.is_empty() {
        "<div class=\"muted\">Merge queue is empty.</div>".to_owned()
    } else {
        format!(
            "<div class=\"tbl-wrap\"><table class=\"tbl\"><thead><tr><th>State</th><th>Pos</th><th>PR</th><th>Author</th><th>Skips</th><th>Paths</th><th>Actions</th></tr></thead><tbody>{rows_html}</tbody></table></div>"
        )
    }
}

fn render_inflight_rows(
    displayed: &mut usize,
    batch: &serde_json::Map<String, serde_json::Value>,
    ctx: &TableCtx<'_>,
) -> String {
    let mut rows_html = String::new();
    let Some(entries) = batch.get("entries").and_then(serde_json::Value::as_array) else {
        return rows_html;
    };
    let web_auth = kiln_core::fleet::action_witnesses::CallerAuthContext::peer_operator(
        "web-operator",
        "web-service",
    );
    let is_probe = batch
        .get("is_bisect_probe")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let state_badge = if is_probe {
        "<span class=\"pill warn\">BISECTING</span>"
    } else {
        "<span class=\"pill ok\">IN-FLIGHT</span>"
    };
    let limit = crate::cockpit::core::constants::MAX_DISPLAYED_MERGE_QUEUE_PRS;
    for entry in entries {
        if *displayed >= limit {
            break;
        }
        *displayed += 1;
        let pr = entry
            .get("pr_number")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let author = entry
            .get("author")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        let skips = entry
            .get("fifo_skips")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let paths = super::staging::format_touched_paths_summary(
            entry
                .get("touched_paths")
                .and_then(serde_json::Value::as_array)
                .map(Vec::as_slice),
        );
        let dequeue_form = render_dequeue_form(&web_auth, ctx, pr);
        let stack_chip = format_pr_stack_chip(ctx.speculative, pr);
        rows_html.push_str(&format!(
            "<tr><td class=\"col-nowrap\">{state_badge}</td><td class=\"col-nowrap\">-</td><td class=\"col-nowrap\"><strong>#{pr}</strong>{stack_chip}</td><td>{}</td><td class=\"col-nowrap\">{skips}</td><td>{paths}</td><td><div class=\"actions\">{dequeue_form}</div></td></tr>",
            crate::cockpit::core::util::escape_html(author),
        ));
    }
    rows_html
}

fn render_queued_rows(
    displayed: &mut usize,
    queue: &[serde_json::Value],
    ctx: &TableCtx<'_>,
) -> String {
    let mut rows_html = String::new();
    let queue_len = queue.iter().fold(0_u64, |acc, _| acc.saturating_add(1));
    let limit = crate::cockpit::core::constants::MAX_DISPLAYED_MERGE_QUEUE_PRS;
    for item in queue {
        if *displayed >= limit {
            break;
        }
        *displayed += 1;
        rows_html.push_str(&render_queued_row(item, queue_len, ctx));
    }
    rows_html
}

fn render_queued_row(item: &serde_json::Value, queue_len: u64, ctx: &TableCtx<'_>) -> String {
    let web_auth = kiln_core::fleet::action_witnesses::CallerAuthContext::peer_operator(
        "web-operator",
        "web-service",
    );
    let pos = item
        .get("position")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let entry = item.get("entry").unwrap_or(item);
    let pr = entry
        .get("pr_number")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let author = entry
        .get("author")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let skips = entry
        .get("fifo_skips")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let paths = super::staging::format_touched_paths_summary(
        entry
            .get("touched_paths")
            .and_then(serde_json::Value::as_array)
            .map(Vec::as_slice),
    );
    let state_badge = if ctx.barrier_pr == Some(pr) && pr > 0 {
        "<span class=\"pill warn\">BARRIER</span>"
    } else {
        "<span class=\"pill\">QUEUED</span>"
    };
    let skips_html = if skips > 0 {
        format!("<span class=\"pill warn\">{skips}</span>")
    } else {
        "0".to_owned()
    };
    let current_pos = (pos > 0).then_some(pos);
    let move_top_form = render_move_top_form(&web_auth, ctx, pr, current_pos, queue_len);
    let dequeue_form = render_dequeue_form(&web_auth, ctx, pr);
    let stack_chip = format_pr_stack_chip(ctx.speculative, pr);
    format!(
        "<tr><td class=\"col-nowrap\">{state_badge}</td><td class=\"col-nowrap\">{pos}</td><td class=\"col-nowrap\"><strong>#{pr}</strong>{stack_chip}</td><td>{}</td><td class=\"col-nowrap\">{skips_html}</td><td>{paths}</td><td><div class=\"actions\">{move_top_form}{dequeue_form}</div></td></tr>",
        crate::cockpit::core::util::escape_html(author),
    )
}

fn format_pr_stack_chip(
    speculative: Option<&super::staging::SpeculativeTrainSummary>,
    pr: u64,
) -> String {
    let Some(slot) = speculative.and_then(|summary| summary.slot_for_pr(pr)) else {
        return String::new();
    };
    let short_id = super::staging::truncate_sha(slot.stack_identity.as_str());
    format!(
        " <span class=\"muted mono\">stack:{}</span>",
        crate::cockpit::core::util::escape_html(&short_id),
    )
}

fn render_move_top_form(
    web_auth: &kiln_core::fleet::action_witnesses::CallerAuthContext,
    ctx: &TableCtx<'_>,
    pr: u64,
    current_pos: Option<u64>,
    queue_len: u64,
) -> String {
    ctx.op_cap
        .and_then(|cap| {
            kiln_core::fleet::action_witnesses::prove_merge_train_reorder(
                web_auth,
                &kiln_core::fleet::action_witnesses::MergeTrainReorderInput {
                    actor: "web-operator",
                    pr_number: pr,
                    current_position: current_pos,
                    new_position: 1,
                    queue_len,
                },
            )
            .ok()
            .map(|w| {
                crate::cockpit::controls::tickets::render_merge_train_move_top_form(
                    cap,
                    &w,
                    ctx.hidden_modules_input,
                )
            })
        })
        .unwrap_or_default()
}

fn render_dequeue_form(
    web_auth: &kiln_core::fleet::action_witnesses::CallerAuthContext,
    ctx: &TableCtx<'_>,
    pr: u64,
) -> String {
    ctx.op_cap
        .and_then(|cap| {
            kiln_core::fleet::action_witnesses::prove_merge_train_dequeue(
                web_auth,
                "web-operator",
                pr,
            )
            .ok()
            .map(|w| {
                crate::cockpit::controls::tickets::render_merge_train_dequeue_form(
                    cap,
                    &w,
                    ctx.hidden_modules_input,
                )
            })
        })
        .unwrap_or_default()
}
