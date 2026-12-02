//! Cairn view submode, Slurm DAG staging, and project sync actions.

const OPERATOR_ACTOR: &str = "kiln-cockpit-tui";
const OPERATOR_ROLE: &str = "tui-operator";

pub(super) fn handle_key(state: &mut crate::cockpit::core::store::UiState, ch: char) -> bool {
    match ch {
        'v' => toggle_submode(state),
        'a' => cycle_agent(state),
        't' => cycle_partition(state),
        'S' => request_sync(state),
        'D' => request_dag(state, true),
        'L' => request_dag(state, false),
        _ => return false,
    }
    true
}

fn operator_auth() -> kiln_core::fleet::action_witnesses::CallerAuthContext<'static> {
    kiln_core::fleet::action_witnesses::CallerAuthContext::peer_operator(
        OPERATOR_ACTOR,
        OPERATOR_ROLE,
    )
}

fn toggle_submode(state: &mut crate::cockpit::core::store::UiState) {
    let (next_mode, label) = match state.cairn_submode {
        crate::cockpit::core::model::CairnSubMode::Projects => (
            crate::cockpit::core::model::CairnSubMode::Changes,
            "Cairn view: All Open Changes",
        ),
        crate::cockpit::core::model::CairnSubMode::Changes => (
            crate::cockpit::core::model::CairnSubMode::Projects,
            "Cairn view: Enrolled Projects",
        ),
    };
    state.cairn_submode = next_mode;
    state.set_selected(0);
    state.clamp_selection();
    state.notice = Some(label.to_owned());
}

fn cycle_agent(state: &mut crate::cockpit::core::store::UiState) {
    state.cairn_agent_idx = state
        .cairn_agent_idx
        .saturating_add(1)
        .checked_rem(crate::cockpit::core::store::AGENT_KINDS.len())
        .unwrap_or(0);
    state.notice = Some(format!(
        "Cairn Slurm DAG agent set to: {}",
        state.cairn_agent_kind()
    ));
}

fn cycle_partition(state: &mut crate::cockpit::core::store::UiState) {
    let count = state
        .extras
        .slurm
        .as_ref()
        .map_or(0, |status| status.allowed_partitions.len());
    if count == 0 {
        state.notice = Some("No Slurm partitions reported.".to_owned());
        return;
    }
    let cycle_len = count.saturating_add(1);
    state.cairn_partition_idx = state
        .cairn_partition_idx
        .saturating_add(1)
        .checked_rem(cycle_len)
        .unwrap_or(0);
    let label = state
        .cairn_partition()
        .unwrap_or_else(|| "default".to_owned());
    state.notice = Some(format!("Cairn Slurm partition set to: {label}"));
}

fn request_sync(state: &mut crate::cockpit::core::store::UiState) {
    match kiln_core::fleet::action_witnesses::prove_projects_sync_cairns(
        &operator_auth(),
        state.extras.cairn_projects.len(),
        None,
    ) {
        Ok(witness) => {
            state.pending = Some(crate::cockpit::core::model::PendingConfirm::CairnSyncAll(
                witness,
            ));
            state.notice = Some("Confirm SYNC all enrolled Cairn projects? [y/n]".to_owned());
        }
        Err(block) => state.notice = Some(block.reason()),
    }
}

fn build_slurm_readiness(
    status: &crate::cockpit::core::model::SlurmStatusRow,
) -> kiln_core::fleet::action_witnesses::SlurmReadiness {
    let default_partition = if !status.default_partition.trim().is_empty() {
        status.default_partition.clone()
    } else {
        status
            .allowed_partitions
            .first()
            .cloned()
            .unwrap_or_else(String::new)
    };
    let active_jobs = match usize::try_from(status.active_jobs) {
        Ok(narrow) => narrow,
        Err(_) => usize::MAX,
    };
    let max_in_flight = match usize::try_from(status.max_in_flight) {
        Ok(narrow) => narrow,
        Err(_) => usize::MAX,
    };
    kiln_core::fleet::action_witnesses::SlurmReadiness {
        configured: status.is_configured,
        enabled: status.is_enabled,
        active_jobs,
        max_in_flight,
        default_partition,
        allowed_partitions: status.allowed_partitions.clone(),
        max_cpus: 0,
        max_gpus: 0,
        max_memory_mb: 0,
        max_time_limit_minutes: 0,
    }
}

