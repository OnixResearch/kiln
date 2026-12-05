/// Render the Merge Queue cockpit panel (pure HTML, strict escaping, bounded
/// display limits, zero inline JS).
#[must_use]
pub fn render_merge_queue_section(merge_train_json: Option<&serde_json::Value>) -> String {
    let op_cap = kiln_core::fleet::action_witnesses::prove_operator_capability(true, true).ok();
    render_merge_queue_section_with_hidden(op_cap.as_ref(), merge_train_json, "")
}

pub(in crate::cockpit) fn render_merge_queue_section_with_hidden(
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    merge_train_json: Option<&serde_json::Value>,
    hidden_modules_input: &str,
) -> String {
    let Some(mt) = merge_train_json.and_then(serde_json::Value::as_object) else {
        return "<section class=\"card\"><div class=\"card-title\">MERGE QUEUE</div><div class=\"muted\">Merge train status unavailable.</div></section>".to_owned();
    };
    let active_batch = mt
        .get("active_batch")
        .and_then(serde_json::Value::as_object);
    let bisect = mt.get("bisect").and_then(serde_json::Value::as_object);
    let mut body = render_merge_header(op_cap, mt, active_batch, bisect, hidden_modules_input);
    let barrier_pr = mt
        .get("next_batch_preview")
        .and_then(|p| p.get("barrier_pr"))
        .and_then(serde_json::Value::as_u64);
    if let Some(preview) = mt
        .get("next_batch_preview")
        .and_then(serde_json::Value::as_object)
    {
        body.push_str(&super::staging::render_merge_queue_preview(preview));
    }
    let speculative = super::staging::project_speculative_train_summary(mt);
    if let Some(summary) = speculative.as_ref() {
        body.push_str(&super::staging::render_speculative_train_summary(summary));
    }
    body.push_str(&super::staging::render_merge_queue_metrics(mt));
    body.push_str(&super::items::render_merge_queue_table(
        op_cap,
        mt,
        active_batch,
        barrier_pr,
        speculative.as_ref(),
        hidden_modules_input,
    ));
    body.push_str(&super::feed::render_merge_queue_events(mt));
    format!("<section class=\"card\"><div class=\"card-title\">MERGE QUEUE</div>{body}</section>")
}

fn render_merge_header(
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    mt: &serde_json::Map<String, serde_json::Value>,
    active_batch: Option<&serde_json::Map<String, serde_json::Value>>,
    bisect: Option<&serde_json::Map<String, serde_json::Value>>,
    hidden_modules_input: &str,
) -> String {
    let repository = mt
        .get("repository")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("(unbound)");
    let target_branch = mt
        .get("target_branch")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("dev");
    let base_sha = mt
        .get("target_base_sha")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(super::staging::truncate_sha)
        .unwrap_or_else(|| "none".to_owned());
    let is_paused = mt
        .get("paused")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let status_badge = if is_paused {
        "<span class=\"pill warn\">PAUSED</span>"
    } else {
        "<span class=\"pill ok\">ACTIVE</span>"
    };
    let grouping_badge = format_grouping_badge(mt);
    let phase_badges = render_merge_phase_badges(active_batch, bisect);
    let paused_note = render_merge_paused_note(mt, is_paused);
    let controls_html = render_merge_controls(
        op_cap,
        mt,
        active_batch.is_some(),
        bisect.is_some(),
        hidden_modules_input,
    );
    format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><strong class=\"mono\">{} -&gt; {} @ {}</strong>{status_badge}{grouping_badge}{phase_badges}</div>{paused_note}</div><div class=\"actions\">{controls_html}</div></div>",
        crate::cockpit::core::util::escape_html(repository),
        crate::cockpit::core::util::escape_html(target_branch),
        crate::cockpit::core::util::escape_html(&base_sha),
    )
}

