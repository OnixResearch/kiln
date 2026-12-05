/// Parse an `application/x-www-form-urlencoded` payload into key/value pairs.
#[must_use]
pub fn parse_form_urlencoded(body: &[u8]) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    let Ok(text) = std::str::from_utf8(body) else {
        return out;
    };
    for pair in text.split('&') {
        if pair.is_empty() {
            continue;
        }
        if out.len() >= crate::cockpit::core::constants::MAX_FORM_FIELDS {
            break;
        }
        let (raw_key, raw_val) = pair.split_once('=').unwrap_or((pair, ""));
        let key = crate::cockpit::core::util::percent_decode(raw_key);
        let val = crate::cockpit::core::util::percent_decode(raw_val);
        out.insert(key, val);
    }
    out
}

/// Extract the preserved [`crate::cockpit::CockpitModules`] selection from a
/// `POST /cockpit/action` form body when a hidden `modules` field was submitted.
#[must_use]
pub fn parse_action_modules(body: &[u8]) -> crate::cockpit::core::layout::CockpitModules {
    if body.is_empty() || body.len() > crate::cockpit::core::constants::MAX_ACTION_BODY_BYTES {
        return crate::cockpit::core::layout::CockpitModules::default_enabled();
    }
    let fields = parse_form_urlencoded(body);
    match fields.get("modules") {
        Some(csv) => crate::cockpit::core::layout::CockpitModules::from_csv(csv),
        None => crate::cockpit::core::layout::CockpitModules::default_enabled(),
    }
}

/// Parse and validate one `POST /cockpit/action` form submission.
///
/// # Errors
/// Returns a machine-readable rejection code when the body is oversized,
/// missing required fields, or carries an invalid machine label.
pub fn parse_action(body: &[u8]) -> Result<crate::cockpit::core::types::Action, &'static str> {
    if body.is_empty() || body.len() > crate::cockpit::core::constants::MAX_ACTION_BODY_BYTES {
        return Err("invalid_action_body");
    }
    let fields = parse_form_urlencoded(body);
    let action = fields.get("action").map(String::as_str).unwrap_or("");
    match action {
        "drain" => parse_drain_action(&fields),
        "pause" => parse_pause_action(&fields),
        "finalizer_force_clear" => parse_finalizer_action(&fields),
        "claim_renew" => parse_claim_action(&fields, true),
        "claim_release" => parse_claim_action(&fields, false),
        "dispatch_pause" => Ok(crate::cockpit::core::types::Action::DispatchPause),
        "dispatch_resume" => Ok(crate::cockpit::core::types::Action::DispatchResume),
        "merge_train_pause" => {
            let reason = super::validators::parse_optional_merge_train_reason(
                fields.get("reason").map(String::as_str),
            )?;
            Ok(crate::cockpit::core::types::Action::MergeTrainPause { reason })
        }
        "merge_train_resume" => Ok(crate::cockpit::core::types::Action::MergeTrainResume),
        "merge_train_flush" => Ok(crate::cockpit::core::types::Action::MergeTrainFlush),
        "merge_train_dequeue" => parse_merge_train_dequeue(&fields),
        "merge_train_move_top" => {
            let pr_number = super::validators::parse_positive_pr_number(
                fields.get("pr_number").map(String::as_str),
            )?;
            Ok(crate::cockpit::core::types::Action::MergeTrainMoveTop { pr_number })
        }
        "cairn_sync_all" => Ok(crate::cockpit::core::types::Action::CairnSyncAll),
        "slurm_launch_cairn_dag" => parse_slurm_dag_action(&fields),
        "egglog_verify" => parse_egglog_action(&fields),
        "mantle_canary" => Ok(crate::cockpit::core::types::Action::MantleCanary),
        "mantle_build" => parse_mantle_build_action(&fields),
        _ => Err("unknown_action"),
    }
}

fn parse_drain_action(
    fields: &std::collections::BTreeMap<String, String>,
) -> Result<crate::cockpit::core::types::Action, &'static str> {
    let machine = fields.get("machine").map(String::as_str).unwrap_or("");
    if !crate::cockpit::core::util::valid_machine_label(machine) {
        return Err("invalid_machine");
    }
    let is_draining = match fields.get("draining").map(String::as_str) {
        Some("true") => true,
        Some("false") => false,
        _ => return Err("invalid_draining_flag"),
    };
    Ok(crate::cockpit::core::types::Action::DrainMachine {
        machine: machine.to_owned(),
        draining: is_draining,
    })
}

