//! CLI argument parsing, view tabs, and OSC 7577 resume argv helpers.

pub(crate) const MAX_CLI_ARGS: usize = 64;

pub(crate) const USAGE: &str = "\
usage: kiln cockpit [options]

Native terminal Steering Cockpit for Kiln Factory (OSC 7501 + OSC 7577).

Options:
  --url, --server URL  Fleet or Console base URL (default: auto 127.0.0.1:8095 or https://kiln.blr.dev)
  --view VIEW          Initial view: machines|claims|work|panes|cairn|slurm|merge|egglog (default: machines)
  --filter TEXT        Initial live filter query (restored automatically by OSC 7577)
  --once               Fetch once, print snapshot to stdout, and exit
  --no-osc             Disable OSC 7501 / OSC 7577 terminal protocol emissions
  --help, -h           Show this help

Keys (interactive):
  1-8 / Tab / S-Tab    Switch view (Machines, Claims, Work, Panes, Cairn, Slurm, Merge, Egglog)
  j / k / Up / Down    Move selection
  PgUp / PgDn / ^U/^D  Page up / down (10 rows)
  g / G / Home / End   Jump to top / bottom of list
  /                    Live filter (Enter applies, Esc clears)
  d                    Drain or undrain selected machine (inline y/n confirm)
  P                    Pause or resume selected machine (inline y/n confirm)
  p                    Pause or resume fleet dispatch (inline y/n confirm)
  R / x                Renew (+30m) or release selected claim (inline y/n confirm)
  Enter                Capture selected Herdr pane & parse agent OSC 7501 status
  v / a / t            [Cairn] Toggle Projects/Changes (v), cycle agent (a), cycle partition (t)
  S / D / L            [Cairn] Sync all Cairns (S), Dry-run Slurm DAG (D), Launch Slurm DAG (L)
  m / F                [Merge] Pause/Resume merge train (m), Flush batch (F)
  e / E                Run Egglog self-check (e) or repo .kiln/egglog-*.json check (E)
  r                    Refresh immediately
  ?                    Toggle command legend
  q / Ctrl-C           Quit cleanly (clears OSC 7501 + OSC 7577 records)";

/// Active tab inside the native terminal interface (`1`..`8`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum Tab {
    Machines,
    Claims,
    Work,
    Panes,
    Cairn,
    Slurm,
    Merge,
    Egglog,
}

impl Tab {
    #[cfg(test)]
    pub(crate) const ALL: [Self; 8] = [
        Self::Machines,
        Self::Claims,
        Self::Work,
        Self::Panes,
        Self::Cairn,
        Self::Slurm,
        Self::Merge,
        Self::Egglog,
    ];

    #[must_use]
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Machines => 0,
            Self::Claims => 1,
            Self::Work => 2,
            Self::Panes => 3,
            Self::Cairn => 4,
            Self::Slurm => 5,
            Self::Merge => 6,
            Self::Egglog => 7,
        }
    }

    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Machines => "machines",
            Self::Claims => "claims",
            Self::Work => "work",
            Self::Panes => "panes",
            Self::Cairn => "cairn",
            Self::Slurm => "slurm",
            Self::Merge => "merge",
            Self::Egglog => "egglog",
        }
    }

    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "machines" => Ok(Self::Machines),
            "claims" => Ok(Self::Claims),
            "work" => Ok(Self::Work),
            "panes" => Ok(Self::Panes),
            "cairn" | "projects" => Ok(Self::Cairn),
            "slurm" => Ok(Self::Slurm),
            "merge" | "merge_queue" | "merge-queue" | "merge_train" => Ok(Self::Merge),
            "egglog" => Ok(Self::Egglog),
            other => Err(format!(
                "unknown view '{other}' (expected machines, claims, work, panes, cairn, slurm, merge, or egglog)"
            )),
        }
    }

    #[must_use]
    pub(crate) const fn next(self) -> Self {
        match self {
            Self::Machines => Self::Claims,
            Self::Claims => Self::Work,
            Self::Work => Self::Panes,
            Self::Panes => Self::Cairn,
            Self::Cairn => Self::Slurm,
            Self::Slurm => Self::Merge,
            Self::Merge => Self::Egglog,
            Self::Egglog => Self::Machines,
        }
    }

    #[must_use]
    pub(crate) const fn prev(self) -> Self {
        match self {
            Self::Machines => Self::Egglog,
            Self::Claims => Self::Machines,
            Self::Work => Self::Claims,
            Self::Panes => Self::Work,
            Self::Cairn => Self::Panes,
            Self::Slurm => Self::Cairn,
            Self::Merge => Self::Slurm,
            Self::Egglog => Self::Merge,
        }
    }
}

