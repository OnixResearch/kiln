//! Snapshot formatting for machines, finalizers, claims, work queue, and panes.

const INITIAL_SNAPSHOT_CAP: usize = 2_048;
const MAX_BADGES: usize = 4;
const MAX_FINALIZERS: usize = 8;
const MAX_CLAIMS: usize = 10;
const MAX_WORK_ITEMS: usize = 6;
const MAX_PANES: usize = 10;
const MAX_REASON_COLS: usize = 96;
const WORK_BREAKDOWN_BUCKETS: usize = 5;

fn clean(raw: &str) -> String {
    crate::cockpit::core::text::clean_inline(raw)
}

#[must_use]
pub(crate) fn machine_badges(machine: &kiln_ui_core::fleet_snapshot::MachineSnapshot) -> String {
    let mut badges = Vec::with_capacity(MAX_BADGES);
    if let Some(drift) = machine.drift_state.as_deref()
        && !drift.is_empty()
    {
        badges.push(format!("[{}]", drift.to_ascii_uppercase()));
    }
    if machine.pause_reason.is_some() {
        badges.push("[PAUSED]".to_owned());
    }
    if machine.taint_count > 0 {
        badges.push(format!("[taints={}]", machine.taint_count));
    }
    if machine.overloaded {
        badges.push("[OVERLOADED]".to_owned());
    }
    if badges.is_empty() {
        String::new()
    } else {
        format!(" {}", badges.join(" "))
    }
}

fn format_machine_pressure(machine: &kiln_ui_core::fleet_snapshot::MachineSnapshot) -> String {
    let bar = crate::cockpit::core::text::bar_gauge;
    match (machine.cpu_pct, machine.mem_pct, machine.gpu_pct) {
        (Some(cpu), Some(mem), Some(gpu)) => format!(
            "CPU {} {cpu:>3}% · RAM {} {mem:>3}% · GPU {gpu:>3}%",
            bar(cpu),
            bar(mem)
        ),
        (Some(cpu), Some(mem), None) => {
            format!("CPU {} {cpu:>3}% · RAM {} {mem:>3}%", bar(cpu), bar(mem))
        }
        _ => "no pressure sample".to_owned(),
    }
}

fn format_machines(
    snap: &kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    drift_map: &std::collections::BTreeMap<
        String,
        crate::cockpit::core::model::MachineDriftSummary,
    >,
) -> String {
    let mut out = String::from("MACHINES:\n");
    for machine in &snap.machines {
        let state = if machine.draining {
            "draining".to_owned()
        } else {
            clean(&machine.health)
        };
        out.push_str(&format!(
            "  - {:<18} {:<11} {}{}\n",
            clean(&machine.name),
            state,
            format_machine_pressure(machine),
            machine_badges(machine)
        ));
        if let Some(summary) = drift_map.get(&machine.name) {
            let cond = crate::cockpit::parse::drift::format_summary(summary);
            if !cond.is_empty() {
                out.push_str(&format!("      drift: {}\n", clean(&cond)));
            }
        }
    }
    out
}

fn format_finalizers(snap: &kiln_ui_core::fleet_snapshot::CockpitSnapshot) -> String {
    let active: Vec<_> = snap
        .finalizers
        .iter()
        .filter(|fin| fin.phase != "terminal")
        .collect();
    if active.is_empty() {
        return String::new();
    }
    let mut out = String::from("FINALIZERS:\n");
    for fin in active.iter().take(MAX_FINALIZERS) {
        let detail = fin
            .stuck_key
            .as_deref()
            .map_or_else(String::new, |key| format!(" stuck={}", clean(key)));
        out.push_str(&format!(
            "  - {} [{}] pending={}{detail}\n",
            clean(&fin.attempt),
            clean(&fin.phase),
            fin.pending_count,
        ));
    }
    out
}

fn format_claims(snap: &kiln_ui_core::fleet_snapshot::CockpitSnapshot) -> String {
    if snap.claims.is_empty() {
        return String::new();
    }
    let mut out = String::from("CLAIMS:\n");
    for claim in snap.claims.iter().take(MAX_CLAIMS) {
        out.push_str(&format!(
            "  - {} ({}, fence {}) — {}\n",
            clean(&claim.scope),
            clean(&claim.holder),
            claim.fence,
            clean(&claim.purpose)
        ));
    }
    if snap.claims.len() > MAX_CLAIMS {
        let extra = snap.claims.len().saturating_sub(MAX_CLAIMS);
        out.push_str(&format!("  ... (+{extra} more claims)\n"));
    }
    out
}