fn parse_pause_action(
    fields: &std::collections::BTreeMap<String, String>,
) -> Result<crate::cockpit::core::types::Action, &'static str> {
    let machine = fields.get("machine").map(String::as_str).unwrap_or("");
    if !crate::cockpit::core::util::valid_machine_label(machine) {
        return Err("invalid_machine");
    }
    let is_paused = match fields.get("pause").map(String::as_str) {
        Some("true") => true,
        Some("false") => false,
        _ => return Err("invalid_paused_flag"),
    };
    Ok(crate::cockpit::core::types::Action::PauseMachine {
        machine: machine.to_owned(),
        pause: is_paused,
    })
}

fn parse_finalizer_action(
    fields: &std::collections::BTreeMap<String, String>,
) -> Result<crate::cockpit::core::types::Action, &'static str> {
    let attempt = fields.get("attempt").map(String::as_str).unwrap_or("");
    if !crate::cockpit::core::util::valid_attempt_id(attempt) {
        return Err("invalid_attempt");
    }
    let key = fields.get("key").map(String::as_str).unwrap_or("");
    if !crate::cockpit::core::util::is_valid_finalizer_key(key) {
        return Err("invalid_finalizer_key");
    }
    let reason = fields.get("reason").map(|r| r.trim()).unwrap_or("");
    if reason.is_empty() || reason.len() > 256 || reason.chars().any(char::is_control) {
        return Err("invalid_force_clear_reason");
    }
    Ok(crate::cockpit::core::types::Action::FinalizerForceClear {
        attempt: attempt.to_owned(),
        key: key.to_owned(),
        reason: reason.to_owned(),
    })
}

fn parse_claim_action(
    fields: &std::collections::BTreeMap<String, String>,
    is_renew: bool,
) -> Result<crate::cockpit::core::types::Action, &'static str> {
    let identity =
        super::validators::parse_claim_identity(fields.get("identity").map(String::as_str))?;
    let fence = super::validators::parse_positive_fence(fields.get("fence").map(String::as_str))?;
    if is_renew {
        Ok(crate::cockpit::core::types::Action::ClaimRenew { identity, fence })
    } else {
        Ok(crate::cockpit::core::types::Action::ClaimRelease { identity, fence })
    }
}

fn parse_merge_train_dequeue(
    fields: &std::collections::BTreeMap<String, String>,
) -> Result<crate::cockpit::core::types::Action, &'static str> {
    let pr_number =
        super::validators::parse_positive_pr_number(fields.get("pr_number").map(String::as_str))?;
    let reason = super::validators::parse_optional_merge_train_reason(
        fields.get("reason").map(String::as_str),
    )?;
    Ok(crate::cockpit::core::types::Action::MergeTrainDequeue { pr_number, reason })
}

fn parse_slurm_dag_action(
    fields: &std::collections::BTreeMap<String, String>,
) -> Result<crate::cockpit::core::types::Action, &'static str> {
    let raw_repo = fields.get("repository").map(String::as_str).unwrap_or("");
    let repository = kiln_core::fleet::wire_types::RepoSlug::parse(raw_repo)
        .map(kiln_core::fleet::wire_types::RepoSlug::into_inner)
        .map_err(|_| "invalid_repository")?;
    let root_change_id = super::validators::parse_optional_change_id(
        fields.get("root_change_id").map(String::as_str),
    )?;
    let agent_kind = match fields.get("agent_kind").map(String::as_str) {
        None => "omp",
        Some(kind @ ("omp" | "claude" | "codex" | "agy")) => kind,
        Some(_) => return Err("invalid_agent_kind"),
    }
    .to_owned();
    let partition = super::validators::parse_optional_slurm_partition(
        fields.get("partition").map(String::as_str),
    )?;
    let is_dry_run = match fields.get("dry_run").map(String::as_str) {
        None | Some("" | "false" | "0") => false,
        Some("true" | "1" | "on") => true,
        Some(_) => return Err("invalid_dry_run_flag"),
    };
    Ok(crate::cockpit::core::types::Action::SlurmLaunchCairnDag {
        repository,
        root_change_id,
        agent_kind,
        partition,
        dry_run: is_dry_run,
    })
}

fn parse_egglog_action(
    fields: &std::collections::BTreeMap<String, String>,
) -> Result<crate::cockpit::core::types::Action, &'static str> {
    let payload = fields.get("payload").cloned().unwrap_or_default();
    if payload.trim().is_empty() {
        return Err("empty_egglog_payload");
    }
    if payload.len() > crate::egglog_verify::MAX_BODY_BYTES {
        return Err("egglog_payload_too_large");
    }
    Ok(crate::cockpit::core::types::Action::EgglogVerify { payload })
}

fn parse_mantle_build_action(
    fields: &std::collections::BTreeMap<String, String>,
) -> Result<crate::cockpit::core::types::Action, &'static str> {
    let raw = fields.get("project").map(String::as_str).unwrap_or("");
    let project = crate::mantle::core::validate_project_name(raw)?;
    Ok(crate::cockpit::core::types::Action::MantleBuild {
        project: project.to_owned(),
    })
}
