mod cockpit;
mod dashboard;
mod dispatch;
mod doctor;
mod evidence;
mod init;
mod mantle;
mod microvm_gate;
mod nativegit;
mod qualification;
mod runtime;
mod ship;

const COMMAND_DEMO: &str = "demo";
const COMMAND_INIT: &str = "init";
const COMMAND_DOCTOR: &str = "doctor";
const COMMAND_CHECK: &str = "check";
const COMMAND_SERVE: &str = "serve";
const COMMAND_FLEET: &str = "fleet";
const COMMAND_CI: &str = "ci";
const COMMAND_MANTLE: &str = "mantle";
const COMMAND_SHIP: &str = "ship";
const COMMAND_MICROVM_GATE: &str = "microvm-gate";
const COMMAND_EVIDENCE: &str = "evidence";
const COMMAND_HOST_QUALIFY: &str = "host-qualify";
const COMMAND_COCKPIT: &str = "cockpit";
const COMMAND_DASHBOARD: &str = "dashboard";
const COMMAND_NATIVE_GIT: &str = "native-git";
pub(crate) const COMMAND_NATIVE_GIT_WORKER: &str = "__native-git-worker";
const COMMAND_HELP: &str = "help";
const FLAG_HELP: &str = "--help";
const FLAG_HELP_SHORT: &str = "-h";
const FLAG_VERSION: &str = "--version";
const FLAG_VERSION_SHORT: &str = "-V";
/// The line a version request prints: the binary name and the package version.
const VERSION: &str = concat!("kiln ", env!("CARGO_PKG_VERSION"));
/// The usage text of the operator CLI. It names every accepted command.
const USAGE: &str = "\
usage: kiln <command> [arguments]

Factory & Web Console:
  init --repo PATH --out DIR [--project ID]
      generate a minimal, self-contained local workspace (kiln.json,
      service.json, access.json, sources.json, START_HERE.txt) for a local Git repository
  doctor [--config PATH] [--json]
      validate a kiln.json workspace configuration and inspect local tool availability
  check --config PATH | --profile PATH [...]
      validate workspace or service configuration without starting the server
  serve --config PATH | --profile PATH [...]
      start the local HTTPS Factory OS web console

Fleet & CI:
  fleet [arguments]
      multi-machine claims & agent dispatch (delegates to kiln-fleet)
  ci --profile PATH --identity BLAKE3 <subcommand> [arguments]
      explicit, profile-pinned HTTPS developer CI client
  mantle <doctor|build> [options]
      run live Mantle host preflight or sandboxed builds via kiln-adapter-mantle
  ship <service> --store-path </mantle/store/...> --binary-blake3 <64-hex> --host <host> [options]
      plan, verify, and atomically stage a Nix-free Mantle service bundle deployment
  cockpit [--url URL] [--view machines|claims|work|panes|egglog] [--filter TEXT] [--once]
      launch the native terminal Steering Cockpit (OSC 7501 + OSC 7577)
  dashboard --journal PATH --profile PATH
      render the read-only dashboard; `kiln dashboard --help` lists every option

Verification & Core:
  demo
      commit one StartRun command to an in-memory journal and print the state;
      contacts no provider
  evidence INPUT OUTPUT
      write the JSON object INPUT to OUTPUT with its BLAKE3 receipt_hash and
      print the hash
  host-qualify COHORT RECEIPT ARTIFACT_ROOT
      check a host qualification receipt and its retained artifacts against
      the expected cohort
  microvm-gate CLOSURE_PATH [--host HOST] [--coordinator] [--audit-json PATH] [--json]
      validate a NixOS system closure path and evaluate pre-deploy microVM boot audits
  native-git qualify --request PATH --enrollment PATH --service-profile PATH --review-profile PATH --execute
      perform one explicitly authorized guarded native-Git delivery;
      no PR creation or force-push
  native-git lifecycle-receipt --request PATH --enrollment PATH --service-profile PATH --review-profile PATH --repository PATH --report PATH
      retain exact native Cairn lifecycle evidence without remote mutation

  help, --help, -h
      print this text
  --version, -V
      print the version

