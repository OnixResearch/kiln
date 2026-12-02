//! OSC 7501 status derivation, captured-pane status summarization, and OSC 7577 resume output.

use std::io::Write;

pub(crate) const APP_ID: &str = "kiln-cockpit";

const MAX_PROGRESS_PCT: u64 = 100;
const MAX_PROGRESS_U8: u8 = 100;

#[derive(Clone, Copy, Debug)]
pub(crate) struct ResumeTarget<'a> {
    pub(crate) token: Option<&'a str>,
    pub(crate) pid: u32,
    pub(crate) program: &'a str,
    pub(crate) cwd: Option<&'a str>,
    pub(crate) now_secs: u64,
}

fn build_overload_report(
    machine: &kiln_ui_core::fleet_snapshot::MachineSnapshot,
) -> (String, kiln_ui_core::terminal_protocol::ProgramStatusReport) {
    let seg = kiln_ui_core::terminal_protocol::sanitize_osc7501_segment(&machine.name);
    let id = format!("machine/{seg}");
    let cpu = machine.cpu_pct.unwrap_or(0);
    let mem = machine.mem_pct.unwrap_or(0);
    let progress = u8::try_from(cpu.min(MAX_PROGRESS_PCT)).unwrap_or(MAX_PROGRESS_U8);
    let report = kiln_ui_core::terminal_protocol::ProgramStatusReport {
        state: kiln_ui_core::terminal_protocol::ProgramState::Blocked,
        id: Some(id.clone()),
        kind: Some(kiln_ui_core::terminal_protocol::BlockedKind::Permission),
        progress: Some(progress),
        app: None,
        title: Some(machine.name.clone()),
        msg: Some(format!("CPU {cpu}% · RAM {mem}% · overloaded")),
    };
    (id, report)
}

fn build_root_report(
    snapshot: &kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    alert_count: usize,
) -> kiln_ui_core::terminal_protocol::ProgramStatusReport {
    if let Some(err) = &snapshot.error {
        return kiln_ui_core::terminal_protocol::ProgramStatusReport::root(
            kiln_ui_core::terminal_protocol::ProgramState::Error,
            APP_ID,
            Some(err),
        );
    }
    if alert_count > 0 {
        return kiln_ui_core::terminal_protocol::ProgramStatusReport {
            state: kiln_ui_core::terminal_protocol::ProgramState::Blocked,
            id: None,
            kind: Some(kiln_ui_core::terminal_protocol::BlockedKind::Permission),
            progress: None,
            app: Some(APP_ID.to_owned()),
            title: None,
            msg: Some(format!(
                "{alert_count} host(s) overloaded · {} claims · {} work · dispatch {}",
                snapshot.claims.len(),
                snapshot.work.len(),
                snapshot.dispatch_state
            )),
        };
    }
    if !snapshot.claims.is_empty() {
        return kiln_ui_core::terminal_protocol::ProgramStatusReport::root(
            kiln_ui_core::terminal_protocol::ProgramState::Working,
            APP_ID,
            Some(&format!(
                "{} machines · {} claims · {} work · dispatch {}",
                snapshot.machines.len(),
                snapshot.claims.len(),
                snapshot.work.len(),
                snapshot.dispatch_state
            )),
        );
    }
    kiln_ui_core::terminal_protocol::ProgramStatusReport::root(
        kiln_ui_core::terminal_protocol::ProgramState::Idle,
        APP_ID,
        Some(&format!(
            "{} machines healthy · dispatch {}",
            snapshot.machines.len(),
            snapshot.dispatch_state
        )),
    )
}

/// Pure function deriving OSC 7501 root and per-host child status reports from
/// the latest observed fleet snapshot, clearing recovered host alerts.
#[must_use]
pub(crate) fn compute_status_reports(
    snapshot: &kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    previous_alerts: &std::collections::BTreeSet<String>,
) -> (
    Vec<kiln_ui_core::terminal_protocol::ProgramStatusReport>,
    std::collections::BTreeSet<String>,
) {
    let child_cap = snapshot
        .machines
        .len()
        .saturating_add(previous_alerts.len());
    let mut children = Vec::with_capacity(child_cap);
    let mut next_alerts = std::collections::BTreeSet::new();

    for machine in &snapshot.machines {
        if machine.overloaded {
            let (id, report) = build_overload_report(machine);
            let _inserted = next_alerts.insert(id);
            children.push(report);
        }
    }

    for stale in previous_alerts {
        if !next_alerts.contains(stale) {
            children.push(kiln_ui_core::terminal_protocol::ProgramStatusReport::clear(
                Some(stale),
            ));
        }
    }

    let root = build_root_report(snapshot, next_alerts.len());
    let mut reports = Vec::with_capacity(children.len().saturating_add(1));
    reports.push(root);
    reports.extend(children);
    (reports, next_alerts)
}

