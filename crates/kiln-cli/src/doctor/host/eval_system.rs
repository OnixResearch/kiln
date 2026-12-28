//! Pure forensic evaluators for NixOS switch state, enabled-inactive units, and crash loops/coredumps.

use std::collections::BTreeMap;

use serde_json::Value;

use super::eval_claims::{evaluate_orphaned_claims_section, evaluate_rex_section, parse_processes};
use super::render::format_bytes;
use super::types::{
    CORE_SYSTEM_UNITS, CORE_USER_UNITS, COREDUMP_CRIT_BYTES, COREDUMP_CRIT_COUNT, CoredumpEntry,
    CoredumpExeSummary, CrashLoopSection, CrashingUnit, EnabledInactiveSection,
    HOST_REPORT_SCHEMA_V1, HostDiagnoseReport, InactiveUnit, NixosSwitchSection, SECTION_END,
    SECTION_HEADER, Severity, SeverityCounts, SwitchUnitStatus, SystemGeneration, UnitKind,
    UnitScope,
};

/// Purely parse the SSH probe output and optional `/v1/claims` JSON into a 5-section [`HostDiagnoseReport`].
pub(crate) fn evaluate_probe_output(
    host: &str,
    probe_stdout: &str,
    claims_url: &str,
    claims_response: Result<&str, &str>,
) -> Result<HostDiagnoseReport, String> {
    let sections = split_probe_sections(probe_stdout)?;

    let meta = parse_kv_section(sections.get("META").map_or("", String::as_str));
    let resolved_hostname = non_empty_value(meta.get("hostname"));
    let target_user = non_empty_value(meta.get("target_user"));
    let target_uid = meta
        .get("target_uid")
        .and_then(|raw| raw.trim().parse::<u32>().ok());
    let probed_at = non_empty_value(meta.get("timestamp"));

    let nixos = evaluate_nixos_section(
        sections.get("CURRENT_SYSTEM").map_or("", String::as_str),
        sections.get("GENERATIONS").map_or("", String::as_str),
        sections.get("SWITCH_UNITS").map_or("", String::as_str),
        sections.get("SWITCH_JOURNAL").map_or("", String::as_str),
        sections.get("SWITCH_RECEIPTS").map_or("", String::as_str),
    );

    let enabled_inactive = evaluate_enabled_inactive_section(
        sections
            .get("SYSTEM_ENABLED_INACTIVE")
            .map_or("", String::as_str),
        sections
            .get("USER_ENABLED_INACTIVE")
            .map_or("", String::as_str),
    );

    let crash_loops = evaluate_crash_loop_section(
        sections
            .get("CRASHING_SYSTEM_UNITS")
            .map_or("", String::as_str),
        sections
            .get("CRASHING_USER_UNITS")
            .map_or("", String::as_str),
        sections.get("COREDUMPS").map_or("", String::as_str),
    );

    let rex = evaluate_rex_section(
        sections.get("REX_STATUS").map_or("", String::as_str),
        sections.get("REX_BLOCKS").map_or("", String::as_str),
    );

    let processes = parse_processes(sections.get("PROCESSES").map_or("", String::as_str));
    let orphaned_claims = evaluate_orphaned_claims_section(
        host,
        resolved_hostname.as_deref(),
        claims_url,
        claims_response,
        &processes,
        &rex.blocks,
    );

    let section_severities = [
        nixos.severity,
        enabled_inactive.severity,
        crash_loops.severity,
        rex.severity,
        orphaned_claims.severity,
    ];
    let mut pass = 0_usize;
    let mut warn = 0_usize;
    let mut crit = 0_usize;
    let mut overall_severity = Severity::Pass;
    for sev in section_severities {
        overall_severity = overall_severity.max(sev);
        match sev {
            Severity::Pass => pass = pass.saturating_add(1),
            Severity::Warn => warn = warn.saturating_add(1),
            Severity::Crit => crit = crit.saturating_add(1),
        }
    }

    Ok(HostDiagnoseReport {
        schema: HOST_REPORT_SCHEMA_V1.to_owned(),
        host: host.to_owned(),
        resolved_hostname,
        target_user,
        target_uid,
        probed_at,
        is_ok: overall_severity != Severity::Crit,
        overall_severity,
        summary: SeverityCounts { pass, warn, crit },
        nixos,
        enabled_inactive,
        crash_loops,
        rex,
        orphaned_claims,
    })
}

