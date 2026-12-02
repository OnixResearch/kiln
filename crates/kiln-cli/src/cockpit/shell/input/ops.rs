//! Cairn, Merge Train, and Egglog operator action dispatch.

const OPERATOR_ACTOR: &str = "kiln-cockpit-tui";
const OPERATOR_ROLE: &str = "tui-operator";

pub(super) fn handle_action(
    state: &mut crate::cockpit::core::store::UiState,
    code: crossterm::event::KeyCode,
    context: &crate::runtime::ProcessContext,
) -> Option<super::LoopControl> {
    let crossterm::event::KeyCode::Char(ch) = code else {
        return None;
    };
    if state.view == crate::cockpit::core::args::Tab::Cairn && super::cairn::handle_key(state, ch) {
        return Some(super::LoopControl::Continue);
    }
    if state.view == crate::cockpit::core::args::Tab::Merge && dispatch_merge_char(state, ch) {
        return Some(super::LoopControl::Continue);
    }
    dispatch_egglog_char(state, ch, context)
}

fn operator_auth() -> kiln_core::fleet::action_witnesses::CallerAuthContext<'static> {
    kiln_core::fleet::action_witnesses::CallerAuthContext::peer_operator(
        OPERATOR_ACTOR,
        OPERATOR_ROLE,
    )
}

fn dispatch_merge_char(state: &mut crate::cockpit::core::store::UiState, ch: char) -> bool {
    match ch {
        'm' => request_merge_toggle(state),
        'F' => request_merge_flush(state),
        _ => return false,
    }
    true
}

fn dispatch_egglog_char(
    state: &mut crate::cockpit::core::store::UiState,
    ch: char,
    context: &crate::runtime::ProcessContext,
) -> Option<super::LoopControl> {
    match ch {
        'e' => {
            state.view = crate::cockpit::core::args::Tab::Egglog;
            state.egglog_summary = Some(crate::cockpit::core::egglog::local_self_check());
            state.notice = Some("Egglog self-check complete.".to_owned());
            Some(super::LoopControl::Continue)
        }
        'E' => {
            state.view = crate::cockpit::core::args::Tab::Egglog;
            let cwd = context
                .current_dir()
                .unwrap_or_else(|_| std::path::Path::new("."));
            state.egglog_summary = Some(crate::cockpit::core::egglog::repo_check(cwd));
            state.notice = Some("Repo Egglog check complete.".to_owned());
            Some(super::LoopControl::Continue)
        }
        _ => None,
    }
}

fn request_merge_toggle(state: &mut crate::cockpit::core::store::UiState) {
    let Some(queue) = &state.extras.merge_queue else {
        return;
    };
    let auth = operator_auth();
    let repo = queue.repository.clone();
    let staged = if queue.is_paused {
        kiln_core::fleet::action_witnesses::prove_merge_train_resume(
            &auth,
            OPERATOR_ACTOR,
            queue.is_paused,
        )
        .map(|witness| {
            (
                crate::cockpit::core::model::PendingConfirm::MergeTrainResume(witness),
                format!("Confirm RESUME merge train ({repo})? [y/n]"),
            )
        })
    } else {
        kiln_core::fleet::action_witnesses::prove_merge_train_pause(
            &auth,
            OPERATOR_ACTOR,
            queue.is_paused,
        )
        .map(|witness| {
            (
                crate::cockpit::core::model::PendingConfirm::MergeTrainPause(witness),
                format!("Confirm PAUSE merge train ({repo})? [y/n]"),
            )
        })
    };
    match staged {
        Ok((pending, notice)) => {
            state.pending = Some(pending);
            state.notice = Some(notice);
        }
        Err(block) => state.notice = Some(block.reason()),
    }
}

fn request_merge_flush(state: &mut crate::cockpit::core::store::UiState) {
    let Some(queue) = &state.extras.merge_queue else {
        return;
    };
    let queued_len = queue
        .entries
        .iter()
        .filter(|entry| entry.position.is_some())
        .fold(0_u64, |acc, _| acc.saturating_add(1));
    let has_target_base_sha = !queue.target_base_sha.trim().is_empty()
        && !queue.target_base_sha.eq_ignore_ascii_case("none");
    match kiln_core::fleet::action_witnesses::prove_merge_train_flush(
        &operator_auth(),
        &kiln_core::fleet::action_witnesses::MergeTrainFlushInput {
            paused: queue.is_paused,
            has_active_batch: queue.active_batch_summary.is_some(),
            has_bisect: queue.bisect_phase.is_some(),
            queued_len,
            has_target_base_sha,
        },
    ) {
        Ok(witness) => {
            let repo = queue.repository.clone();
            state.pending =
                Some(crate::cockpit::core::model::PendingConfirm::MergeTrainFlush(witness));
            state.notice = Some(format!("Confirm FLUSH merge train batch ({repo})? [y/n]"));
        }
        Err(block) => state.notice = Some(block.reason()),
    }
}
