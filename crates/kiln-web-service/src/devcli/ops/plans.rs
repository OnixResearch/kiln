//! Preview and fanout request payload builders and fanout exit-code mapping.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreviewTargetMode {
    Auto,
    Single,
    Fanout,
}

pub fn preview_body(
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<(String, String, serde_json::Value), String> {
    preview_body_with_mode(options, None, PreviewTargetMode::Auto)
}

pub fn preview_body_with_schema(
    options: &std::collections::BTreeMap<&str, Vec<String>>,
    param_kinds: Option<&std::collections::BTreeMap<String, String>>,
) -> Result<(String, String, serde_json::Value), String> {
    preview_body_with_mode(options, param_kinds, PreviewTargetMode::Auto)
}

pub fn preview_body_with_mode(
    options: &std::collections::BTreeMap<&str, Vec<String>>,
    param_kinds: Option<&std::collections::BTreeMap<String, String>>,
    mode: PreviewTargetMode,
) -> Result<(String, String, serde_json::Value), String> {
    let runbook = super::super::actions::required_option(options, "--runbook")?;
    if !crate::runbooks::valid_runbook_id(runbook) {
        return Err("developer runbook identity invalid".into());
    }
    let output = super::super::actions::output_mode(options)?;
    let raw_targets = options.get("--target").map_or_else(Vec::new, Clone::clone);
    let target_globs = options
        .get("--target-glob")
        .map_or_else(Vec::new, Clone::clone);
    if raw_targets.is_empty() && target_globs.is_empty() {
        return Err("developer required --target or --target-glob missing".into());
    }
    let empty = Vec::new();
    let params = super::args::parse_dispatch_params_with_schema(
        options.get("--param").unwrap_or(&empty),
        param_kinds,
    )?;
    let mut body = serde_json::Map::new();
    let is_single = resolve_preview_single(options, &raw_targets, &target_globs, mode)?;
    if is_single {
        let target = raw_targets
            .first()
            .ok_or("developer required option --target missing")?;
        super::args::parse_dispatch_target(target)?;
        body.insert("target".into(), serde_json::json!(target));
    } else {
        insert_targets(&mut body, &raw_targets, &target_globs);
        insert_fanout_limits(&mut body, options)?;
    }
    insert_scope_path(&mut body, options)?;
    body.insert("params".into(), serde_json::Value::Object(params));
    Ok((
        runbook.to_owned(),
        output.to_owned(),
        serde_json::Value::Object(body),
    ))
}

fn resolve_preview_single(
    options: &std::collections::BTreeMap<&str, Vec<String>>,
    raw_targets: &[String],
    target_globs: &[String],
    mode: PreviewTargetMode,
) -> Result<bool, String> {
    match mode {
        PreviewTargetMode::Single => {
            if raw_targets.len() != 1 || !target_globs.is_empty() {
                return Err("developer dispatch --dry-run requires a single --target".into());
            }
            Ok(true)
        }
        PreviewTargetMode::Fanout => Ok(false),
        PreviewTargetMode::Auto => Ok(raw_targets.len() == 1
            && target_globs.is_empty()
            && raw_targets.first().is_some_and(|t| t.contains('@'))
            && !options.contains_key("--max-concurrency")
            && !options.contains_key("--budget-cap")
            && !options.contains_key("--claim-policy")),
    }
}

fn insert_targets(
    body: &mut serde_json::Map<String, serde_json::Value>,
    targets: &[String],
    target_globs: &[String],
) {
    if !targets.is_empty() {
        body.insert("targets".into(), serde_json::json!(targets));
    }
    if !target_globs.is_empty() {
        body.insert("target_globs".into(), serde_json::json!(target_globs));
    }
}

fn insert_fanout_limits(
    body: &mut serde_json::Map<String, serde_json::Value>,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<(), String> {
    if let Some(raw_conc) = super::super::actions::first_option(options, "--max-concurrency") {
        let parsed = raw_conc
            .parse::<u16>()
            .map_err(|_| "developer --max-concurrency invalid".to_owned())?;
        if parsed == 0 {
            return Err("developer --max-concurrency invalid".into());
        }
        body.insert("max_concurrency".into(), serde_json::json!(parsed));
    }
    if let Some(raw_budget) = super::super::actions::first_option(options, "--budget-cap") {
        let parsed = raw_budget
            .parse::<u64>()
            .map_err(|_| "developer --budget-cap invalid".to_owned())?;
        if parsed == 0 {
            return Err("developer --budget-cap invalid".into());
        }
        body.insert("budget_cap".into(), serde_json::json!(parsed));
    }
    if let Some(policy) = super::super::actions::first_option(options, "--claim-policy") {
        if !matches!(policy, "refuse" | "skip" | "serialize") {
            return Err("developer --claim-policy must be refuse, skip, or serialize".into());
        }
        body.insert("claim_policy".into(), serde_json::json!(policy));
    }
    Ok(())
}

fn insert_scope_path(
    body: &mut serde_json::Map<String, serde_json::Value>,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<(), String> {
    if let Some(scope_path) = super::super::actions::first_option(options, "--scope-path") {
        if !crate::runbooks::valid_write_scope_path(scope_path) {
            return Err("developer --scope-path invalid".into());
        }
        body.insert("scope_path".into(), serde_json::json!(scope_path));
    }
    Ok(())
}

pub fn fanout_exit(
    phase: &str,
    admission: &str,
    counts: &serde_json::Value,
) -> Result<Option<i32>, String> {
    let pending = counts
        .get("pending")
        .and_then(serde_json::Value::as_u64)
        .ok_or("developer response field counts.pending invalid")?;
    let active = counts
        .get("active")
        .and_then(serde_json::Value::as_u64)
        .ok_or("developer response field counts.active invalid")?;
    if !matches!(phase, "completed" | "cancelled") || pending > 0 || active > 0 {
        return Ok(None);
    }
    let failure = counts
        .get("failure")
        .and_then(serde_json::Value::as_u64)
        .ok_or("developer response field counts.failure invalid")?;
    let unknown = counts
        .get("unknown")
        .and_then(serde_json::Value::as_u64)
        .ok_or("developer response field counts.unknown invalid")?;
    let skipped = counts
        .get("skipped")
        .and_then(serde_json::Value::as_u64)
        .ok_or("developer response field counts.skipped invalid")?;
    if failure == 0 && unknown == 0 && skipped == 0 {
        Ok(Some(0))
    } else if unknown > 0 && failure == 0 {
        Ok(Some(3))
    } else if admission == "cancelled" && failure == 0 && unknown == 0 {
        Ok(Some(130))
    } else {
        Ok(Some(1))
    }
}

pub fn fanout_body_with_schema(
    options: &std::collections::BTreeMap<&str, Vec<String>>,
    param_kinds: Option<&std::collections::BTreeMap<String, String>>,
) -> Result<(String, String, serde_json::Value), String> {
    let runbook = super::super::actions::required_option(options, "--runbook")?;
    if !crate::runbooks::valid_runbook_id(runbook) {
        return Err("developer runbook identity invalid".into());
    }
    let request_id = super::super::actions::required_option(options, "--request-id")?;
    if !crate::profile::identifier(request_id) {
        return Err("developer request identity invalid".into());
    }
    let targets = options.get("--target").map_or_else(Vec::new, Clone::clone);
    let target_globs = options
        .get("--target-glob")
        .map_or_else(Vec::new, Clone::clone);
    if targets.is_empty() && target_globs.is_empty() {
        return Err("developer required --target or --target-glob missing".into());
    }
    let output = super::super::actions::output_mode(options)?;
    let empty = Vec::new();
    let params = super::args::parse_dispatch_params_with_schema(
        options.get("--param").unwrap_or(&empty),
        param_kinds,
    )?;
    let mut body = serde_json::Map::new();
    body.insert("request_id".into(), serde_json::json!(request_id));
    insert_targets(&mut body, &targets, &target_globs);
    body.insert("params".into(), serde_json::Value::Object(params));
    insert_fanout_limits(&mut body, options)?;
    insert_scope_path(&mut body, options)?;
    Ok((
        runbook.to_owned(),
        output.to_owned(),
        serde_json::Value::Object(body),
    ))
}
