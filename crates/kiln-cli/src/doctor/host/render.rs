//! Pure human-readable and JSON report rendering + exit code mapping.

use super::types::HostDiagnoseReport;
use crate::doctor::core::{EXIT_DEGRADED, EXIT_HEALTHY};

// ---------------------------------------------------------------------------
// Rendering & exit code
// ---------------------------------------------------------------------------

#[must_use]
pub(crate) const fn exit_code_for_host(report: &HostDiagnoseReport) -> i32 {
    if report.is_ok {
        EXIT_HEALTHY
    } else {
        EXIT_DEGRADED
    }
}

#[must_use]
pub(crate) fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * 1024 * 1024;
    if bytes >= GIB {
        let scaled = (u128::from(bytes) * 100 + u128::from(GIB / 2)) / u128::from(GIB);
        format!("{}.{:02} GiB", scaled / 100, scaled % 100)
    } else if bytes >= MIB {
        let scaled = (u128::from(bytes) * 100 + u128::from(MIB / 2)) / u128::from(MIB);
        format!("{}.{:02} MiB", scaled / 100, scaled % 100)
    } else if bytes >= KIB {
        let scaled = (u128::from(bytes) * 10 + u128::from(KIB / 2)) / u128::from(KIB);
        format!("{}.{} KiB", scaled / 10, scaled % 10)
    } else {
        format!("{bytes} B")
    }
}