const MAX_PANE_STATUS_RECORDS: usize = 256;
const MAX_APP_ANCESTOR_DEPTH: usize = 64;

struct PaneStatusStore {
    tick: u64,
    records: std::collections::BTreeMap<
        String,
        (u64, kiln_ui_core::terminal_protocol::ProgramStatusReport),
    >,
}

impl PaneStatusStore {
    fn new() -> Self {
        Self {
            tick: 0,
            records: std::collections::BTreeMap::new(),
        }
    }

    fn apply(&mut self, report: kiln_ui_core::terminal_protocol::ProgramStatusReport) {
        self.tick = self.tick.saturating_add(1);
        if report.state == kiln_ui_core::terminal_protocol::ProgramState::Clear {
            match report.id.as_deref() {
                None => self.records.clear(),
                Some(target) => {
                    let prefix = format!("{target}/");
                    self.records
                        .retain(|key, _| key != target && !key.starts_with(&prefix));
                }
            }
            return;
        }
        let key = report.id.clone().unwrap_or_default();
        if !self.records.contains_key(&key)
            && self.records.len() >= MAX_PANE_STATUS_RECORDS
            && let Some(oldest_key) = self
                .records
                .iter()
                .min_by_key(|(_, (ts, _))| *ts)
                .map(|(existing, _)| existing.clone())
        {
            self.records.remove(&oldest_key);
        }
        self.records.insert(key, (self.tick, report));
    }

    fn effective_app(&self, id: Option<&str>) -> Option<&str> {
        let mut cursor = id.unwrap_or("");
        for _ in 0..MAX_APP_ANCESTOR_DEPTH {
            if let Some((_, rec)) = self.records.get(cursor)
                && let Some(app) = rec.app.as_deref()
            {
                return Some(app);
            }
            if cursor.is_empty() {
                return None;
            }
            cursor = cursor.rsplit_once('/').map_or("", |(parent, _)| parent);
        }
        None
    }
}

/// Pure function extracting and summarizing OSC 7501 status records embedded in
/// captured terminal pane text.
#[must_use]
pub(crate) fn summarize_pane_status(raw_capture: &str) -> Option<String> {
    let events = kiln_ui_core::terminal_protocol::extract_osc7501_sequences(raw_capture);
    if events.is_empty() {
        return None;
    }
    let mut store = PaneStatusStore::new();
    for event in events {
        store.apply(event);
    }
    if store.records.is_empty() {
        return Some("OSC 7501: cleared".to_owned());
    }
    let parts: Vec<String> = store
        .records
        .values()
        .map(|(_, rec)| {
            let app = store.effective_app(rec.id.as_deref()).unwrap_or("agent");
            match rec.msg.as_deref() {
                Some(msg) if !msg.is_empty() => format!("{app}:{} ({msg})", rec.state.as_str()),
                _ => format!("{app}:{}", rec.state.as_str()),
            }
        })
        .collect();
    Some(format!("OSC 7501: {}", parts.join(" | ")))
}

pub(crate) fn emit_resume(
    stdout: &mut std::io::Stdout,
    state: &crate::cockpit::core::store::UiState,
    target: &ResumeTarget<'_>,
) -> std::io::Result<()> {
    let Some(token) = target.token else {
        return Ok(());
    };
    let report = kiln_ui_core::terminal_protocol::ProgramResumeReport {
        pid: target.pid,
        time: target.now_secs,
        action: kiln_ui_core::terminal_protocol::ProgramResumeAction::Resume {
            argv: crate::cockpit::core::args::resume_argv(
                target.program,
                &state.url,
                state.view,
                &state.filter,
            ),
            cwd: target.cwd.map(str::to_owned),
        },
    };
    if let Ok(seq) = report.encode(token) {
        stdout.write_all(seq.as_bytes())?;
        stdout.flush()?;
    }
    Ok(())
}

pub(crate) fn emit_quit_clear(
    stdout: &mut std::io::Stdout,
    token: Option<&str>,
    pid: u32,
    now_secs: u64,
) -> std::io::Result<()> {
    if let Ok(clear_status) =
        kiln_ui_core::terminal_protocol::ProgramStatusReport::clear(None).encode()
    {
        stdout.write_all(clear_status.as_bytes())?;
    }
    if let Some(tok) = token {
        let clear_resume = kiln_ui_core::terminal_protocol::ProgramResumeReport {
            pid,
            time: now_secs,
            action: kiln_ui_core::terminal_protocol::ProgramResumeAction::Clear,
        };
        if let Ok(seq) = clear_resume.encode(tok) {
            stdout.write_all(seq.as_bytes())?;
        }
    }
    stdout.flush()
}