fn split_probe_sections(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let mut started = false;
    let mut finished = false;
    let mut current_name: Option<String> = None;
    let mut sections: BTreeMap<String, String> = BTreeMap::new();

    for line in raw.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed == SECTION_HEADER {
            started = true;
            continue;
        }
        if !started {
            continue;
        }
        if trimmed == SECTION_END {
            finished = true;
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("---")
            && let Some(name) = rest.strip_suffix("---")
            && !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            current_name = Some(name.to_owned());
            sections.entry(name.to_owned()).or_default();
            continue;
        }
        if let Some(name) = &current_name {
            let buf = sections.entry(name.clone()).or_default();
            if !buf.is_empty() {
                buf.push('\n');
            }
            buf.push_str(trimmed);
        }
    }

    if !started {
        return Err(
            "host probe output missing header marker (SSH probe failed or exited before printing)"
                .to_owned(),
        );
    }
    if !finished {
        return Err(
            "host probe output truncated before end marker (SSH connection interrupted)".to_owned(),
        );
    }
    Ok(sections)
}

pub(super) fn parse_kv_section(section: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in section.lines() {
        if let Some((key, value)) = line.split_once('=') {
            map.insert(key.trim().to_owned(), value.trim().to_owned());
        }
    }
    map
}

pub(super) fn non_empty_value(val: Option<&String>) -> Option<String> {
    val.map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

// ---------------------------------------------------------------------------
// Section 1: NixOS generations & recent switch
// ---------------------------------------------------------------------------

fn evaluate_nixos_section(
    current_raw: &str,
    generations_raw: &str,
    switch_units_raw: &str,
    switch_journal_raw: &str,
    switch_receipts_raw: &str,
) -> NixosSwitchSection {
    let current_system = current_raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned);

    let mut all_gens: Vec<SystemGeneration> = Vec::new();
    for line in generations_raw.lines() {
        let mut cols = line.split('\t');
        let Some(num_str) = cols.next().map(str::trim) else {
            continue;
        };
        let Ok(generation) = num_str.parse::<u64>() else {
            continue;
        };
        let timestamp = cols
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let store_path = cols.next().map_or("", str::trim).to_owned();
        if store_path.is_empty() {
            continue;
        }
        let is_current = current_system
            .as_deref()
            .is_some_and(|cur| cur == store_path);
        all_gens.push(SystemGeneration {
            generation,
            timestamp,
            store_path,
            is_current,
        });
    }
    all_gens.sort_by_key(|gen_item| std::cmp::Reverse(gen_item.generation));
    let current_generation = all_gens
        .iter()
        .find(|gen_item| gen_item.is_current)
        .map(|gen_item| gen_item.generation);
    let current_matches_latest = match (current_system.as_deref(), all_gens.first()) {
        (Some(cur), Some(latest)) => Some(cur == latest.store_path),
        _ => None,
    };
    let generations: Vec<SystemGeneration> = all_gens.into_iter().take(3).collect();

    let latest_switch =
        parse_latest_switch(switch_units_raw, switch_journal_raw, switch_receipts_raw);

    let (severity, summary) = match (&latest_switch, &current_system, current_matches_latest) {
        (Some(sw), _, _) if !sw.succeeded => {
            let code_str = sw
                .exit_code
                .map_or_else(|| "unknown".to_owned(), |c| c.to_string());
            let res_str = sw.result.as_deref().unwrap_or("failed");
            let lag_note = if current_matches_latest == Some(false) {
                "; /run/current-system lags behind latest profile generation"
            } else {
                ""
            };
            (
                Severity::Crit,
                format!(
                    "latest switch {} failed (result={}, exit_code={}){}",
                    sw.unit, res_str, code_str, lag_note
                ),
            )
        }
        (_, None, _) => (
            Severity::Warn,
            "active /run/current-system symlink not found".to_owned(),
        ),
        (_, Some(_), Some(false)) => {
            let latest_num = generations.first().map(|g| g.generation);
            (
                Severity::Warn,
                format!(
                    "/run/current-system (gen {:?}) does not match latest profile generation ({:?})",
                    current_generation, latest_num
                ),
            )
        }
        (Some(sw), Some(_), _) => {
            let gen_label =
                current_generation.map_or_else(|| "unknown".to_owned(), |n| format!("gen {n}"));
            (
                Severity::Pass,
                format!(
                    "active {} matches latest; last switch {} succeeded (exit {})",
                    gen_label,
                    sw.unit,
                    sw.exit_code.unwrap_or(0)
                ),
            )
        }
        (None, Some(_), _) => {
            let gen_label =
                current_generation.map_or_else(|| "unknown".to_owned(), |n| format!("gen {n}"));
            if generations.is_empty() {
                (
                    Severity::Warn,
                    "active /run/current-system present but no system-*-link profile generations found".to_owned(),
                )
            } else {
                (
                    Severity::Pass,
                    format!(
                        "active {} matches latest (no recent transient switch unit in last 7d)",
                        gen_label
                    ),
                )
            }
        }
    };

    NixosSwitchSection {
        severity,
        summary,
        current_system,
        current_generation,
        current_matches_latest,
        generations,
        latest_switch,
    }
}