const fn work_status_tag(item: &kiln_ui_core::fleet_snapshot::WorkSnapshot) -> &'static str {
    if item.blocked {
        return "BLOCKED";
    }
    if item.exhausted {
        return "EXHAUST";
    }
    if item.deferral_reason.is_some() {
        return "DEFERRED";
    }
    if item.interactive {
        return "INTERACT";
    }
    "READY"
}

fn work_breakdown_line(work: &[kiln_ui_core::fleet_snapshot::WorkSnapshot]) -> String {
    let (mut ready, mut interactive, mut deferred, mut blocked, mut exhausted) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    for item in work {
        match work_status_tag(item) {
            "BLOCKED" => blocked = blocked.saturating_add(1),
            "EXHAUST" => exhausted = exhausted.saturating_add(1),
            "DEFERRED" => deferred = deferred.saturating_add(1),
            "INTERACT" => interactive = interactive.saturating_add(1),
            _ => ready = ready.saturating_add(1),
        }
    }
    let mut parts = Vec::with_capacity(WORK_BREAKDOWN_BUCKETS);
    parts.push(format!("ready: {ready}"));
    parts.push(format!("deferred: {deferred}"));
    if interactive > 0 {
        parts.push(format!("interactive: {interactive}"));
    }
    if blocked > 0 {
        parts.push(format!("blocked: {blocked}"));
    }
    if exhausted > 0 {
        parts.push(format!("exhausted: {exhausted}"));
    }
    format!("WORK QUEUE: ({})\n", parts.join(", "))
}

fn work_reason_suffix(deferral_reason: Option<&str>) -> String {
    deferral_reason
        .map(clean)
        .filter(|reason| !reason.is_empty())
        .map_or_else(String::new, |reason| {
            let trimmed = crate::cockpit::core::text::truncate_to_width(&reason, MAX_REASON_COLS);
            format!(" ({trimmed})")
        })
}

fn format_work(snap: &kiln_ui_core::fleet_snapshot::CockpitSnapshot) -> String {
    if snap.work.is_empty() {
        return String::new();
    }
    let mut out = work_breakdown_line(&snap.work);
    for item in snap.work.iter().take(MAX_WORK_ITEMS) {
        let tag = work_status_tag(item);
        let src = if item.source_kind.trim().is_empty() {
            String::new()
        } else {
            format!(" [{}]", clean(&item.source_kind))
        };
        let reason = work_reason_suffix(item.deferral_reason.as_deref());
        out.push_str(&format!(
            "  - [p{:<2} {tag}] {} — {}{src}{reason}\n",
            item.priority,
            clean(&item.repository),
            clean(&item.title)
        ));
    }
    if snap.work.len() > MAX_WORK_ITEMS {
        let extra = snap.work.len().saturating_sub(MAX_WORK_ITEMS);
        out.push_str(&format!("  ... (+{extra} more work items)\n"));
    }
    out
}

fn format_panes(snap: &kiln_ui_core::fleet_snapshot::CockpitSnapshot) -> String {
    if snap.panes.is_empty() {
        return String::new();
    }
    let mut out = String::from("PANES:\n");
    for pane in snap.panes.iter().take(MAX_PANES) {
        out.push_str(&format!(
            "  - {}:{} [{}] {}\n",
            clean(&pane.machine),
            clean(&pane.pane_id),
            clean(&pane.command),
            clean(&pane.title)
        ));
    }
    if snap.panes.len() > MAX_PANES {
        let extra = snap.panes.len().saturating_sub(MAX_PANES);
        out.push_str(&format!("  ... (+{extra} more panes)\n"));
    }
    out
}

#[must_use]
pub(crate) fn format_snapshot_with_drift(
    url: &str,
    snap: &kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    drift_map: &std::collections::BTreeMap<
        String,
        crate::cockpit::core::model::MachineDriftSummary,
    >,
) -> String {
    let mut out = String::with_capacity(INITIAL_SNAPSHOT_CAP);
    let active_fin = snap
        .finalizers
        .iter()
        .filter(|fin| fin.phase != "terminal")
        .count();
    out.push_str(&format!(
        "KILN STEERING COCKPIT ({}) · dispatch: {} · rv: {} · claims: {} · work: {} · panes: {} · finalizers: {active_fin}\n",
        clean(url),
        clean(&snap.dispatch_state),
        snap.head_rv,
        snap.claims.len(),
        snap.work.len(),
        snap.panes.len(),
    ));
    if let Some(err) = &snap.error {
        out.push_str(&format!("ERROR: {}\n", clean(err)));
        return out;
    }
    out.push_str(&format_machines(snap, drift_map));
    out.push_str(&format_finalizers(snap));
    out.push_str(&format_claims(snap));
    out.push_str(&format_work(snap));
    out.push_str(&format_panes(snap));
    out
}
