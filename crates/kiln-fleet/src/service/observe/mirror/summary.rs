//! Pure projection of Herdr Core terminal lists into closed per-host counts.

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct CoreHost {
    pub(crate) connected: bool,
    pub(crate) terminals: Option<usize>,
    pub(crate) statuses: Option<std::collections::BTreeMap<&'static str, usize>>,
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

fn terminal_alias(address: &str) -> Option<&str> {
    match address.split_once('/') {
        Some((alias, id)) if !alias.is_empty() && !id.is_empty() && !id.contains('/') => {
            Some(alias)
        }
        Some(_) => None,
        None if !address.is_empty() => Some(""),
        None => None,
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
        let Some(alias) = terminal_alias(term.address.as_ref()) else {
            continue;
        };
        let Some(CoreHost {
            terminals: Some(count),
            statuses: Some(statuses),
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