fn parse_latest_switch(
    units_raw: &str,
    journal_raw: &str,
    receipts_raw: &str,
) -> Option<SwitchUnitStatus> {
    let mut systemd_candidates: Vec<SwitchUnitStatus> = Vec::new();
    for line in units_raw.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let Some(unit) = cols.first().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            continue;
        };
        let active_state = cols
            .get(2)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let sub_state = cols
            .get(3)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let result = cols
            .get(4)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let exit_code = cols.get(5).and_then(|s| s.trim().parse::<i32>().ok());
        let timestamp = cols
            .get(6)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let succeeded = is_switch_success(active_state.as_deref(), result.as_deref(), exit_code);
        systemd_candidates.push(SwitchUnitStatus {
            unit: unit.to_owned(),
            source: "systemd".to_owned(),
            active_state,
            sub_state,
            result,
            exit_code,
            timestamp,
            succeeded,
        });
    }

    // Prefer a currently failed or active transient switch unit if present.
    if let Some(failed) = systemd_candidates.iter().find(|u| !u.succeeded) {
        return Some(failed.clone());
    }
    if let Some(first) = systemd_candidates.into_iter().next() {
        return Some(first);
    }

    if let Some(from_journal) = parse_latest_switch_from_journal(journal_raw) {
        return Some(from_journal);
    }

    parse_latest_switch_from_receipts(receipts_raw)
}

