mod dispatch;
mod doctor;
mod evidence;
mod init;
mod mantle;
mod microvm_gate;
mod nativegit;
mod pool;
mod qualification;
mod runtime;
mod ship;

const COMMAND_DEMO: &str = "demo";
const COMMAND_INIT: &str = "init";
const COMMAND_DOCTOR: &str = "doctor";
const COMMAND_CHECK: &str = "check";
const COMMAND_SERVE: &str = "serve";
const COMMAND_FLEET: &str = "fleet";
const COMMAND_POOL: &str = "pool";
const COMMAND_CI: &str = "ci";
const COMMAND_MANTLE: &str = "mantle";
const COMMAND_SHIP: &str = "ship";
const COMMAND_MICROVM_GATE: &str = "microvm-gate";
const COMMAND_EVIDENCE: &str = "evidence";
const COMMAND_HOST_QUALIFY: &str = "host-qualify";
const COMMAND_NATIVE_GIT: &str = "native-git";
const COMMAND_DISK_GC: &str = "disk-gc";
const COMMAND_IROH_CONVERGE: &str = "iroh-converge";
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

Factory & Service API:
  init --repo PATH --out DIR [--project ID]
      generate a minimal, self-contained local workspace (kiln.json,
      service.json, access.json, sources.json, START_HERE.txt) for a local Git repository
  doctor [--config PATH] [--fleet-url URL] [--json] | doctor host <host> [--json] [--claims-url URL] [--user UID_OR_NAME]
      validate a kiln.json workspace configuration, inspect local tool availability,
      or run a 5-section forensic host diagnosis over SSH
  check --config PATH | --profile PATH [...]
      validate workspace or service configuration without starting the server
  serve --config PATH | --profile PATH [...]
      start the local HTTPS Factory API server

Fleet & CI:
  fleet [arguments]
      multi-machine claims & agent dispatch (delegates to kiln-fleet)
  pool <daemon|status|link|quarantine> [options]
      run, inspect, and manage the live Iroh QUIC zero-trust P2P Nix/Mantle builder pool
  ci --profile PATH --identity BLAKE3 <subcommand> [arguments]
      explicit, profile-pinned HTTPS developer CI client
  mantle <doctor|build> [options]
      run live Mantle host preflight or sandboxed builds via kiln-adapter-mantle
  ship <service> --store-path </mantle/store/...> --binary-blake3 <64-hex> --host <host> [options]
      plan, verify, and atomically stage a Nix-free Mantle service bundle deployment
  iroh-converge <plan|inspect-disk> [options]
      evaluate signed zero-SSH Iroh fleet convergence plans and pre-ENOSPC disk headroom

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

Host hygiene:
  disk-gc [--apply] [--json] [--tmp-root PATH] [--cargo-target-root PATH]
          [--max-age-hours N] [--cargo-target-max-age-hours N]
          [--prune-debug-deps] [--min-free-gib N] [--worktree-gc]
      remove stale scratch Cargo targets from allowlisted roots; dry-run unless --apply

  help, --help, -h
      print this text
  --version, -V
      print the version

related binaries:
  kiln-web-service   headless Factory HTTP/JSON API (`check`, `serve`, `ci`)
  kiln-fleet         multi-machine claims & agent dispatch
  kiln-implementer   automated implementation ledger";
const QUALIFICATION_USAGE: &str = "usage: kiln host-qualify COHORT RECEIPT ARTIFACT_ROOT";
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

pub(crate) fn emit_cli_outcome(
    stdout: Option<String>,
    stderr: Option<String>,
    exit_code: i32,
) -> i32 {
    if let Some(out) = stdout {
        println!("{out}");
    }
    if let Some(err) = stderr {
        eprintln!("{err}");
    }
    exit_code
}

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
    let _arg0 = arguments.next();
    let context = runtime::ProcessContext {
        current_exe: std::env::current_exe().ok(),
        current_dir: std::env::current_dir().map_err(|error| error.to_string()),
        path_var: std::env::var_os("PATH"),
        mantle_store: std::env::var_os("KILN_MANTLE_STORE")
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from),
        mantle_state: std::env::var_os("KILN_MANTLE_STATE")
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from),
    };
    let state_directory = std::env::var_os("STATE_DIRECTORY")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from);
    run_cli(arguments, &context, state_directory);
}

fn run_cli(
    mut arguments: impl Iterator<Item = String>,
    context: &runtime::ProcessContext,
    state_directory: Option<std::path::PathBuf>,
) {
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
        COMMAND_POOL => {
            let outcome = pool::execute(arguments, state_directory);
            std::process::exit(emit_cli_outcome(
                outcome.stdout,
                outcome.stderr,
                outcome.exit_code,
            ));
        }
        COMMAND_CI => run_ci(arguments),
        COMMAND_MANTLE => std::process::exit(mantle::run(arguments, context)),
        COMMAND_SHIP => {
            let outcome = ship::execute(arguments);
            std::process::exit(emit_cli_outcome(
                outcome.stdout,
                outcome.stderr,
                outcome.exit_code,
            ));
        }
        COMMAND_MICROVM_GATE => {
            let outcome = microvm_gate::execute(arguments);
            std::process::exit(emit_cli_outcome(
                outcome.stdout,
                outcome.stderr,
                outcome.exit_code,
            ));
        }
        COMMAND_EVIDENCE => run_evidence(arguments),
        COMMAND_HOST_QUALIFY => run_host_qualify(arguments),
        COMMAND_NATIVE_GIT => nativegit::supervise(arguments, context),
        COMMAND_DISK_GC => run_disk_gc(arguments),
        COMMAND_IROH_CONVERGE => run_iroh_converge(arguments),
        COMMAND_NATIVE_GIT_WORKER => nativegit::worker_command(arguments),
        _ => Err(format!("unsupported command: {command}")),
    };
    match result {
        Ok(output) if !output.is_empty() => println!("{output}"),
        Ok(_) => {}
        Err(message) => fail(&message, EXIT_FAILURE),
    }
}

fn run_disk_gc(arguments: impl Iterator<Item = String>) -> Result<String, String> {
    let args: Vec<String> = arguments.collect();
    std::process::exit(onix_kiln_cli::ops_tools::disk_gc::run_subcommand(&args));
}

fn run_iroh_converge(arguments: impl Iterator<Item = String>) -> Result<String, String> {
    let args: Vec<String> = arguments.collect();
    onix_kiln_cli::ops_tools::iroh_converge::run_from_args(&args)
        .map_err(|err| format!("kiln iroh-converge: {err}"))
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