#[must_use]
pub(crate) fn render_host_report_text(report: &HostDiagnoseReport) -> String {
    let mut lines: Vec<String> = Vec::new();
    let host_hdr = match &report.resolved_hostname {
        Some(resolved) if !resolved.eq_ignore_ascii_case(&report.host) => {
            format!("{} ({resolved})", report.host)
        }
        _ => report.host.clone(),
    };
    let user_hdr = match (&report.target_user, report.target_uid) {
        (Some(u), Some(uid)) => format!(" user={u}({uid})"),
        (Some(u), None) => format!(" user={u}"),
        (None, Some(uid)) => format!(" uid={uid}"),
        (None, None) => String::new(),
    };
    lines.push(format!(
        "=== kiln doctor host: {host_hdr}{user_hdr} [{}] ===",
        report.overall_severity.label()
    ));

    // 1. NixOS generations & recent switch
    lines.push(format!(
        "[{}] 1. NixOS generations & switch: {}",
        report.nixos.severity.label(),
        report.nixos.summary
    ));
    if let Some(cur) = &report.nixos.current_system {
        lines.push(format!("  current-system: {cur}"));
    }
    for gen_item in &report.nixos.generations {
        let marker = if gen_item.is_current { "*" } else { " " };
        let ts = gen_item.timestamp.as_deref().unwrap_or("unknown-time");
        lines.push(format!(
            "  {marker} gen {} ({ts}) -> {}",
            gen_item.generation, gen_item.store_path
        ));
    }
    if let Some(sw) = &report.nixos.latest_switch {
        let exit_str = sw
            .exit_code
            .map_or_else(|| "-".to_owned(), |c| c.to_string());
        let res_str = sw.result.as_deref().unwrap_or("unknown");
        let ts_str = sw.timestamp.as_deref().unwrap_or("-");
        lines.push(format!(
            "  latest-switch: {} [source={}, result={}, exit={}, at={}]",
            sw.unit, sw.source, res_str, exit_str, ts_str
        ));
    }

    // 2. Enabled-but-inactive units
    lines.push(format!(
        "[{}] 2. Enabled-but-inactive units: {}",
        report.enabled_inactive.severity.label(),
        report.enabled_inactive.summary
    ));
    for unit in &report.enabled_inactive.core_inactive {
        lines.push(format!(
            "  CORE [{}] {}: {}/{} (type={}, result={}, restarts={})",
            unit.scope.label(),
            unit.unit,
            unit.active_state,
            unit.sub_state,
            unit.unit_type,
            unit.result,
            unit.n_restarts
        ));
    }
    for unit in &report.enabled_inactive.long_running_inactive {
        lines.push(format!(
            "  svc  [{}] {}: {}/{} (type={}, result={}, restarts={})",
            unit.scope.label(),
            unit.unit,
            unit.active_state,
            unit.sub_state,
            unit.unit_type,
            unit.result,
            unit.n_restarts
        ));
    }
    if !report
        .enabled_inactive
        .oneshots_and_timers_inactive
        .is_empty()
    {
        let failed_oneshots: Vec<&str> = report
            .enabled_inactive
            .oneshots_and_timers_inactive
            .iter()
            .filter(|u| u.active_state == "failed")
            .map(|u| u.unit.as_str())
            .collect();
        if failed_oneshots.is_empty() {
            lines.push(format!(
                "  idle oneshots/timers: {} (normal)",
                report.enabled_inactive.oneshots_and_timers_inactive.len()
            ));
        } else {
            lines.push(format!(
                "  idle oneshots/timers: {} (FAILED: {})",
                report.enabled_inactive.oneshots_and_timers_inactive.len(),
                failed_oneshots.join(", ")
            ));
        }
    }

    // 3. Crash loops & coredump burn
    lines.push(format!(
        "[{}] 3. Crash loops & coredumps: {}",
        report.crash_loops.severity.label(),
        report.crash_loops.summary
    ));
    for unit in &report.crash_loops.crashing_units {
        let tag = if unit.is_crash_loop { "LOOP" } else { "FAIL" };
        let exit_str = unit
            .exec_main_status
            .map_or_else(|| "-".to_owned(), |c| c.to_string());
        lines.push(format!(
            "  {tag} [{}] {}: {}/{} (restarts={}, result={}, exit={})",
            unit.scope.label(),
            unit.unit,
            unit.active_state,
            unit.sub_state,
            unit.n_restarts,
            unit.result,
            exit_str
        ));
    }
    for dump in &report.crash_loops.coredumps_by_exe {
        let sig = dump.last_signal.as_deref().unwrap_or("-");
        lines.push(format!(
            "  coredump: {} x{} ({}, last_sig={})",
            dump.exe,
            dump.count,
            format_bytes(dump.total_bytes),
            sig
        ));
    }

    // 4. Rex & OSC 7577 resume coverage
    lines.push(format!(
        "[{}] 4. Rex & OSC 7577 resume: {}",
        report.rex.severity.label(),
        report.rex.summary
    ));
    lines.push(format!(
        "  rex.service={} ({}) socket={} present={}",
        report.rex.service_active,
        report.rex.service_substate.as_deref().unwrap_or("-"),
        if report.rex.socket_path.is_empty() {
            "<unknown>"
        } else {
            &report.rex.socket_path
        },
        report.rex.socket_present
    ));
    for block in &report.rex.blocks {
        let s_lbl = block.session_label.as_deref().unwrap_or(&block.session_id);
        let b_lbl = block.block_label.as_deref().unwrap_or(&block.block_id);
        let detail = match (&block.program, &block.rule_or_reason) {
            (Some(prog), Some(info)) => format!(" program={prog} ({info})"),
            (Some(prog), None) => format!(" program={prog}"),
            (None, Some(info)) => format!(" ({info})"),
            (None, None) => String::new(),
        };
        lines.push(format!(
            "  block [{}/{}] {}: osc7577={}{detail}",
            s_lbl,
            b_lbl,
            block.block_id,
            block.osc7577_status.label()
        ));
    }

    // 5. Orphaned Kiln claims
    lines.push(format!(
        "[{}] 5. Orphaned Kiln claims: {}",
        report.orphaned_claims.severity.label(),
        report.orphaned_claims.summary
    ));
    for claim in &report.orphaned_claims.orphaned_claims {
        let fence = claim
            .fence
            .map_or_else(|| "?".to_owned(), |f| f.to_string());
        lines.push(format!(
            "  ORPHAN [fence #{fence}] {} (holder={}/{} session={}): {}",
            claim.scope, claim.holder_tool, claim.holder_host, claim.holder_session, claim.reason
        ));
    }
    for claim in &report.orphaned_claims.active_claims {
        let fence = claim
            .fence
            .map_or_else(|| "?".to_owned(), |f| f.to_string());
        lines.push(format!(
            "  active [fence #{fence}] {} (holder={}/{} session={}): {}",
            claim.scope, claim.holder_tool, claim.holder_host, claim.holder_session, claim.reason
        ));
    }

    lines.push(String::new());
    lines.push(format!(
        "summary: {} (PASS={} WARN={} CRIT={})",
        report.overall_severity.label(),
        report.summary.pass,
        report.summary.warn,
        report.summary.crit
    ));

    lines.join("\n")
}

pub(crate) fn render_host_report_json(report: &HostDiagnoseReport) -> Result<String, String> {
    serde_json::to_string_pretty(report)
        .map_err(|err| format!("failed to serialize host diagnose report: {err}"))
}
