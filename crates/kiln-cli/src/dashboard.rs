//! The `kiln dashboard` operator subcommand.
//!
//! The subcommand drives the shared dashboard shell. It adds no view
//! vocabulary, no projection logic, and no authority: it forwards the operator
//! arguments to the dashboard shell and reports its result.

/// Run the dashboard subcommand over the remaining arguments.
///
/// The returned code is the process exit code.
// r[impl kiln.observe.dashboard.cli]
// r[impl kiln.observe.dashboard.cli.scenario.match]
pub(crate) fn run(arguments: impl Iterator<Item = String>) -> i32 {
    match kiln_dashboard::shell::parse_options(arguments) {
        Ok(kiln_dashboard::shell::Parsed::Options(options)) => {
            kiln_dashboard::shell::run(options, "kiln dashboard")
        }
        Ok(kiln_dashboard::shell::Parsed::Help) => {
            print!("{}", kiln_dashboard::shell::USAGE);
            0
        }
        Err(message) => {
            eprintln!("kiln dashboard: {message}");
            eprintln!();
            eprint!("{}", kiln_dashboard::shell::USAGE);
            2
        }
    }
}
