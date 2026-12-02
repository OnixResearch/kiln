pub(in crate::cockpit) fn render_action_block_badge(
    block: &kiln_core::fleet::action_witnesses::ActionBlock,
) -> String {
    let cls = match block {
        kiln_core::fleet::action_witnesses::ActionBlock::CairnDag(
            kiln_core::fleet::cairn_dag::CairnDagLaunchability::AllTasksCompleted { .. },
        )
        | kiln_core::fleet::action_witnesses::ActionBlock::CairnTasksAlreadyCompleted => "pill ok",
        kiln_core::fleet::action_witnesses::ActionBlock::MachineDegradedCannotResume
        | kiln_core::fleet::action_witnesses::ActionBlock::CairnDag(
            kiln_core::fleet::cairn_dag::CairnDagLaunchability::DependencyCycle,
        )
        | kiln_core::fleet::action_witnesses::ActionBlock::CairnDependencyCycle => "pill danger",
        _ => "pill warn",
    };
    format!(
        "<span class=\"{cls}\" title=\"{}\">{}</span>",
        crate::cockpit::core::util::escape_html(&block.reason()),
        crate::cockpit::core::util::escape_html(block.badge_label()),
    )
}

pub(in crate::cockpit) fn render_dispatch_toggle_form(
    _cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    witness: &kiln_core::fleet::action_witnesses::VerifiedDispatchToggle,
    hidden_modules_input: &str,
) -> String {
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    let (action, label) = if witness.as_inner().pause {
        ("dispatch_pause", "Pause Dispatch")
    } else {
        ("dispatch_resume", "Resume Dispatch")
    };
    format!(
        "<form method=\"post\" action=\"{action_route}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"{action}\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">{label}</button></form>"
    )
}

pub(in crate::cockpit) fn render_machine_pause_form(
    _cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    witness: &kiln_core::fleet::action_witnesses::VerifiedMachinePause,
    hidden_modules_input: &str,
) -> String {
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    let escaped_name = crate::cockpit::core::util::escape_html(witness.as_inner().machine.as_str());
    format!(
        "<form method=\"post\" action=\"{action_route}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"pause\"><input type=\"hidden\" name=\"machine\" value=\"{escaped_name}\"><input type=\"hidden\" name=\"pause\" value=\"true\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">Pause</button></form>"
    )
}

pub(in crate::cockpit) fn render_machine_resume_form(
    _cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    witness: &kiln_core::fleet::action_witnesses::VerifiedMachineResume,
    hidden_modules_input: &str,
) -> String {
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    let escaped_name = crate::cockpit::core::util::escape_html(witness.as_inner().machine.as_str());
    format!(
        "<form method=\"post\" action=\"{action_route}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"pause\"><input type=\"hidden\" name=\"machine\" value=\"{escaped_name}\"><input type=\"hidden\" name=\"pause\" value=\"false\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">Resume</button></form>"
    )
}

pub(in crate::cockpit) fn render_machine_drain_form(
    _cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    witness: &kiln_core::fleet::action_witnesses::VerifiedMachineDrain,
    hidden_modules_input: &str,
) -> String {
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    let inner = witness.as_inner();
    let escaped_name = crate::cockpit::core::util::escape_html(inner.machine.as_str());
    let next_drain = if inner.draining { "true" } else { "false" };
    let drain_label = if inner.draining { "Drain" } else { "Undrain" };
    format!(
        "<form method=\"post\" action=\"{action_route}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"drain\"><input type=\"hidden\" name=\"machine\" value=\"{escaped_name}\"><input type=\"hidden\" name=\"draining\" value=\"{next_drain}\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">{drain_label}</button></form>"
    )
}

pub(in crate::cockpit) fn render_cairn_sync_all_form(
    _cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    _witness: &kiln_core::fleet::action_witnesses::VerifiedProjectsSyncCairns,
    hidden_modules_input: &str,
) -> String {
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    format!(
        "<form method=\"post\" action=\"{action_route}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"cairn_sync_all\">{hidden_modules_input}<button class=\"btn\" type=\"submit\">Sync All Enrolled Cairns</button></form>"
    )
}

pub(in crate::cockpit) fn render_slurm_cairn_dag_form(
    _cap: &kiln_core::fleet::action_witnesses::VerifiedOperatorCapability,
    witness: &kiln_core::fleet::action_witnesses::VerifiedSlurmCairnDagLaunch,
    partition_select: &str,
    hidden_modules_input: &str,
    is_compact: bool,
) -> String {
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    let inner = witness.as_inner();
    let escaped_repo = crate::cockpit::core::util::escape_html(inner.repository.as_str());
    if let Some(root) = &inner.root_change_id {
        let escaped_cid = crate::cockpit::core::util::escape_html(root.as_str());
        let (btn_cls, dry_label, btn_label) = if is_compact {
            ("btn btn-sm", "dry", "Launch")
        } else {
            ("btn", "dry_run", "Launch Slurm DAG")
        };
        format!(
            "<form method=\"post\" action=\"{action_route}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"slurm_launch_cairn_dag\"><input type=\"hidden\" name=\"repository\" value=\"{escaped_repo}\"><input type=\"hidden\" name=\"root_change_id\" value=\"{escaped_cid}\">{hidden_modules_input}<select name=\"agent_kind\" aria-label=\"Agent kind for {escaped_cid}\" class=\"field\"><option value=\"omp\" selected>omp</option><option value=\"claude\">claude</option><option value=\"codex\">codex</option><option value=\"agy\">agy</option></select>{partition_select}<label class=\"check-label\"><input type=\"checkbox\" name=\"dry_run\" value=\"true\">{dry_label}</label><button class=\"{btn_cls}\" type=\"submit\">{btn_label}</button></form>"
        )
    } else {
        format!(
            "<form method=\"post\" action=\"{action_route}\" class=\"inline-form\"><input type=\"hidden\" name=\"action\" value=\"slurm_launch_cairn_dag\"><input type=\"hidden\" name=\"repository\" value=\"{escaped_repo}\">{hidden_modules_input}<select name=\"agent_kind\" aria-label=\"Agent kind\" class=\"field\"><option value=\"omp\" selected>omp</option><option value=\"claude\">claude</option><option value=\"codex\">codex</option><option value=\"agy\">agy</option></select>{partition_select}<label class=\"check-label\"><input type=\"checkbox\" name=\"dry_run\" value=\"true\">dry_run</label><button class=\"btn\" type=\"submit\">Launch Slurm DAG</button></form>"
        )
    }
}