fn parse_latest_switch_from_journal(journal_raw: &str) -> Option<SwitchUnitStatus> {
    // Journal is emitted with `-r` (newest first). Lock onto the first switch unit we see
    // and collect all lines mentioning that unit to capture both exit status and result.
    let mut target_unit: Option<String> = None;
    let mut timestamp: Option<String> = None;
    let mut result: Option<String> = None;
    let mut exit_code: Option<i32> = None;
    let mut active_state: Option<String> = None;

    for line in journal_raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(unit) = extract_switch_unit_name(trimmed) else {
            continue;
        };
        match &target_unit {
            None => {
                target_unit = Some(unit.clone());
                timestamp = trimmed.split_whitespace().next().map(str::to_owned);
            }
            Some(existing) if existing != &unit => continue,
            Some(_) => {}
        }

        if trimmed.contains("Deactivated successfully") {
            if result.is_none() {
                result = Some("success".to_owned());
            }
            if exit_code.is_none() {
                exit_code = Some(0);
            }
            if active_state.is_none() {
                active_state = Some("inactive".to_owned());
            }
        }
        if let Some(code) = extract_journal_exit_status(trimmed) {
            exit_code = Some(code);
        }
        if let Some(res) = extract_journal_failed_result(trimmed) {
            result = Some(res);
            active_state = Some("failed".to_owned());
        }
    }

    let unit = target_unit?;
    let succeeded = is_switch_success(active_state.as_deref(), result.as_deref(), exit_code);
    Some(SwitchUnitStatus {
        unit,
        source: "journal".to_owned(),
        active_state,
        sub_state: None,
        result,
        exit_code,
        timestamp,
        succeeded,
    })
}

fn parse_latest_switch_from_receipts(receipts_raw: &str) -> Option<SwitchUnitStatus> {
    let mut rows: Vec<(String, String, i32)> = Vec::new();
    for line in receipts_raw.lines() {
        let mut cols = line.split('\t');
        let Some(file) = cols.next().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let ts = cols.next().map_or("", str::trim).to_owned();
        let Some(code) = cols.next().and_then(|s| s.trim().parse::<i32>().ok()) else {
            continue;
        };
        rows.push((file.to_owned(), ts, code));
    }
    rows.sort_by(|a, b| b.1.cmp(&a.1));
    let (file, ts, code) = rows.into_iter().next()?;
    let id = file.strip_suffix(".rc").unwrap_or(&file);
    let succeeded = code == 0;
    Some(SwitchUnitStatus {
        unit: format!("onix-deploy-switch-{id}.service"),
        source: "receipt".to_owned(),
        active_state: Some(if succeeded { "inactive" } else { "failed" }.to_owned()),
        sub_state: None,
        result: Some(if succeeded { "success" } else { "exit-code" }.to_owned()),
        exit_code: Some(code),
        timestamp: if ts.is_empty() { None } else { Some(ts) },
        succeeded,
    })
}

