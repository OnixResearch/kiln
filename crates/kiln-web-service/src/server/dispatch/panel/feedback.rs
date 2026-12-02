const MAX_COCKPIT_NOTICES: usize = 64;
const MAX_SLURM_NOTICE_NODES: usize = 4;

pub(crate) fn fleet_reply_error_detail(body: &[u8]) -> Option<String> {
    let val = serde_json::from_slice::<serde_json::Value>(body).ok()?;
    let msg = val
        .get("error")
        .or_else(|| val.get("message"))
        .and_then(serde_json::Value::as_str)?
        .trim();
    if msg.is_empty() {
        return None;
    }
    let bounded: String = msg
        .chars()
        .filter(|ch| !ch.is_control())
        .take(160)
        .collect();
    (!bounded.is_empty()).then_some(bounded)
}

pub(crate) fn format_cairn_sync_notice(reply: &crate::fleet::Reply) -> String {
    if (200..300).contains(&reply.status) {
        return match serde_json::from_slice::<
            kiln_core::fleet::wire_types::ProjectsSyncCairnsResponse,
        >(&reply.body)
        {
            Ok(resp) => format!(
                "Cairn sync complete: {} imported, {} skipped, {} failed across {} project(s)",
                resp.total_imported,
                resp.total_skipped,
                resp.total_failed,
                resp.summaries.len(),
            ),
            Err(_) => "Cairn sync complete".to_owned(),
        };
    }
    match fleet_reply_error_detail(&reply.body) {
        Some(detail) => format!(
            "Fleet coordinator rejected Cairn sync (HTTP {}): {detail}",
            reply.status
        ),
        None => format!(
            "Fleet coordinator rejected Cairn sync (HTTP {})",
            reply.status
        ),
    }
}

fn notice_store() -> &'static std::sync::Mutex<std::collections::VecDeque<(String, String)>> {
    static STORE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::VecDeque<(String, String)>>,
    > = std::sync::OnceLock::new();
    STORE.get_or_init(|| {
        std::sync::Mutex::new(std::collections::VecDeque::with_capacity(
            MAX_COCKPIT_NOTICES,
        ))
    })
}

pub(crate) fn store_cockpit_notice(notice: String) -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.cockpit.notice.v1\0");
    hasher.update(&seq.to_be_bytes());
    hasher.update(notice.as_bytes());
    let hex = hasher.finalize().to_hex();
    let token = hex
        .as_str()
        .get(..16)
        .unwrap_or("0000000000000000")
        .to_owned();
    if let Ok(mut store) = notice_store().lock() {
        while store.len() >= MAX_COCKPIT_NOTICES {
            store.pop_front();
        }
        store.push_back((token.clone(), notice));
    }
    token
}

pub(crate) fn lookup_cockpit_notice(token: &str) -> Option<String> {
    let store = notice_store().lock().ok()?;
    store
        .iter()
        .rev()
        .find(|(key, _)| key == token)
        .map(|(_, value)| value.clone())
}

fn format_active_slurm_nodes(
    resp: &kiln_core::fleet::wire_types::SlurmCairnDagLaunchResponse,
) -> (usize, String) {
    let active_nodes: Vec<String> = resp
        .nodes
        .iter()
        .filter(|n| n.skipped_reason.is_none())
        .map(|n| match (&n.slurm_job_id, &n.dependency_expr) {
            (Some(jid), Some(dep)) => format!("{} (#{jid}, {dep})", n.change_id),
            (Some(jid), None) => format!("{} (#{jid})", n.change_id),
            (None, Some(dep)) => format!("{} ({dep})", n.change_id),
            (None, None) => n.change_id.clone(),
        })
        .collect();
    if active_nodes.is_empty() {
        return (0, String::new());
    }
    let preview: Vec<&str> = active_nodes
        .iter()
        .take(MAX_SLURM_NOTICE_NODES)
        .map(String::as_str)
        .collect();
    let extra = active_nodes.len().saturating_sub(preview.len());
    let suffix = if extra > 0 {
        format!(" — {}, +{extra} more", preview.join(", "))
    } else {
        format!(" — {}", preview.join(", "))
    };
    (active_nodes.len(), suffix)
}

pub(crate) fn format_slurm_cairn_dag_notice(reply: &crate::fleet::Reply) -> String {
    if (200..300).contains(&reply.status) {
        let Ok(resp) = serde_json::from_slice::<
            kiln_core::fleet::wire_types::SlurmCairnDagLaunchResponse,
        >(&reply.body) else {
            return "Slurm Cairn DAG launch accepted".to_owned();
        };
        let part_note = if resp.partition.trim().is_empty() {
            String::new()
        } else {
            format!(", partition={}", resp.partition)
        };
        let (active_count, nodes_suffix) = format_active_slurm_nodes(&resp);
        if resp.dry_run {
            let planned = active_count.max(resp.submitted_count);
            return format!(
                "Slurm Cairn DAG (dry_run) wave {}: {} planned, {} skipped ({}, agent={}{part_note}){nodes_suffix}",
                resp.wave_id, planned, resp.skipped_count, resp.repository, resp.agent_kind,
            );
        }
        return format!(
            "Slurm Cairn DAG wave {}: {} submitted, {} skipped ({}, agent={}{part_note}){nodes_suffix}",
            resp.wave_id,
            resp.submitted_count,
            resp.skipped_count,
            resp.repository,
            resp.agent_kind,
        );
    }
    match fleet_reply_error_detail(&reply.body) {
        Some(detail) => format!(
            "Fleet coordinator rejected Slurm Cairn DAG launch (HTTP {}): {detail}",
            reply.status
        ),
        None => format!(
            "Fleet coordinator rejected Slurm Cairn DAG launch (HTTP {})",
            reply.status
        ),
    }
}

pub(crate) fn cockpit_notice_redirect(
    modules: &crate::cockpit::CockpitModules,
    notice: String,
) -> crate::engine::ApiResponse {
    let token = store_cockpit_notice(notice);
    crate::cockpit::redirect_to_cockpit_with_modules_and_notice(modules, Some(&token))
}

pub(crate) fn cockpit_fleet_rejection_redirect(
    modules: &crate::cockpit::CockpitModules,
    action_label: &str,
    reply: Option<Result<crate::fleet::Reply, ()>>,
) -> crate::engine::ApiResponse {
    let notice = match reply {
        Some(Ok(reply)) => match fleet_reply_error_detail(&reply.body) {
            Some(detail) => format!(
                "Fleet coordinator rejected {action_label} (HTTP {}): {detail}",
                reply.status
            ),
            None => format!(
                "Fleet coordinator rejected {action_label} (HTTP {})",
                reply.status
            ),
        },
        _ => format!("Fleet coordinator unavailable for {action_label}"),
    };
    cockpit_notice_redirect(modules, notice)
}
