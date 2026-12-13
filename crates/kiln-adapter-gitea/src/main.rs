use kiln_adapter_gitea::profile::load_config;
use kiln_adapter_gitea::server::{open_store, runtime, serve};
use kiln_forge_shell::server_runtime::{
    ForgeCliCommand, ForgeCliSchema, cli_arguments_error, cli_run_missing_error,
    format_run_status_json, parse_forge_cli_args, report_port_failure,
};
use kiln_provider_api::PortFailure;

const USAGE: &str = "usage: kiln-adapter-gitea --profile PROFILE.json\n       kiln-adapter-gitea status --profile PROFILE.json --run RUN_BLAKE3\n       kiln-adapter-gitea reconcile --profile PROFILE.json --run RUN_BLAKE3\n       kiln-adapter-gitea export --profile PROFILE.json --run RUN_BLAKE3 --output JOURNAL.json [--database-snapshot SNAPSHOT.sqlite]";

const CLI_SCHEMA: ForgeCliSchema = kiln_forge_shell::forge_cli_schema!(
    prefix: "gitea",
    display_name: "Gitea",
    usage: USAGE,
);

fn run() -> Result<(), PortFailure> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some(kiln_adapter_gitea::status::DNS_CHILD_ARGUMENT) {
        let parent = args
            .get(1)
            .and_then(|value| value.parse::<u32>().ok())
            .ok_or_else(|| cli_arguments_error(&CLI_SCHEMA))?;
        let destination = args
            .get(2)
            .ok_or_else(|| cli_arguments_error(&CLI_SCHEMA))?;
        if args.len() != 3 {
            return Err(cli_arguments_error(&CLI_SCHEMA));
        }
        std::process::exit(kiln_adapter_gitea::status::run_dns_child(
            parent,
            destination,
        ));
    }
    match parse_forge_cli_args(&CLI_SCHEMA, args)? {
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
            kiln_adapter_gitea::export::export_observation(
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
    if let Err(error) = run() {
        report_port_failure(&error);
        std::process::exit(1);
    }
}