fn extract_switch_unit_name(line: &str) -> Option<String> {
    for prefix in ["clan-switch-", "onix-deploy-switch-"] {
        if let Some(idx) = line.find(prefix)
            && let Some(tail) = line.get(idx..)
        {
            let name: String = tail
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@'))
                .collect();
            let trimmed = name.trim_end_matches('.');
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn extract_journal_exit_status(line: &str) -> Option<i32> {
    let marker = "status=";
    let idx = line.find(marker)?;
    let rest = line.get(idx + marker.len()..)?;
    let digits: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    digits.parse::<i32>().ok()
}

fn extract_journal_failed_result(line: &str) -> Option<String> {
    let marker = "Failed with result '";
    let idx = line.find(marker)?;
    let rest = line.get(idx + marker.len()..)?;
    let end = rest.find('\'')?;
    rest.get(..end).map(str::to_owned)
}

fn is_switch_success(
    active_state: Option<&str>,
    result: Option<&str>,
    exit_code: Option<i32>,
) -> bool {
    if active_state == Some("failed") {
        return false;
    }
    if let Some(code) = exit_code
        && code != 0
    {
        return false;
    }
    if let Some(res) = result
        && res != "success"
    {
        return false;
    }
    true
}

// ---------------------------------------------------------------------------
// Section 2: Enabled-but-inactive units (system AND user)
// ---------------------------------------------------------------------------

fn evaluate_enabled_inactive_section(sys_raw: &str, user_raw: &str) -> EnabledInactiveSection {
    let mut core_inactive = Vec::new();
    let mut long_running_inactive = Vec::new();
    let mut oneshots_and_timers_inactive = Vec::new();

    for (scope, raw) in [(UnitScope::System, sys_raw), (UnitScope::User, user_raw)] {
        for unit in parse_inactive_units(scope, raw) {
            if unit.is_core {
                core_inactive.push(unit);
            } else if matches!(unit.kind, UnitKind::Oneshot | UnitKind::Timer) {
                oneshots_and_timers_inactive.push(unit);
            } else {
                long_running_inactive.push(unit);
            }
        }
    }

    let failed_long_running = long_running_inactive
        .iter()
        .any(|u| u.active_state == "failed");
    let failed_oneshot = oneshots_and_timers_inactive
        .iter()
        .any(|u| u.active_state == "failed");

    let (severity, summary) = if !core_inactive.is_empty() {
        let names: Vec<&str> = core_inactive.iter().map(|u| u.unit.as_str()).collect();
        (
            Severity::Crit,
            format!(
                "{} core unit(s) enabled-but-inactive ({}); {} other service(s), {} oneshot/timer(s)",
                core_inactive.len(),
                names.join(", "),
                long_running_inactive.len(),
                oneshots_and_timers_inactive.len()
            ),
        )
    } else if failed_long_running {
        (
            Severity::Crit,
            format!(
                "{} enabled long-running service(s) inactive/failed; {} oneshot/timer(s)",
                long_running_inactive.len(),
                oneshots_and_timers_inactive.len()
            ),
        )
    } else if !long_running_inactive.is_empty() || failed_oneshot {
        (
            Severity::Warn,
            format!(
                "{} enabled non-core service(s) inactive; {} oneshot/timer(s)",
                long_running_inactive.len(),
                oneshots_and_timers_inactive.len()
            ),
        )
    } else {
        (
            Severity::Pass,
            format!(
                "all enabled core & long-running services active ({} periodic oneshot/timer unit(s) idle)",
                oneshots_and_timers_inactive.len()
            ),
        )
    };

    EnabledInactiveSection {
        severity,
        summary,
        core_inactive,
        long_running_inactive,
        oneshots_and_timers_inactive,
    }
}

fn parse_inactive_units(scope: UnitScope, raw: &str) -> Vec<InactiveUnit> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let Some(unit) = cols.first().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            continue;
        };
        let unit_file_state = cols.get(1).map_or("enabled", |s| s.trim()).to_owned();
        let active_state = cols.get(2).map_or("inactive", |s| s.trim()).to_owned();
        if active_state == "active" {
            continue;
        }
        let sub_state = cols.get(3).map_or("dead", |s| s.trim()).to_owned();
        let unit_type = cols.get(4).map_or("", |s| s.trim()).to_owned();
        let result = cols.get(5).map_or("", |s| s.trim()).to_owned();
        let n_restarts = cols
            .get(6)
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let kind = classify_unit_kind(unit, &unit_type);
        let is_core = is_core_unit(scope, unit);
        out.push(InactiveUnit {
            scope,
            unit: unit.to_owned(),
            unit_file_state,
            active_state,
            sub_state,
            unit_type,
            kind,
            result,
            n_restarts,
            is_core,
        });
    }
    out
}

fn classify_unit_kind(unit: &str, unit_type: &str) -> UnitKind {
    if unit.ends_with(".timer") {
        UnitKind::Timer
    } else if unit_type.eq_ignore_ascii_case("oneshot") {
        UnitKind::Oneshot
    } else {
        UnitKind::Service
    }
}

fn is_core_unit(scope: UnitScope, unit: &str) -> bool {
    match scope {
        UnitScope::System => CORE_SYSTEM_UNITS.contains(&unit),
        UnitScope::User => CORE_USER_UNITS.contains(&unit),
    }
}

// ---------------------------------------------------------------------------
// Section 3: Crash loops & coredump burn
// ---------------------------------------------------------------------------

