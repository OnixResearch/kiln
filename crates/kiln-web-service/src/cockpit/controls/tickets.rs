pub(in crate::cockpit) fn render_merge_train_pause_form(
    _cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    _witness: &kiln_core::fleet::action_witnesses::VerifiedMergeTrainPause,
    hidden_modules_input: &str,
) -> String {
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    format!(
        "<form method=\"post\" action=\"{action_route}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"merge_train_pause\">{hidden_modules_input}<input type=\"text\" name=\"reason\" placeholder=\"pause reason\" class=\"field\"><button class=\"btn\" type=\"submit\">Pause Queue</button></form>"
    )
}

pub(in crate::cockpit) fn render_merge_train_resume_form(
    _cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    _witness: &kiln_core::fleet::action_witnesses::VerifiedMergeTrainResume,
    hidden_modules_input: &str,
) -> String {
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    format!(
        "<form method=\"post\" action=\"{action_route}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"merge_train_resume\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">Resume Queue</button></form>"
    )
}

pub(in crate::cockpit) fn render_merge_train_flush_form(
    _cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    _witness: &kiln_core::fleet::action_witnesses::VerifiedMergeTrainFlush,
    hidden_modules_input: &str,
) -> String {
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    format!(
        "<form method=\"post\" action=\"{action_route}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"merge_train_flush\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">Flush Batch</button></form>"
    )
}

pub(in crate::cockpit) fn render_merge_train_move_top_form(
    _cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    witness: &kiln_core::fleet::action_witnesses::VerifiedMergeTrainReorder,
    hidden_modules_input: &str,
) -> String {
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    let pr = witness.as_inner().pr_number;
    format!(
        "<form method=\"post\" action=\"{action_route}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"merge_train_move_top\"><input type=\"hidden\" name=\"pr_number\" value=\"{pr}\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">Move Top</button></form>"
    )
}

pub(in crate::cockpit) fn render_merge_train_dequeue_form(
    _cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    witness: &kiln_core::fleet::action_witnesses::VerifiedMergeTrainDequeue,
    hidden_modules_input: &str,
) -> String {
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    let pr = witness.as_inner().pr_number;
    format!(
        "<form method=\"post\" action=\"{action_route}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"merge_train_dequeue\"><input type=\"hidden\" name=\"pr_number\" value=\"{pr}\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">Dequeue</button></form>"
    )
}

pub(in crate::cockpit) fn render_finalizer_force_clear_form(
    _cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    witness: &kiln_core::fleet::action_witnesses::VerifiedFinalizerForceClear,
    raw_key: &str,
    hidden_modules_input: &str,
) -> String {
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    let escaped_attempt = crate::cockpit::core::util::escape_html(&witness.as_inner().attempt_id);
    let ek = crate::cockpit::core::util::escape_html(raw_key);
    format!(
        "<form method=\"post\" action=\"{action_route}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"finalizer_force_clear\"><input type=\"hidden\" name=\"attempt\" value=\"{escaped_attempt}\"><input type=\"hidden\" name=\"key\" value=\"{ek}\">{hidden_modules_input}<input type=\"text\" name=\"reason\" placeholder=\"operator reason\" class=\"field\" required><button class=\"btn\" type=\"submit\">Force Clear {ek}</button></form>"
    )
}

pub(in crate::cockpit) fn render_claim_renew_form(
    _cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    witness: &kiln_core::fleet::action_witnesses::VerifiedClaimRenew,
    hidden_modules_input: &str,
) -> String {
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    let inner = witness.as_inner();
    let eid = crate::cockpit::core::util::escape_html(inner.identity.as_str());
    let fence = inner.fence;
    format!(
        "<form method=\"post\" action=\"{action_route}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"claim_renew\"><input type=\"hidden\" name=\"identity\" value=\"{eid}\"><input type=\"hidden\" name=\"fence\" value=\"{fence}\">{hidden_modules_input}<button class=\"btn btn-sm\" type=\"submit\">Renew +30m</button></form>"
    )
}

pub(in crate::cockpit) fn render_claim_release_form(
    _cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    witness: &kiln_core::fleet::action_witnesses::VerifiedClaimRelease,
    hidden_modules_input: &str,
) -> String {
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    let inner = witness.as_inner();
    let eid = crate::cockpit::core::util::escape_html(inner.identity.as_str());
    let fence = inner.fence;
    format!(
        "<form method=\"post\" action=\"{action_route}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"claim_release\"><input type=\"hidden\" name=\"identity\" value=\"{eid}\"><input type=\"hidden\" name=\"fence\" value=\"{fence}\">{hidden_modules_input}<button class=\"btn btn-sm\" type=\"submit\">Release</button></form>"
    )
}

pub(in crate::cockpit) fn render_egglog_verify_form(
    _cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    payload_value: &str,
    hidden_modules_input: &str,
) -> String {
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    let max_bytes = crate::egglog_verify::MAX_BODY_BYTES;
    format!(
        "<form method=\"post\" action=\"{action_route}\" class=\"proof-form\"><input type=\"hidden\" name=\"action\" value=\"egglog_verify\">{hidden_modules_input}<textarea class=\"proof-in\" name=\"payload\" maxlength=\"{max_bytes}\">{}</textarea><div><button class=\"btn\" type=\"submit\">Run Formal Proof</button></div></form>",
        crate::cockpit::core::util::escape_html(payload_value),
    )
}
