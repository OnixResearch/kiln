//! Swarm subcommand routing.

mod board;
mod manage;
mod ops;

// r[impl kiln.fleet.swarm.surface]
pub(super) fn handle(arguments: &[String]) -> Result<i32, super::args::Usage> {
    let Some((sub, rest)) = arguments.split_first() else {
        return Err(super::args::Usage("swarm requires a subcommand".into()));
    };
    match sub.as_str() {
        "list" => manage::list(rest),
        "status" => manage::status(rest),
        "create" => manage::create(rest),
        "spawn" => manage::spawn(rest),
        "member-state" => manage::member_state(rest),
        "post" => board::post_entry(rest),
        "read" => board::read_entries(rest),
        "verdict" => ops::verdict(rest),
        "watchdog" => ops::watchdog(rest),
        "failover" => ops::failover(rest),
        "graph" => ops::graph(rest),
        other => Err(super::args::Usage(format!(
            "unknown swarm subcommand {other}"
        ))),
    }
}