fn evaluate_crash_loop_section(
    sys_raw: &str,
    user_raw: &str,
    coredumps_raw: &str,
) -> CrashLoopSection {
    let mut crashing_units = parse_crashing_units(UnitScope::System, sys_raw);
    crashing_units.extend(parse_crashing_units(UnitScope::User, user_raw));
    crashing_units.sort_by(|a, b| {
        b.is_crash_loop
            .cmp(&a.is_crash_loop)
            .then_with(|| b.n_restarts.cmp(&a.n_restarts))
            .then_with(|| a.unit.cmp(&b.unit))
    });

    let coredumps = parse_coredumps(coredumps_raw);
    let coredump_count = coredumps.len();
    let coredump_total_bytes: u64 = coredumps
        .iter()
        .fold(0_u64, |acc, item| acc.saturating_add(item.size_bytes));

    let mut grouped: BTreeMap<String, (usize, u64, Option<String>)> = BTreeMap::new();
    for entry in coredumps {
        let slot = grouped.entry(entry.exe).or_insert_with(|| (0, 0, None));
        slot.0 = slot.0.saturating_add(1);
        slot.1 = slot.1.saturating_add(entry.size_bytes);
        if entry.signal.is_some() {
            slot.2 = entry.signal;
        }
    }
    let mut coredumps_by_exe: Vec<CoredumpExeSummary> = grouped
        .into_iter()
        .map(
            |(exe, (count, total_bytes, last_signal))| CoredumpExeSummary {
                exe,
                count,
                total_bytes,
                last_signal,
            },
        )
        .collect();
    coredumps_by_exe.sort_by(|a, b| {
        b.total_bytes
            .cmp(&a.total_bytes)
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.exe.cmp(&b.exe))
    });

    let crash_loop_count = crashing_units.iter().filter(|u| u.is_crash_loop).count();
    let failed_core = crashing_units
        .iter()
        .any(|u| u.active_state == "failed" && is_core_unit(u.scope, &u.unit));

    let (severity, summary) = if crash_loop_count > 0
        || failed_core
        || coredump_total_bytes >= COREDUMP_CRIT_BYTES
        || coredump_count >= COREDUMP_CRIT_COUNT
    {
        (
            Severity::Crit,
            format!(
                "{} crash-looping unit(s) ({} total failing/restarting), {} coredump(s) ({}) in last 1h",
                crash_loop_count,
                crashing_units.len(),
                coredump_count,
                format_bytes(coredump_total_bytes)
            ),
        )
    } else if !crashing_units.is_empty() || coredump_count > 0 {
        (
            Severity::Warn,
            format!(
                "{} failing/activating unit(s), {} coredump(s) ({}) in last 1h",
                crashing_units.len(),
                coredump_count,
                format_bytes(coredump_total_bytes)
            ),
        )
    } else {
        (
            Severity::Pass,
            "no crash-looping/failed units and 0 coredumps in last 1h".to_owned(),
        )
    };

    CrashLoopSection {
        severity,
        summary,
        crashing_units,
        coredump_window: "1 hour ago".to_owned(),
        coredump_count,
        coredump_total_bytes,
        coredumps_by_exe,
    }
}

fn parse_crashing_units(scope: UnitScope, raw: &str) -> Vec<CrashingUnit> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let Some(unit) = cols.first().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            continue;
        };
        let active_state = cols.get(1).map_or("unknown", |s| s.trim()).to_owned();
        let sub_state = cols.get(2).map_or("unknown", |s| s.trim()).to_owned();
        let result = cols.get(3).map_or("", |s| s.trim()).to_owned();
        let n_restarts = cols
            .get(4)
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let exec_main_status = cols.get(5).and_then(|s| s.trim().parse::<i32>().ok());
        let is_crash_loop = sub_state == "auto-restart"
            || (active_state != "active" && n_restarts >= 3)
            || n_restarts >= 5;
        out.push(CrashingUnit {
            scope,
            unit: unit.to_owned(),
            active_state,
            sub_state,
            result,
            n_restarts,
            exec_main_status,
            is_crash_loop,
        });
    }
    out
}

