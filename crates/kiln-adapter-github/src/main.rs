use kiln_adapter_github::profile::load_config;
use kiln_adapter_github::server::{open_store, runtime, serve};
use kiln_forge_shell::server_runtime::{
    ForgeCliCommand, ForgeCliSchema, cli_run_missing_error, format_run_status_json,
    parse_forge_cli_args, report_port_failure,
};
use kiln_provider_api::PortFailure;

const USAGE: &str = "usage: kiln-adapter-github --profile PROFILE.json\n       kiln-adapter-github status --profile PROFILE.json --run RUN_BLAKE3\n       kiln-adapter-github reconcile --profile PROFILE.json --run RUN_BLAKE3\n       kiln-adapter-github export --profile PROFILE.json --run RUN_BLAKE3 --output JOURNAL.json [--database-snapshot SNAPSHOT.sqlite]";

const CLI_SCHEMA: ForgeCliSchema = kiln_forge_shell::forge_cli_schema!(
    prefix: "github",
    display_name: "GitHub",
    usage: USAGE,
);

fn run() -> Result<(), PortFailure> {
    match parse_forge_cli_args(&CLI_SCHEMA, std::env::args().skip(1))? {
        ForgeCliCommand::Help => {
            println!("{USAGE}");
            Ok(())
        }
        ForgeCliCommand::Serve { profile } => serve(load_config(&profile)?),
        ForgeCliCommand::Export {
            profile,
            run,
            output,
            database_snapshot,
        } => {
            let admitted = load_config(&profile)?;
            kiln_adapter_github::export::export_observation(
                &admitted,
                &profile,
                &run,
                &output,
                database_snapshot.as_deref(),
            )
        }
        ForgeCliCommand::Status { profile, run } => {
            let admitted = load_config(&profile)?;
            let record = open_store(&admitted)?
                .load(&run)?
                .ok_or_else(|| cli_run_missing_error(&CLI_SCHEMA))?;
            println!("{}", format_run_status_json(&CLI_SCHEMA, &record)?);
            Ok(())
        }
        ForgeCliCommand::Reconcile { profile, run } => {
            let admitted = load_config(&profile)?;
            let record = runtime(&admitted)?.reconcile_run(&run)?;
            println!("{}", format_run_status_json(&CLI_SCHEMA, &record)?);
            Ok(())
        }
    }
}

fn main() {
    kiln_adapter_github::status::run_internal_resolver_if_requested();
    if let Err(error) = run() {
        report_port_failure(&error);
        std::process::exit(1);
    }
}