fn selected_dag_target(
    state: &crate::cockpit::core::store::UiState,
) -> Option<(String, Option<String>)> {
    match state.cairn_submode {
        crate::cockpit::core::model::CairnSubMode::Projects => state
            .filtered_cairn_projects()
            .get(state.selected())
            .map(|project| (project.repository.clone(), None)),
        crate::cockpit::core::model::CairnSubMode::Changes => state
            .filtered_cairn_changes()
            .get(state.selected())
            .map(|change| (change.repository.clone(), Some(change.change_id.clone()))),
    }
}

fn request_dag(state: &mut crate::cockpit::core::store::UiState, is_dry_run: bool) {
    let Some((repository, root_change_id)) = selected_dag_target(state) else {
        return;
    };
    let has_project_checkout = state
        .extras
        .cairn_projects
        .iter()
        .find(|project| project.repository.eq_ignore_ascii_case(&repository))
        .is_some_and(|project| {
            project
                .checkout
                .as_deref()
                .is_some_and(|path| !path.trim().is_empty())
        });
    let candidates: Vec<kiln_core::fleet::cairn_dag::CairnLaunchCandidate<'_>> = state
        .extras
        .cairn_changes
        .iter()
        .map(|change| kiln_core::fleet::cairn_dag::CairnLaunchCandidate {
            repository: change.repository.as_str(),
            change_id: change.change_id.as_str(),
            archived: false,
            task_done: u32::try_from(change.task_done).map_or(u32::MAX, |n| n),
            task_total: u32::try_from(change.task_total).map_or(u32::MAX, |n| n),
            depends_on: change.depends_on.as_slice(),
        })
        .collect();
    let slurm_readiness = state.extras.slurm.as_ref().map(build_slurm_readiness);
    let agent_kind = state.cairn_agent_kind();
    let partition = state.cairn_partition();
    let dag_input = kiln_core::fleet::action_witnesses::SlurmCairnDagInput {
        candidates: &candidates,
        repository: repository.as_str(),
        root_change_id: root_change_id.as_deref(),
        project_has_checkout: has_project_checkout,
        agent_kind: Some(agent_kind),
        partition: partition.as_deref(),
        cpus: None,
        memory_mb: None,
        time_limit_minutes: None,
        slurm: slurm_readiness.as_ref(),
    };
    let part_txt = partition.as_deref().unwrap_or("default");
    let scope_txt = match &root_change_id {
        Some(cid) => format!("{repository} ({cid})"),
        None => repository.clone(),
    };
    let meta = format!("{scope_txt} [agent={agent_kind} part={part_txt}]");
    let (pending, notice) = prove_dag_witness(&dag_input, is_dry_run, &meta);
    if let Some(item) = pending {
        state.pending = Some(item);
    }
    state.notice = Some(notice);
}

fn prove_dag_witness(
    dag_input: &kiln_core::fleet::action_witnesses::SlurmCairnDagInput<'_>,
    is_dry_run: bool,
    meta: &str,
) -> (Option<crate::cockpit::core::model::PendingConfirm>, String) {
    let auth = operator_auth();
    if is_dry_run {
        return match kiln_core::fleet::action_witnesses::prove_slurm_cairn_dag_plan(
            &auth, dag_input,
        ) {
            Ok(witness) => (
                Some(crate::cockpit::core::model::PendingConfirm::SlurmCairnDagPlan(witness)),
                format!("Confirm DRY-RUN Slurm Cairn DAG for {meta}? [y/n]"),
            ),
            Err(block) => (None, block.reason()),
        };
    }
    match kiln_core::fleet::action_witnesses::prove_slurm_cairn_dag_launch(&auth, dag_input) {
        Ok(witness) => (
            Some(crate::cockpit::core::model::PendingConfirm::SlurmCairnDagLaunch(witness)),
            format!("Confirm LAUNCH Slurm Cairn DAG for {meta}? [y/n]"),
        ),
        Err(block) => (None, block.reason()),
    }
}