fn parse_coredumps(raw: &str) -> Vec<CoredumpEntry> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    // Prefer `coredumpctl list --json=short` when valid JSON array.
    if trimmed.starts_with('[')
        && let Ok(Value::Array(items)) = serde_json::from_str::<Value>(trimmed)
    {
        let mut entries = Vec::with_capacity(items.len());
        for item in items {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let exe = obj
                .get("exe")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            let size_bytes = obj.get("size").and_then(Value::as_u64).unwrap_or(0);
            let signal = obj.get("sig").and_then(|v| match v {
                Value::Number(num) => Some(format!("SIG({})", num)),
                Value::String(s) => Some(s.clone()),
                _ => None,
            });
            entries.push(CoredumpEntry {
                exe,
                size_bytes,
                signal,
            });
        }
        return entries;
    }

    // Fallback: parse `coredumpctl list --no-legend` lines:
    // Tue 2026-12-08 23:39:19 EST 3717169 1555 998 SIGABRT present /nix/store/.../bin/lean 640.2K
    let mut entries = Vec::new();
    for line in trimmed.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 10 {
            continue;
        }
        let signal = tokens
            .iter()
            .find(|tok| tok.starts_with("SIG"))
            .map(|s| (*s).to_owned());
        let Some(size_tok) = tokens.last() else {
            continue;
        };
        let Some(exe_tok) = tokens.get(tokens.len().saturating_sub(2)) else {
            continue;
        };
        let size_bytes = parse_human_size(size_tok).unwrap_or(0);
        entries.push(CoredumpEntry {
            exe: (*exe_tok).to_owned(),
            size_bytes,
            signal,
        });
    }
    entries
}

/// Parse coredumpctl human sizes such as `640.2K`, `5.1M`, `4.5G`, `1024B`, or `-`.
#[must_use]
pub(crate) fn parse_human_size(raw: &str) -> Option<u64> {
    const KIB: u128 = 1024;
    const MIB: u128 = 1024 * 1024;
    const GIB: u128 = 1024 * 1024 * 1024;
    const TIB: u128 = 1024 * 1024 * 1024 * 1024;

    let s = raw.trim();
    if s.is_empty() || s == "-" || s.eq_ignore_ascii_case("n/a") {
        return Some(0);
    }
    let last_char = s.chars().last()?;
    let (num_part, mult): (&str, u128) = match last_char {
        'B' | 'b' => (s.strip_suffix(last_char)?, 1),
        'K' | 'k' => (s.strip_suffix(last_char)?, KIB),
        'M' | 'm' => (s.strip_suffix(last_char)?, MIB),
        'G' | 'g' => (s.strip_suffix(last_char)?, GIB),
        'T' | 't' => (s.strip_suffix(last_char)?, TIB),
        c if c.is_ascii_digit() => (s, 1),
        _ => return None,
    };
    let trimmed = num_part.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return None;
    }
    let unsigned = trimmed.strip_prefix('+').unwrap_or(trimmed);
    let (whole_str, frac_str) = match unsigned.split_once('.') {
        Some((w, f)) => (w, f),
        None => (unsigned, ""),
    };
    if whole_str.is_empty() && frac_str.is_empty() {
        return None;
    }
    if !whole_str.bytes().all(|b| b.is_ascii_digit())
        || !frac_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole: u128 = if whole_str.is_empty() {
        0
    } else {
        whole_str.parse::<u128>().ok()?
    };
    let mut frac: u128 = 0;
    let mut scale: u128 = 1;
    for b in frac_str.bytes().take(9) {
        frac = frac.checked_mul(10)?.checked_add(u128::from(b - b'0'))?;
        scale = scale.checked_mul(10)?;
    }
    let whole_bytes = whole.checked_mul(mult)?;
    let frac_bytes = frac
        .checked_mul(mult)?
        .checked_add(scale / 2)?
        .checked_div(scale)?;
    let total = whole_bytes.checked_add(frac_bytes)?;
    u64::try_from(total).ok()
}