related binaries:
  kiln-web-service   web console & local CI (`check`, `serve`, `ci`)
  kiln-fleet         multi-machine claims & agent dispatch
  kiln-implementer   automated implementation ledger
  kiln-dashboard     standalone terminal/HTML dashboard report";
const QUALIFICATION_USAGE: &str = "usage: kiln host-qualify COHORT RECEIPT ARTIFACT_ROOT";
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

// r[impl kiln.cli.help]
// r[impl kiln.cli.help.scenario.help]
// r[impl kiln.cli.help.scenario.refused]
// r[impl kiln.cli.version]
// r[impl kiln.cli.version.scenario.version]
// r[impl kiln.cli.version.scenario.refused]
#[allow(
    unknown_lints,
    ambient_env,
    ambient_clock,
    ambient_random,
    reason = "the binary composition root captures process env and injects system clock and entropy handles once"
)]
fn main() {
    static WEB_BOOT: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let _is_boot_set = WEB_BOOT.set(std::time::Instant::now()).is_ok();
    kiln_web_service::host::install(kiln_web_service::host::Caps {
        clock: kiln_web_service::host::Clock::from_fns(
            || match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
                Ok(duration) => duration
                    .as_secs()
                    .saturating_mul(1000)
                    .saturating_add(u64::from(duration.subsec_millis())),
                Err(_) => 0,
            },
            || match WEB_BOOT.get() {
                Some(start) => {
                    let elapsed = start.elapsed();
                    elapsed
                        .as_secs()
                        .saturating_mul(1000)
                        .saturating_add(u64::from(elapsed.subsec_millis()))
                }
                None => 0,
            },
        ),
        env: kiln_web_service::host::ProcessEnv::from_fns(
            |key| std::env::var_os(key),
            std::env::current_dir,
        ),
        entropy: kiln_web_service::host::Entropy::from_fn(|buf| {
            let mut file = std::fs::File::open("/dev/urandom")
                .map_err(|_| "system entropy unavailable".to_owned())?;
            <std::fs::File as std::io::Read>::read_exact(&mut file, buf)
                .map_err(|_| "system entropy unavailable".to_owned())
        }),
    });

    // The streaming helper must retain non-UTF-8 reviewed command arguments.
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("stream-child")) {
        std::process::exit(kiln_web_service::worker::stream_child_main(
            std::env::args_os().skip(2),
        ));
    }

    let mut arguments = std::env::args();
    let arg0 = arguments.next();
    let context = runtime::ProcessContext {
        arg0,
        current_exe: std::env::current_exe().ok(),
        current_dir: std::env::current_dir().map_err(|error| error.to_string()),
        path_var: std::env::var_os("PATH"),
        osc7577_token: std::env::var(kiln_ui_core::terminal_protocol::OSC_7577_TOKEN_ENV)
            .ok()
            .filter(|value| !value.is_empty()),
        mantle_store: std::env::var_os("KILN_MANTLE_STORE")
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from),
        mantle_state: std::env::var_os("KILN_MANTLE_STATE")
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from),
        clock: runtime::Clock {
            now_instant: std::time::Instant::now,
            now_system: std::time::SystemTime::now,
        },
    };
    run_cli(arguments, &context);
}

