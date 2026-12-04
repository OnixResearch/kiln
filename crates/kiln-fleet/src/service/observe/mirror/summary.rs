//! Pure projection of Herdr Core terminal lists into closed per-host counts and
//! sanitized `WireHerdrPane` snapshots carrying full OSC 7501 & process telemetry.

const MAX_PANES_PER_HOST: usize = 256;
const MAX_LABEL_BYTES: usize = 64;
const MAX_PATH_BYTES: usize = 512;
const MAX_TITLE_BYTES: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct CoreHost {
    pub(crate) connected: bool,
    pub(crate) terminals: Option<usize>,
    pub(crate) statuses: Option<std::collections::BTreeMap<&'static str, usize>>,
    #[serde(skip_serializing)]
    pub(crate) panes: Vec<kiln_fleet_core::wire_types::WireHerdrPane>,
}

impl CoreHost {
    pub(super) fn new(is_connected: bool) -> Self {
        Self {
            connected: is_connected,
            terminals: is_connected.then_some(0),
            statuses: is_connected.then(|| {
                std::collections::BTreeMap::from([
                    ("idle", 0),
                    ("working", 0),
                    ("done", 0),
                    ("blocked", 0),
                    ("error", 0),
                    ("unknown", 0),
                ])
            }),
            panes: Vec::new(),
        }
    }
}

fn initialize_hosts<'a>(
    list: &super::wire::TerminalList<'_>,
    aliases: &'a std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<&'a str, CoreHost> {
    let machines: std::collections::BTreeMap<&str, bool> = list
        .machines
        .iter()
        .map(|machine| {
            (
                machine.name.as_ref(),
                matches!(machine.state, super::wire::MachineState::Connected),
            )
        })
        .collect();
    let mut hosts = std::collections::BTreeMap::new();
    for alias in aliases.values().map(String::as_str) {
        let connection_state = if alias.is_empty() {
            Some(true)
        } else {
            machines.get(alias).copied()
        };
        if let Some(is_connected) = connection_state {
            hosts
                .entry(alias)
                .or_insert_with(|| CoreHost::new(is_connected));
        }
    }
    hosts
}

fn terminal_alias_and_id(address: &str) -> Option<(&str, &str)> {
    match address.split_once('/') {
        Some((alias, id)) if !alias.is_empty() && !id.is_empty() && !id.contains('/') => {
            Some((alias, id))
        }
        Some(_) => None,
        None if !address.is_empty() => Some(("", address)),
        None => None,
    }
}