fn format_grouping_badge(mt: &serde_json::Map<String, serde_json::Value>) -> String {
    let grouping_mode = mt
        .get("policy")
        .and_then(|p| p.get("grouping_mode"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("strict_fifo");
    if grouping_mode.eq_ignore_ascii_case("conflict_aware") {
        "<span class=\"pill ok\">CONFLICT-AWARE</span>".to_owned()
    } else if grouping_mode.is_empty() || grouping_mode.eq_ignore_ascii_case("strict_fifo") {
        "<span class=\"pill\">STRICT FIFO</span>".to_owned()
    } else {
        format!(
            "<span class=\"pill\">{}</span>",
            crate::cockpit::core::util::escape_html(grouping_mode),
        )
    }
}

fn render_merge_phase_badges(
    active_batch: Option<&serde_json::Map<String, serde_json::Value>>,
    bisect: Option<&serde_json::Map<String, serde_json::Value>>,
) -> String {
    let mut phase_badges = String::new();
    if let Some(bisect_obj) = bisect {
        let phase_kind = bisect_obj
            .get("phase")
            .and_then(|p| p.get("kind"))
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("bisecting");
        phase_badges.push_str(&format!(
            " <span class=\"pill danger\">BISECT: {}</span>",
            crate::cockpit::core::util::escape_html(phase_kind),
        ));
    }
    if let Some(batch_obj) = active_batch {
        let batch_id = batch_obj
            .get("batch_id")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("active");
        let batch_count = batch_obj
            .get("entries")
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len);
        let is_probe = batch_obj
            .get("is_bisect_probe")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let (cls, label) = if is_probe {
            ("pill warn", "PROBE BATCH")
        } else {
            ("pill ok", "ACTIVE BATCH")
        };
        phase_badges.push_str(&format!(
            " <span class=\"{cls}\">{label} {} ({batch_count} PRs)</span>",
            crate::cockpit::core::util::escape_html(batch_id),
        ));
    } else if bisect.is_none() {
        phase_badges.push_str(" <span class=\"pill\">IDLE</span>");
    }
    phase_badges
}

fn render_merge_paused_note(
    mt: &serde_json::Map<String, serde_json::Value>,
    is_paused: bool,
) -> String {
    if !is_paused {
        return String::new();
    }
    let paused_by = mt
        .get("paused_by")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let paused_reason = mt
        .get("paused_reason")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty());
    match (paused_by, paused_reason) {
        (Some(by), Some(reason)) => format!(
            "<div class=\"muted mono\">paused by {} · {}</div>",
            crate::cockpit::core::util::escape_html(by),
            crate::cockpit::core::util::escape_html(reason),
        ),
        (Some(by), None) => format!(
            "<div class=\"muted mono\">paused by {}</div>",
            crate::cockpit::core::util::escape_html(by),
        ),
        (None, Some(reason)) => format!(
            "<div class=\"muted mono\">paused: {}</div>",
            crate::cockpit::core::util::escape_html(reason),
        ),
        (None, None) => String::new(),
    }
}

fn render_merge_controls(
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    mt: &serde_json::Map<String, serde_json::Value>,
    has_active_batch: bool,
    has_bisect: bool,
    hidden_modules_input: &str,
) -> String {
    let Some(cap) = op_cap else {
        return String::new();
    };
    let web_auth = kiln_core::fleet::action_witnesses::CallerAuthContext::peer_operator(
        "web-operator",
        "web-service",
    );
    let is_paused = mt
        .get("paused")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let has_target_base_sha = mt
        .get("target_base_sha")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let queued_len = mt
        .get("queue")
        .and_then(serde_json::Value::as_array)
        .map_or(0_u64, |items| {
            items.iter().fold(0_u64, |acc, _| acc.saturating_add(1))
        });
    let pause_resume_form =
        render_merge_pause_resume(cap, &web_auth, is_paused, hidden_modules_input);
    let flush_form = match kiln_core::fleet::action_witnesses::prove_merge_train_flush(
        &web_auth,
        &kiln_core::fleet::action_witnesses::MergeTrainFlushInput {
            paused: is_paused,
            has_active_batch,
            has_bisect,
            queued_len,
            has_target_base_sha,
        },
    ) {
        Ok(w) => crate::cockpit::controls::tickets::render_merge_train_flush_form(
            cap,
            &w,
            hidden_modules_input,
        ),
        Err(kiln_core::fleet::action_witnesses::ActionBlock::MergeTrainEmpty) => String::new(),
        Err(block) => crate::cockpit::controls::buttons::render_action_block_badge(&block),
    };
    format!("{pause_resume_form}{flush_form}")
}

fn render_merge_pause_resume(
    cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    web_auth: &kiln_core::fleet::action_witnesses::CallerAuthContext,
    is_paused: bool,
    hidden_modules_input: &str,
) -> String {
    if is_paused {
        match kiln_core::fleet::action_witnesses::prove_merge_train_resume(
            web_auth,
            "web-operator",
            is_paused,
        ) {
            Ok(w) => crate::cockpit::controls::tickets::render_merge_train_resume_form(
                cap,
                &w,
                hidden_modules_input,
            ),
            Err(block) => crate::cockpit::controls::buttons::render_action_block_badge(&block),
        }
    } else {
        match kiln_core::fleet::action_witnesses::prove_merge_train_pause(
            web_auth,
            "web-operator",
            is_paused,
        ) {
            Ok(w) => crate::cockpit::controls::tickets::render_merge_train_pause_form(
                cap,
                &w,
                hidden_modules_input,
            ),
            Err(block) => crate::cockpit::controls::buttons::render_action_block_badge(&block),
        }
    }
}