fn run_cli(mut arguments: impl Iterator<Item = String>, context: &runtime::ProcessContext) {
    let Some(command) = arguments.next() else {
        fail(USAGE, EXIT_USAGE);
    };
    let result = match command.as_str() {
        COMMAND_HELP | FLAG_HELP | FLAG_HELP_SHORT => {
            answer(arguments, USAGE);
            return;
        }
        FLAG_VERSION | FLAG_VERSION_SHORT => {
            answer(arguments, VERSION);
            return;
        }
        COMMAND_DEMO => evidence::demo(),
        COMMAND_INIT => match init::run(arguments, context) {
            Ok(output) => Ok(output),
            Err(init::Error::Usage(usage)) => fail(&usage, EXIT_USAGE),
            Err(init::Error::Failed(message)) => Err(message),
        },
        COMMAND_DOCTOR => std::process::exit(doctor::run(arguments, context)),
        COMMAND_CHECK | COMMAND_SERVE => {
            std::process::exit(kiln_web_service::workspace_config::run_service_cli(
                &command, arguments,
            ));
        }
        COMMAND_FLEET => run_fleet(arguments, context),
        COMMAND_CI => run_ci(arguments),
        COMMAND_MANTLE => std::process::exit(mantle::run(arguments, context)),
        COMMAND_SHIP => std::process::exit(ship::run(arguments)),
        COMMAND_MICROVM_GATE => std::process::exit(microvm_gate::run(arguments)),
        COMMAND_EVIDENCE => run_evidence(arguments),
        COMMAND_HOST_QUALIFY => run_host_qualify(arguments),
        COMMAND_COCKPIT => std::process::exit(cockpit::run(arguments, context)),
        COMMAND_DASHBOARD => std::process::exit(dashboard::run(arguments)),
        COMMAND_NATIVE_GIT => nativegit::supervise(arguments, context),
        COMMAND_NATIVE_GIT_WORKER => nativegit::worker_command(arguments),
        _ => Err(format!("unsupported command: {command}")),
    };
    match result {
        Ok(output) if !output.is_empty() => println!("{output}"),
        Ok(_) => {}
        Err(message) => fail(&message, EXIT_FAILURE),
    }
}

fn run_fleet(
    arguments: impl Iterator<Item = String>,
    context: &runtime::ProcessContext,
) -> Result<String, String> {
    let args: Vec<String> = arguments.collect();
    match dispatch::run_delegated(context.current_exe.as_deref(), "kiln-fleet", &args) {
        Ok(code) => std::process::exit(code),
        Err(message) => fail(&format!("kiln fleet: {message}"), EXIT_FAILURE),
    }
}

fn run_ci(arguments: impl Iterator<Item = String>) -> Result<String, String> {
    let args: Vec<String> = arguments.collect();
    let code = match kiln_web_service::developer::cli_main(&args) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("kiln ci: {message}");
            EXIT_FAILURE
        }
    };
    std::process::exit(code);
}

fn run_evidence(mut arguments: impl Iterator<Item = String>) -> Result<String, String> {
    let Some(input) = arguments.next() else {
        fail("usage: kiln evidence INPUT OUTPUT", EXIT_USAGE);
    };
    let Some(output) = arguments.next() else {
        fail("usage: kiln evidence INPUT OUTPUT", EXIT_USAGE);
    };
    evidence::generate(std::path::Path::new(&input), std::path::Path::new(&output))
}

fn run_host_qualify(mut arguments: impl Iterator<Item = String>) -> Result<String, String> {
    let Some(cohort) = arguments.next() else {
        fail(QUALIFICATION_USAGE, EXIT_USAGE);
    };
    let Some(receipt) = arguments.next() else {
        fail(QUALIFICATION_USAGE, EXIT_USAGE);
    };
    let Some(artifacts) = arguments.next() else {
        fail(QUALIFICATION_USAGE, EXIT_USAGE);
    };
    if arguments.next().is_some() {
        fail(QUALIFICATION_USAGE, EXIT_USAGE);
    }
    qualification::qualify(
        std::path::Path::new(&cohort),
        std::path::Path::new(&receipt),
        std::path::Path::new(&artifacts),
    )
}

fn fail(message: &str, code: i32) -> ! {
    eprintln!("{message}");
    std::process::exit(code);
}

/// Answers a request that takes no argument: prints `text`, or reports a usage
/// error when another argument follows.
fn answer(mut rest: impl Iterator<Item = String>, text: &str) {
    if rest.next().is_some() {
        fail(USAGE, EXIT_USAGE);
    }
    println!("{text}");
}
