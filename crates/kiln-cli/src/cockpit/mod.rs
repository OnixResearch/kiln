//! Native terminal Steering Cockpit (`kiln cockpit`) with full support for
//! Rex's open terminal protocols:
//!
//! - **OSC 7501** (Program Status Protocol) — reports live fleet health,
//!   active workload, and per-host overload alerts to the host terminal AND
//!   parses OSC 7501 sequences emitted by coding agents inside Herdr panes.
//! - **OSC 7577** (Program Resume Protocol) — signs resume commands with
//!   `OSC7577_TOKEN` so Rex restores `kiln cockpit` at the exact `--url`,
//!   `--view`, and `--filter` after a terminal or host restart (clearing only
//!   on explicit user quit, never on `SIGHUP`/`SIGTERM`).
//!
//! Pure core state transitions and frame/protocol builders live separately from
//! the thin imperative HTTP + `crossterm` shell.

use std::io::IsTerminal;

pub(crate) mod core;
pub(crate) mod parse;
pub(crate) mod render;
pub(crate) mod shell;
pub(crate) mod sync;
#[cfg(test)]
mod tests;

/// Entrypoint for `kiln cockpit`.
pub(crate) fn run(
    arguments: impl Iterator<Item = String>,
    context: &crate::runtime::ProcessContext,
) -> i32 {
    let options = match core::args::decode_launch(arguments) {
        Ok(core::args::LaunchOutcome::Options(opts)) => opts,
        Ok(core::args::LaunchOutcome::Help) => {
            println!("{}", core::args::USAGE);
            return 0;
        }
        Err(message) => {
            eprintln!("kiln cockpit: {message}");
            eprintln!();
            eprintln!("{}", core::args::USAGE);
            return 2;
        }
    };

    let client = ureq::AgentBuilder::new()
        .timeout_connect(sync::http::REQUEST_TIMEOUT)
        .timeout_read(sync::http::REQUEST_TIMEOUT)
        .timeout_write(sync::http::REQUEST_TIMEOUT)
        .build();

    let url = options
        .url
        .clone()
        .unwrap_or_else(|| sync::http::resolve_default_url(&client));

    if options.is_once || !std::io::stdout().is_terminal() {
        let (snap, drift_map, extras) = sync::fetch::snapshot_bundle(&client, &url, context.clock);
        print!(
            "{}",
            render::plain::format_snapshot_full(&url, &snap, &drift_map, &extras)
        );
        return i32::from(snap.error.is_some());
    }

    match shell::live::runner::run_interactive(&client, &options, &url, context) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("kiln cockpit: {err}");
            1
        }
    }
}