impl From<kiln_ui_core::fleet_snapshot::CockpitSection> for Tab {
    fn from(view: kiln_ui_core::fleet_snapshot::CockpitSection) -> Self {
        match view {
            kiln_ui_core::fleet_snapshot::CockpitSection::Machines => Self::Machines,
            kiln_ui_core::fleet_snapshot::CockpitSection::Claims => Self::Claims,
            kiln_ui_core::fleet_snapshot::CockpitSection::Work => Self::Work,
            kiln_ui_core::fleet_snapshot::CockpitSection::Panes => Self::Panes,
            kiln_ui_core::fleet_snapshot::CockpitSection::Egglog => Self::Egglog,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LaunchOptions {
    pub(crate) url: Option<String>,
    pub(crate) view: Tab,
    pub(crate) filter: String,
    pub(crate) is_once: bool,
    pub(crate) is_osc_enabled: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LaunchOutcome {
    Options(LaunchOptions),
    Help,
}

pub(crate) fn decode_launch(
    arguments: impl Iterator<Item = String>,
) -> Result<LaunchOutcome, String> {
    let mut url: Option<String> = None;
    let mut view = Tab::Machines;
    let mut filter = String::new();
    let mut is_once = false;
    let mut is_osc_enabled = true;
    let mut iter = arguments;
    for _ in 0..MAX_CLI_ARGS {
        let Some(arg) = iter.next() else {
            return Ok(LaunchOutcome::Options(LaunchOptions {
                url,
                view,
                filter,
                is_once,
                is_osc_enabled,
            }));
        };
        match arg.as_str() {
            "--help" | "-h" => return Ok(LaunchOutcome::Help),
            "--once" => is_once = true,
            "--no-osc" => is_osc_enabled = false,
            "--url" | "--server" => {
                let value = iter
                    .next()
                    .ok_or_else(|| format!("{arg} requires a URL argument"))?;
                url = Some(value.trim_end_matches('/').to_owned());
            }
            "--view" => {
                let value = iter.next().ok_or_else(|| {
                    "--view requires machines|claims|work|panes|cairn|slurm|merge|egglog".to_owned()
                })?;
                view = Tab::parse(&value)?;
            }
            "--filter" => {
                filter = iter
                    .next()
                    .ok_or_else(|| "--filter requires a text argument".to_owned())?;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Err(format!("too many arguments (limit {MAX_CLI_ARGS})"))
}

#[must_use]
pub(crate) fn resume_argv(program: &str, url: &str, view: Tab, filter: &str) -> Vec<String> {
    let mut argv = Vec::with_capacity(8);
    argv.push(program.to_owned());
    argv.push("cockpit".to_owned());
    argv.push("--url".to_owned());
    argv.push(url.to_owned());
    argv.push("--view".to_owned());
    argv.push(view.as_str().to_owned());
    if !filter.is_empty() {
        argv.push("--filter".to_owned());
        argv.push(filter.to_owned());
    }
    argv
}

#[cfg(test)]
#[must_use]
pub(crate) fn resume_argv_for_section(
    program: &str,
    url: &str,
    view: kiln_ui_core::fleet_snapshot::CockpitSection,
    filter: &str,
) -> Vec<String> {
    resume_argv(program, url, view.into(), filter)
}

#[must_use]
pub(crate) fn resolve_resume_program(context: &crate::runtime::ProcessContext) -> String {
    if let Some(arg0) = context.arg0.as_deref()
        && arg0 == "kiln"
    {
        return arg0.to_owned();
    }
    context
        .current_exe
        .as_deref()
        .and_then(std::path::Path::to_str)
        .filter(|path| path.starts_with('/'))
        .map_or_else(|| "kiln".to_owned(), str::to_owned)
}