fn sanitize_text(raw: Option<&str>, max_bytes: usize) -> Option<String> {
    let raw = raw?;
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    for ch in raw.chars() {
        if ch.is_control() {
            continue;
        }
        if out.len().saturating_add(ch.len_utf8()) > max_bytes {
            break;
        }
        out.push(ch);
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn slug_segment(raw: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(31));
    let mut last_dash = false;
    for ch in raw.chars() {
        let mapped = if ch.is_ascii_alphanumeric() {
            last_dash = false;
            Some(ch.to_ascii_lowercase())
        } else if !last_dash && !out.is_empty() {
            last_dash = true;
            Some('-')
        } else {
            None
        };
        if let Some(c) = mapped {
            if out.len() >= 31 {
                break;
            }
            out.push(c);
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn derive_workspace_and_tab(where_label: Option<&str>) -> (String, String) {
    let Some(raw) = where_label.map(str::trim).filter(|s| !s.is_empty()) else {
        return ("hc".to_owned(), "hc:t1".to_owned());
    };
    let (ws_raw, tab_raw) = raw.split_once('/').unwrap_or((raw, "t1"));
    let ws = slug_segment(ws_raw, "hc");
    let tab = slug_segment(tab_raw, "t1");
    (ws.clone(), format!("{ws}:{tab}"))
}

fn parse_seen_and_unseen(
    raw_seen: Option<&str>,
    turn: Option<u64>,
) -> (Option<bool>, Option<u64>) {
    let Some(trimmed) = raw_seen.map(str::trim).filter(|s| !s.is_empty()) else {
        return (None, None);
    };
    if trimmed == "true" {
        return (Some(true), Some(0));
    }
    if trimmed == "false" {
        return (Some(false), None);
    }
    let Ok(seen_turn) = trimmed.parse::<u64>() else {
        return (None, None);
    };
    match turn {
        Some(cur) => (Some(seen_turn >= cur), Some(cur.saturating_sub(seen_turn))),
        None => (Some(seen_turn > 0), None),
    }
}

fn project_wire_pane(
    local_id: &str,
    term: &super::wire::Terminal<'_>,
) -> kiln_fleet_core::wire_types::WireHerdrPane {
    let where_label = term.labels.get("where").map(String::as_str);
    let (workspace_id, tab_id) = derive_workspace_and_tab(where_label);
    let fg_name = term.foreground.as_ref().and_then(|fg| fg.name.as_deref());
    let fg_cwd = term.foreground.as_ref().and_then(|fg| fg.cwd.as_deref());
    let agent = sanitize_text(
        term.status
            .as_ref()
            .and_then(|st| st.app.as_deref())
            .or(fg_name),
        MAX_LABEL_BYTES,
    );
    let agent_status = term
        .status
        .as_ref()
        .map(|st| st.state.label().to_owned());
    let (seen, unseen_turns) =
        parse_seen_and_unseen(term.labels.get("herdr.seen").map(String::as_str), term.turn);
    let title_candidate = term
        .status
        .as_ref()
        .and_then(|st| st.title.as_deref())
        .or(term.title.as_deref())
        .or(where_label)
        .or(term.name.as_deref());
    kiln_fleet_core::wire_types::WireHerdrPane {
        pane_id: local_id.to_owned(),
        workspace_id,
        tab_id,
        agent_status,
        agent,
        name: sanitize_text(term.name.as_deref(), MAX_LABEL_BYTES),
        pane_label: sanitize_text(where_label, MAX_LABEL_BYTES),
        cwd: sanitize_text(term.cwd.as_deref(), MAX_PATH_BYTES),
        foreground_cwd: sanitize_text(fg_cwd.or(term.cwd.as_deref()), MAX_PATH_BYTES),
        focused: None,
        seen,
        terminal_title_stripped: sanitize_text(title_candidate, MAX_TITLE_BYTES),
        scroll: None,
        revision: term.turn,
        terminal_id: sanitize_text(Some(term.address.as_ref()), MAX_LABEL_BYTES),
        status_kind: sanitize_text(
            term.status.as_ref().and_then(|st| st.kind.as_deref()),
            MAX_LABEL_BYTES,
        ),
        status_msg: sanitize_text(
            term.status.as_ref().and_then(|st| st.msg.as_deref()),
            MAX_TITLE_BYTES,
        ),
        status_progress: term
            .status
            .as_ref()
            .and_then(|st| st.progress.map(|p| p.min(100))),
        status_ms: term.status_ms,
        turn: term.turn,
        unseen_turns,
        foreground_cmd: sanitize_text(fg_name, MAX_LABEL_BYTES),
        parent_pane_id: sanitize_text(term.parent.as_deref(), MAX_LABEL_BYTES),
        osc7501_reported: term.reported,
        backend: Some("hc".to_owned()),
        listening_ports: None,
        resume_program: None,
        status_records_count: None,
    }
}

fn tally_live_terminals(
    list: &super::wire::TerminalList<'_>,
    hosts: &mut std::collections::BTreeMap<&str, CoreHost>,
) {
    for term in &list.terminals {
        if !matches!(term.state, super::wire::Lifecycle::Live) {
            continue;
        }
        let Some((alias, local_id)) = terminal_alias_and_id(term.address.as_ref()) else {
            continue;
        };
        let Some(CoreHost {
            terminals: Some(count),
            statuses: Some(statuses),
            panes,
            ..
        }) = hosts.get_mut(alias)
        else {
            continue;
        };
        *count = count.saturating_add(1);
        let label = term
            .status
            .as_ref()
            .map_or("unknown", |status| status.state.label());
        let slot = statuses.entry(label).or_insert(0);
        *slot = slot.saturating_add(1);
        if panes.len() < MAX_PANES_PER_HOST {
            panes.push(project_wire_pane(local_id, term));
        }
    }
}

pub(super) fn project(
    list: super::wire::TerminalList<'_>,
    aliases: &std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, CoreHost> {
    let mut hosts = initialize_hosts(&list, aliases);
    tally_live_terminals(&list, &mut hosts);
    aliases
        .iter()
        .filter_map(|(label, alias)| {
            let host = hosts.get(alias.as_str())?;
            // Core can omit a timed-out remote list while still describing its
            // line as connected. Only a local zero is a confirmed empty list.
            let projected = if !alias.is_empty() && host.terminals == Some(0) {
                CoreHost::new(false)
            } else {
                host.clone()
            };
            Some((label.clone(), projected))
        })
        .collect()
}
