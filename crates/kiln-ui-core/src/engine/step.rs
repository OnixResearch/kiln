//! Pure Elm runtime reducer producing typed [`super::UiEffect`] plans.

/// Pure Elm reducer `(state, action, now_ms) -> Vec<UiEffect>` that appends a deterministic
/// [`super::UiReplayEntry`] to `state.replay_log`.
pub fn reduce_with_effects(
    state: &mut super::RuntimeState,
    action: super::RuntimeAction,
    now_ms: u64,
) -> alloc::vec::Vec<super::UiEffect> {
    let action_digest = super::fnv::digest_action(&action, now_ms);
    let effects = dispatch_action(state, action, now_ms);

    let seq = state.next_seq;
    state.next_seq = state.next_seq.saturating_add(1);
    let state_digest = state.state_digest();
    state.replay_log.record(super::UiReplayEntry {
        seq,
        now_ms,
        action_digest,
        state_digest,
        resulting_effects: effects.clone(),
    });
    effects
}

fn dispatch_action(
    state: &mut super::RuntimeState,
    action: super::RuntimeAction,
    now_ms: u64,
) -> alloc::vec::Vec<super::UiEffect> {
    match action {
        super::RuntimeAction::Workspace(event) => state.workspace.reduce(event, now_ms),
        super::RuntimeAction::Bootstrap => {
            state.watch_active = false;
            state.resync_pending = false;
            alloc::vec![
                super::UiEffect::FetchSnapshot,
                super::UiEffect::FetchTokens,
                super::UiEffect::FetchApprovals,
            ]
        }
        super::RuntimeAction::SnapshotHydrated {
            head_rv,
            observed_at_ms,
        } => handle_snapshot_hydrated(state, head_rv, observed_at_ms, now_ms),
        super::RuntimeAction::WatchBatchReceived(batch) => handle_watch_batch(state, batch, now_ms),
        super::RuntimeAction::RefreshReconcilePlan => {
            alloc::vec![super::UiEffect::RequestReconcilePlan]
        }
        super::RuntimeAction::RefreshTokens => alloc::vec![super::UiEffect::FetchTokens],
        super::RuntimeAction::RefreshApprovals => alloc::vec![super::UiEffect::FetchApprovals],
        super::RuntimeAction::PlanRemediation {
            repository,
            branch,
            revision,
            candidate_id,
        } => handle_plan_remediation(repository, branch, revision, candidate_id),
        super::RuntimeAction::ControlPlaneUpdated(projection) => {
            state.control_plane = projection;
            alloc::vec::Vec::new()
        }
        super::RuntimeAction::FocusPanel(panel) => {
            state.focused_panel = panel;
            alloc::vec::Vec::new()
        }
    }
}

fn handle_snapshot_hydrated(
    state: &mut super::RuntimeState,
    head_rv: u64,
    observed_at_ms: u64,
    now_ms: u64,
) -> alloc::vec::Vec<super::UiEffect> {
    state.last_rv = head_rv;
    state.watch_active = true;
    state.resync_pending = false;
    state.workspace.reduce(
        crate::desk::UiEvent::SseStatusChanged { connected: true },
        now_ms,
    );
    let active = state.workspace.active_buffer();
    state.workspace.reduce(
        crate::desk::UiEvent::BufferObserved {
            uri: active,
            observed_at_ms,
        },
        now_ms,
    );
    alloc::vec![super::UiEffect::StartWatch { since_rv: head_rv }]
}

fn trigger_watch_resync(
    state: &mut super::RuntimeState,
    now_ms: u64,
    message: alloc::string::String,
) -> alloc::vec::Vec<super::UiEffect> {
    state.watch_active = false;
    state.resync_pending = true;
    state.workspace.reduce(
        crate::desk::UiEvent::SseStatusChanged { connected: false },
        now_ms,
    );
    alloc::vec![
        super::UiEffect::ResyncFullSnapshot,
        super::UiEffect::EmitNotice {
            severity: super::NoticeSeverity::Warning,
            message: truncate_notice(&message),
        },
    ]
}

fn handle_watch_batch(
    state: &mut super::RuntimeState,
    batch: crate::radar::WatchBatch,
    now_ms: u64,
) -> alloc::vec::Vec<super::UiEffect> {
    if batch.resync_required {
        let msg = alloc::format!("watch resync required at rv {}", batch.head_rv);
        return trigger_watch_resync(state, now_ms, msg);
    }
    if batch.head_rv < state.last_rv {
        let msg = alloc::format!(
            "watch rv regressed from {} to {}; resyncing",
            state.last_rv,
            batch.head_rv
        );
        return trigger_watch_resync(state, now_ms, msg);
    }

    state.last_rv = batch.head_rv;
    state.watch_active = true;
    state.resync_pending = false;
    state.workspace.reduce(
        crate::desk::UiEvent::SseStatusChanged { connected: true },
        now_ms,
    );
    let mut out = alloc::vec::Vec::new();
    let mut should_refresh_tokens = false;
    let mut should_refresh_approvals = false;
    for ev in &batch.events {
        if ev.resource == "tokens" || ev.resource == "api_token" {
            should_refresh_tokens = true;
        }
        if ev.resource == "approvals" || ev.resource == "pr_approval" {
            should_refresh_approvals = true;
        }
    }
    if should_refresh_tokens {
        out.push(super::UiEffect::FetchTokens);
    }
    if should_refresh_approvals {
        out.push(super::UiEffect::FetchApprovals);
    }
    out.push(super::UiEffect::StartWatch {
        since_rv: state.last_rv,
    });
    out
}

fn handle_plan_remediation(
    repository: alloc::string::String,
    branch: alloc::string::String,
    revision: alloc::string::String,
    candidate_id: alloc::string::String,
) -> alloc::vec::Vec<super::UiEffect> {
    if !valid_remediation_field(&repository)
        || !valid_remediation_field(&branch)
        || !valid_remediation_field(&revision)
        || !valid_remediation_field(&candidate_id)
    {
        return alloc::vec![super::UiEffect::EmitNotice {
            severity: super::NoticeSeverity::Error,
            message: alloc::string::String::from(
                "remediation request rejected: fields must be bounded single-line text",
            ),
        }];
    }
    alloc::vec![super::UiEffect::RequestRemediationPlan {
        repository,
        branch,
        revision,
        candidate_id,
    }]
}

fn valid_remediation_field(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= super::MAX_REMEDIATION_FIELD_BYTES
        && value
            .bytes()
            .all(|byte| !byte.is_ascii_control() && byte != 0x7f)
}

fn truncate_notice(raw: &str) -> alloc::string::String {
    if raw.len() <= super::MAX_NOTICE_MESSAGE_BYTES {
        return alloc::string::String::from(raw);
    }
    let mut out = alloc::string::String::new();
    for ch in raw.chars() {
        if out.len().saturating_add(ch.len_utf8()) > super::MAX_NOTICE_MESSAGE_BYTES {
            break;
        }
        out.push(ch);
    }
    out
}
