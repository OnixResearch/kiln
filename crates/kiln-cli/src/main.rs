mod dispatch;
mod doctor;
mod evidence;
mod init;
mod mantle;
mod mantlepkgs_cmd;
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
const COMMAND_MACHINE: &str = "machine";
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
const COMMAND_ASPEN_WORLD: &str = "aspen-world";
const COMMAND_QUALITY_RATCHET: &str = "quality-ratchet";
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
  machine <drain|resume> <host> [--evacuate] [--dry-run] [--json] [--allow-pinned-stop] [--reason TEXT] [--server URL]
      orchestrate zero-downtime host drain/evacuation and post-maintenance resume
  pool <daemon|status|link|quarantine> [options]
      run, inspect, and manage the live Iroh QUIC zero-trust P2P Nix/Mantle builder pool
  ci --profile PATH --identity BLAKE3 <subcommand> [arguments]
      explicit, profile-pinned HTTPS developer CI client
  mantle <doctor|build|cas-push-store|cas-pull-store|add-path|pkgs> [options]
      run Mantle host preflight, builds, direct-LAN Iroh CAS transfers, store add-path, and Mantlepkgs catalog operations via kiln-adapter-mantle
  ship <service> --store-path </mantle/store/...> --binary-blake3 <64-hex> --host <host> [options]
      plan, verify, and atomically stage a Nix-free Mantle service bundle deployment
  iroh-converge <plan|inspect-disk> [options]
      evaluate signed zero-SSH Iroh fleet convergence plans and pre-ENOSPC disk headroom
  aspen-world <verify-dag|verify-proof|vault-plan> [options]
      verify systemd unit DAG deadlocks, generation preflight proof bundles, and direct-LAN Vault failover plans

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
  quality-ratchet <check|ratchet-down> --baseline PATH --octet-jsonl PATH [--vein-json PATH] [--source-root PATH] [--write | --output PATH] [--json]
      enforce or strictly ratchet down per-scope Octet, Vein, and suppression ceilings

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
        COMMAND_MACHINE => {
            let args: Vec<String> = arguments.collect();
            std::process::exit(onix_kiln_cli::ops_tools::machine_drain::run_subcommand(
                &args,
                context.current_exe.as_deref(),
            ));
        }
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
        COMMAND_ASPEN_WORLD => {
            let outcome = onix_kiln_cli::ops_tools::aspen_world_cmd::execute(arguments);
            std::process::exit(emit_cli_outcome(
                outcome.stdout,
                outcome.stderr,
                outcome.exit_code,
            ));
        }
        COMMAND_QUALITY_RATCHET => {
            let outcome = execute_quality_ratchet(arguments);
            std::process::exit(emit_cli_outcome(
                outcome.stdout,
                outcome.stderr,
                outcome.exit_code,
            ));
        }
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

const QUALITY_RATCHET_USAGE: &str = "\
usage: kiln quality-ratchet <check|ratchet-down> [options]

subcommands:
  check --baseline <path> --octet-jsonl <path> [--vein-json <path>] [--source-root <path>] [--json]
      enforce per-scope Octet, Vein, and bug-class suppression ceilings fail-closed
  ratchet-down --baseline <path> --octet-jsonl <path> [--vein-json <path>] [--source-root <path>] [--write | --output <path>] [--json]
      strictly lower baseline ceilings to min(ceiling, observed); refuses on any regression
  -h, --help";

const MAX_RATCHET_SOURCE_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_RATCHET_SOURCE_FILES_PER_SCOPE: usize = 16_384;

static QUALITY_RATCHET_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum QualityRatchetAction {
    Check,
    RatchetDown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum QualityRatchetOutputFormat {
    Human,
    Json,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum QualityRatchetWriteTarget {
    StdoutOnly,
    InPlaceBaseline,
    OutputPath(std::path::PathBuf),
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct QualityRatchetRunOptions {
    action: QualityRatchetAction,
    baseline: std::path::PathBuf,
    octet_jsonl: std::path::PathBuf,
    vein_json: Option<std::path::PathBuf>,
    source_root: std::path::PathBuf,
    output_format: QualityRatchetOutputFormat,
    write_target: QualityRatchetWriteTarget,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum QualityRatchetCliCommand {
    Help,
    Run(Box<QualityRatchetRunOptions>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct QualityRatchetCliOutcome {
    stdout: Option<String>,
    stderr: Option<String>,
    exit_code: i32,
}

use onix_kiln_cli::ops_tools::common::next_flag_value as next_cli_flag_value;

struct QualityRatchetParseState {
    action: QualityRatchetAction,
    baseline: Option<std::path::PathBuf>,
    octet_jsonl: Option<std::path::PathBuf>,
    vein_json: Option<std::path::PathBuf>,
    source_root: std::path::PathBuf,
    output_format: QualityRatchetOutputFormat,
    is_write_in_place: bool,
    output_path: Option<std::path::PathBuf>,
}

fn apply_quality_ratchet_flag(
    arg: &str,
    rest: &[String],
    idx: &mut usize,
    state: &mut QualityRatchetParseState,
) -> Result<(), String> {
    match arg {
        "--baseline" => {
            state.baseline = Some(std::path::PathBuf::from(next_cli_flag_value(
                rest,
                idx,
                "--baseline",
            )?));
        }
        "--octet-jsonl" => {
            state.octet_jsonl = Some(std::path::PathBuf::from(next_cli_flag_value(
                rest,
                idx,
                "--octet-jsonl",
            )?));
        }
        "--vein-json" => {
            state.vein_json = Some(std::path::PathBuf::from(next_cli_flag_value(
                rest,
                idx,
                "--vein-json",
            )?));
        }
        "--source-root" => {
            state.source_root =
                std::path::PathBuf::from(next_cli_flag_value(rest, idx, "--source-root")?);
        }
        "--json" => {
            state.output_format = QualityRatchetOutputFormat::Json;
        }
        "--write" => {
            if state.action != QualityRatchetAction::RatchetDown {
                return Err("--write is only valid with 'ratchet-down'".to_owned());
            }
            state.is_write_in_place = true;
        }
        "--output" => {
            if state.action != QualityRatchetAction::RatchetDown {
                return Err("--output is only valid with 'ratchet-down'".to_owned());
            }
            state.output_path = Some(std::path::PathBuf::from(next_cli_flag_value(
                rest, idx, "--output",
            )?));
        }
        other => {
            return Err(format!("unexpected quality-ratchet argument '{other}'"));
        }
    }
    Ok(())
}

fn parse_quality_ratchet_args(args: &[String]) -> Result<QualityRatchetCliCommand, String> {
    let Some(first) = args.first() else {
        return Ok(QualityRatchetCliCommand::Help);
    };
    let action = match first.as_str() {
        "-h" | "--help" | "help" => return Ok(QualityRatchetCliCommand::Help),
        "check" => QualityRatchetAction::Check,
        "ratchet-down" => QualityRatchetAction::RatchetDown,
        other => {
            return Err(format!(
                "unknown quality-ratchet subcommand '{other}' (expected 'check' or 'ratchet-down')"
            ));
        }
    };

    let rest = args.get(1..).unwrap_or(&[]);
    let mut state = QualityRatchetParseState {
        action,
        baseline: None,
        octet_jsonl: None,
        vein_json: None,
        source_root: std::path::PathBuf::from("."),
        output_format: QualityRatchetOutputFormat::Human,
        is_write_in_place: false,
        output_path: None,
    };

    let mut idx = 0usize;
    while let Some(arg) = rest.get(idx) {
        if matches!(arg.as_str(), "-h" | "--help") {
            return Ok(QualityRatchetCliCommand::Help);
        }
        apply_quality_ratchet_flag(arg, rest, &mut idx, &mut state)?;
        idx = idx.saturating_add(1);
    }

    if state.is_write_in_place && state.output_path.is_some() {
        return Err("--write and --output are mutually exclusive".to_owned());
    }
    let Some(baseline) = state.baseline else {
        return Err("missing required --baseline <path>".to_owned());
    };
    let Some(octet_jsonl) = state.octet_jsonl else {
        return Err("missing required --octet-jsonl <path>".to_owned());
    };
    let write_target = if state.is_write_in_place {
        QualityRatchetWriteTarget::InPlaceBaseline
    } else if let Some(path) = state.output_path {
        QualityRatchetWriteTarget::OutputPath(path)
    } else {
        QualityRatchetWriteTarget::StdoutOnly
    };

    Ok(QualityRatchetCliCommand::Run(Box::new(
        QualityRatchetRunOptions {
            action: state.action,
            baseline,
            octet_jsonl,
            vein_json: state.vein_json,
            source_root: state.source_root,
            output_format: state.output_format,
            write_target,
        },
    )))
}

fn read_regular_utf8_bounded(path: &std::path::Path, max_bytes: u64) -> Result<String, String> {
    let pre_meta = std::fs::symlink_metadata(path)
        .map_err(|err| format!("failed to stat '{}': {err}", path.display()))?;
    if pre_meta.file_type().is_symlink() || !pre_meta.is_file() {
        return Err(format!(
            "refusing symlink or non-regular file '{}'",
            path.display()
        ));
    }
    let file = std::fs::File::open(path)
        .map_err(|err| format!("failed to open '{}': {err}", path.display()))?;
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(file, max_bytes.saturating_add(1)),
        &mut bytes,
    )
    .map_err(|err| format!("failed to read '{}': {err}", path.display()))?;
    let read_len = u64::try_from(bytes.len())
        .map_err(|_| format!("file '{}' length exceeds u64", path.display()))?;
    if read_len > max_bytes {
        return Err(format!(
            "file '{}' exceeds maximum size of {max_bytes} bytes",
            path.display()
        ));
    }
    let post_meta = std::fs::symlink_metadata(path)
        .map_err(|err| format!("failed to re-stat '{}': {err}", path.display()))?;
    if post_meta.file_type().is_symlink() || !post_meta.is_file() {
        return Err(format!(
            "file '{}' changed to symlink or non-regular file during read",
            path.display()
        ));
    }
    String::from_utf8(bytes)
        .map_err(|err| format!("file '{}' is not valid UTF-8: {err}", path.display()))
}

fn write_atomic_symlink_safe(path: &std::path::Path, contents: &[u8]) -> Result<(), String> {
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        return Err(format!(
            "refusing to overwrite symlink or non-regular path '{}'",
            path.display()
        ));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let parent_meta = std::fs::symlink_metadata(parent).map_err(|err| {
        format!(
            "failed to stat parent directory '{}': {err}",
            parent.display()
        )
    })?;
    if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
        return Err(format!(
            "refusing symlink or non-directory parent '{}'",
            parent.display()
        ));
    }
    let file_name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or_else(|| format!("invalid target filename '{}'", path.display()))?;
    let seq = QUALITY_RATCHET_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

    let mut tmp_file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|err| format!("failed to create temp file '{}': {err}", tmp_path.display()))?;
    let write_res =
        std::io::Write::write_all(&mut tmp_file, contents).and_then(|()| tmp_file.sync_all());
    drop(tmp_file);
    if let Err(err) = write_res {
        let _removed = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to write temp file '{}': {err}",
            tmp_path.display()
        ));
    }
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        let _removed = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "target '{}' became a symlink or non-regular file before rename",
            path.display()
        ));
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _removed = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to atomically rename '{}' -> '{}': {err}",
            tmp_path.display(),
            path.display()
        ));
    }
    if let Ok(dir) = std::fs::File::open(parent) {
        let _synced = dir.sync_all();
    }
    Ok(())
}

fn count_scope_bug_class_allows(target: &std::path::Path) -> Result<u64, String> {
    let root_meta = std::fs::symlink_metadata(target)
        .map_err(|err| format!("scope path '{}' unavailable: {err}", target.display()))?;
    if root_meta.file_type().is_symlink() {
        return Err(format!(
            "refusing symlink scope path '{}'",
            target.display()
        ));
    }
    if root_meta.is_file() {
        let source = read_regular_utf8_bounded(target, MAX_RATCHET_SOURCE_FILE_BYTES)?;
        return Ok(
            onix_kiln_cli::gc_tools::quality_ratchet::count_bug_class_allow_suppressions(&source),
        );
    }
    if !root_meta.is_dir() {
        return Err(format!(
            "scope path '{}' is neither a regular file nor directory",
            target.display()
        ));
    }

    let mut stack: Vec<std::path::PathBuf> = vec![target.to_path_buf()];
    let mut visited_entries: usize = 0;
    let mut total_allows: u64 = 0;

    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir)
            .map_err(|err| format!("failed to read directory '{}': {err}", dir.display()))?;
        let mut children: Vec<std::path::PathBuf> =
            Vec::with_capacity(MAX_RATCHET_SOURCE_FILES_PER_SCOPE.min(256));
        for entry in entries {
            let entry = entry
                .map_err(|err| format!("failed to read dir entry in '{}': {err}", dir.display()))?;
            visited_entries = visited_entries.saturating_add(1);
            if visited_entries > MAX_RATCHET_SOURCE_FILES_PER_SCOPE
                || children.len() >= MAX_RATCHET_SOURCE_FILES_PER_SCOPE
            {
                return Err(format!(
                    "scope '{}' exceeds maximum scanned entries ({MAX_RATCHET_SOURCE_FILES_PER_SCOPE})",
                    target.display()
                ));
            }
            children.push(entry.path());
        }
        children.sort();
        for child in children {
            let meta = std::fs::symlink_metadata(&child)
                .map_err(|err| format!("failed to stat '{}': {err}", child.display()))?;
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "refusing symlink '{}' inside quality-ratchet scope '{}'",
                    child.display(),
                    target.display()
                ));
            }
            if meta.is_dir() {
                stack.push(child);
            } else if meta.is_file()
                && child.extension().and_then(std::ffi::OsStr::to_str) == Some("rs")
            {
                let source = read_regular_utf8_bounded(&child, MAX_RATCHET_SOURCE_FILE_BYTES)?;
                let count =
                    onix_kiln_cli::gc_tools::quality_ratchet::count_bug_class_allow_suppressions(
                        &source,
                    );
                total_allows = total_allows.saturating_add(count);
            }
        }
    }

    Ok(total_allows)
}

fn execute_quality_ratchet(arguments: impl Iterator<Item = String>) -> QualityRatchetCliOutcome {
    let args: Vec<String> = arguments.collect();
    let parsed = match parse_quality_ratchet_args(&args) {
        Ok(cmd) => cmd,
        Err(reason) => {
            return QualityRatchetCliOutcome {
                stdout: None,
                stderr: Some(format!(
                    "kiln quality-ratchet: {reason}\n{QUALITY_RATCHET_USAGE}"
                )),
                exit_code: EXIT_USAGE,
            };
        }
    };

    let QualityRatchetCliCommand::Run(options) = parsed else {
        return QualityRatchetCliOutcome {
            stdout: Some(QUALITY_RATCHET_USAGE.to_owned()),
            stderr: None,
            exit_code: 0,
        };
    };

    match run_quality_ratchet_command(&options) {
        Ok(outcome) => outcome,
        Err(message) => QualityRatchetCliOutcome {
            stdout: None,
            stderr: Some(format!("kiln quality-ratchet: {message}")),
            exit_code: EXIT_FAILURE,
        },
    }
}

fn render_quality_ratchet_check(
    report: &onix_kiln_cli::gc_tools::quality_ratchet::QualityRatchetReport,
    output_format: QualityRatchetOutputFormat,
) -> Result<QualityRatchetCliOutcome, String> {
    let exit_code = if report.passed { 0 } else { EXIT_FAILURE };
    match output_format {
        QualityRatchetOutputFormat::Json => {
            let json = serde_json::to_string_pretty(report)
                .map_err(|err| format!("failed to serialize report JSON: {err}"))?;
            Ok(QualityRatchetCliOutcome {
                stdout: Some(json),
                stderr: None,
                exit_code,
            })
        }
        QualityRatchetOutputFormat::Human => {
            if report.passed {
                Ok(QualityRatchetCliOutcome {
                    stdout: Some(format!(
                        "quality-ratchet check: PASS ({} scope(s), 0 regressions, {} improvement(s))",
                        report.scopes_checked,
                        report.improvements.len()
                    )),
                    stderr: None,
                    exit_code: 0,
                })
            } else {
                let mut lines = Vec::with_capacity(report.regressions.len().saturating_add(1));
                lines.push(format!(
                    "quality-ratchet check: FAIL ({} regression(s) across {} scope(s))",
                    report.regressions.len(),
                    report.scopes_checked
                ));
                for reg in &report.regressions {
                    lines.push(format!(
                        "  - {}: {} observed={} > ceiling={}",
                        reg.scope, reg.metric, reg.observed, reg.ceiling
                    ));
                }
                Ok(QualityRatchetCliOutcome {
                    stdout: None,
                    stderr: Some(lines.join("\n")),
                    exit_code: EXIT_FAILURE,
                })
            }
        }
    }
}

fn render_quality_ratchet_down(
    ratcheted: &onix_kiln_cli::gc_tools::quality_ratchet::QualityRatchetBaseline,
    options: &QualityRatchetRunOptions,
) -> Result<QualityRatchetCliOutcome, String> {
    let rendered = serde_json::to_string_pretty(ratcheted)
        .map_err(|err| format!("failed to serialize ratcheted baseline: {err}"))?;
    let with_newline = format!("{rendered}\n");
    match &options.write_target {
        QualityRatchetWriteTarget::StdoutOnly => Ok(QualityRatchetCliOutcome {
            stdout: Some(rendered),
            stderr: None,
            exit_code: 0,
        }),
        QualityRatchetWriteTarget::InPlaceBaseline => {
            write_atomic_symlink_safe(&options.baseline, with_newline.as_bytes())?;
            let stdout = match options.output_format {
                QualityRatchetOutputFormat::Json => rendered,
                QualityRatchetOutputFormat::Human => format!(
                    "quality-ratchet ratchet-down: updated '{}' ({} scope(s))",
                    options.baseline.display(),
                    ratcheted.scopes.len()
                ),
            };
            Ok(QualityRatchetCliOutcome {
                stdout: Some(stdout),
                stderr: None,
                exit_code: 0,
            })
        }
        QualityRatchetWriteTarget::OutputPath(out_path) => {
            write_atomic_symlink_safe(out_path, with_newline.as_bytes())?;
            let stdout = match options.output_format {
                QualityRatchetOutputFormat::Json => rendered,
                QualityRatchetOutputFormat::Human => format!(
                    "quality-ratchet ratchet-down: wrote '{}' ({} scope(s))",
                    out_path.display(),
                    ratcheted.scopes.len()
                ),
            };
            Ok(QualityRatchetCliOutcome {
                stdout: Some(stdout),
                stderr: None,
                exit_code: 0,
            })
        }
    }
}

fn run_quality_ratchet_command(
    options: &QualityRatchetRunOptions,
) -> Result<QualityRatchetCliOutcome, String> {
    use onix_kiln_cli::gc_tools::quality_ratchet::{
        MAX_OCTET_JSONL_BYTES, MAX_RATCHET_JSON_BYTES, MAX_RATCHET_SCOPES, MAX_VEIN_JSON_BYTES,
        VeinScanSummary, build_observation_from_scans, evaluate_quality_ratchet, parse_octet_jsonl,
        parse_quality_ratchet_baseline, parse_vein_scan_summary_json, ratchet_down_baseline,
    };

    let baseline_raw = read_regular_utf8_bounded(&options.baseline, MAX_RATCHET_JSON_BYTES)?;
    let baseline = parse_quality_ratchet_baseline(&baseline_raw)
        .map_err(|err| format!("invalid baseline '{}': {err}", options.baseline.display()))?;

    let octet_raw = read_regular_utf8_bounded(&options.octet_jsonl, MAX_OCTET_JSONL_BYTES)?;
    let octet = parse_octet_jsonl(&octet_raw).map_err(|err| {
        format!(
            "invalid octet JSONL '{}': {err}",
            options.octet_jsonl.display()
        )
    })?;

    let vein = match options.vein_json.as_deref() {
        Some(path) => {
            let vein_raw = read_regular_utf8_bounded(path, MAX_VEIN_JSON_BYTES)?;
            parse_vein_scan_summary_json(&vein_raw, baseline.vein_large_cluster_min_lines)
                .map_err(|err| format!("invalid vein JSON '{}': {err}", path.display()))?
        }
        None => VeinScanSummary {
            large_cluster_min_lines: baseline.vein_large_cluster_min_lines,
            total_clusters: 0,
            algo_equiv_clusters: 0,
            large_seam_clusters: 0,
            has_cluster_details: true,
            clusters: Vec::new(),
        },
    };

    let max_scopes = usize::try_from(MAX_RATCHET_SCOPES)
        .map_err(|_| "MAX_RATCHET_SCOPES overflow".to_owned())?;
    let mut bug_class_allows_by_scope = std::collections::BTreeMap::new();
    for (scope_name, ceiling) in &baseline.scopes {
        if bug_class_allows_by_scope.len() >= max_scopes {
            return Err(format!(
                "baseline scopes exceed maximum {MAX_RATCHET_SCOPES}"
            ));
        }
        let scope_path = options.source_root.join(&ceiling.path_prefix);
        let allow_count = count_scope_bug_class_allows(&scope_path)?;
        let _prev = bug_class_allows_by_scope.insert(scope_name.clone(), allow_count);
    }

    let observed =
        build_observation_from_scans(&baseline, &octet, &vein, &bug_class_allows_by_scope)
            .map_err(|err| err.to_string())?;

    match options.action {
        QualityRatchetAction::Check => {
            let report =
                evaluate_quality_ratchet(&baseline, &observed).map_err(|err| err.to_string())?;
            render_quality_ratchet_check(&report, options.output_format)
        }
        QualityRatchetAction::RatchetDown => {
            let ratcheted =
                ratchet_down_baseline(&baseline, &observed).map_err(|err| err.to_string())?;
            render_quality_ratchet_down(&ratcheted, options)
        }
    }
}

#[cfg(test)]
mod quality_ratchet_cli_tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use onix_kiln_cli::gc_tools::quality_ratchet::{
        DEFAULT_VEIN_LARGE_CLUSTER_MIN_LINES, QUALITY_RATCHET_SCHEMA, QualityRatchetBaseline,
        QualityRatchetReport, ScopeQualityCeiling, parse_quality_ratchet_baseline,
    };

    use super::*;

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TestTempDir {
        path: PathBuf,
    }

    impl TestTempDir {
        fn new(tag: &str) -> Result<Self, String> {
            let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "kiln-quality-ratchet-cli-{tag}-{}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&path).map_err(|err| err.to_string())?;
            Ok(Self { path })
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _removed = fs::remove_dir_all(&self.path);
        }
    }

    fn make_baseline_json(
        octet_tier1_max: u64,
        no_unwrap_max: u64,
        vein_algo_max: u64,
        allow_max: u64,
    ) -> Result<String, String> {
        let mut lints = BTreeMap::new();
        let _prev = lints.insert("no_unwrap".to_owned(), no_unwrap_max);
        let mut scopes = BTreeMap::new();
        let _prev = scopes.insert(
            "demo_scope".to_owned(),
            ScopeQualityCeiling {
                path_prefix: "crates/demo/src".to_owned(),
                octet_tier1_max,
                octet_tier2_max: 1,
                octet_lint_ceilings: lints,
                vein_algo_equiv_max: vein_algo_max,
                vein_large_seam_max: 1,
                bug_class_allow_max: allow_max,
            },
        );
        let baseline = QualityRatchetBaseline {
            schema: QUALITY_RATCHET_SCHEMA.to_owned(),
            repo: "OnixResearch/kiln".to_owned(),
            vein_large_cluster_min_lines: DEFAULT_VEIN_LARGE_CLUSTER_MIN_LINES,
            scopes,
        };
        serde_json::to_string_pretty(&baseline).map_err(|err| err.to_string())
    }

    #[test]
    fn parser_validates_flags_subcommands_and_conflicts() -> Result<(), String> {
        assert_eq!(
            parse_quality_ratchet_args(&[])?,
            QualityRatchetCliCommand::Help
        );
        assert_eq!(
            parse_quality_ratchet_args(&["--help".to_owned()])?,
            QualityRatchetCliCommand::Help
        );
        assert!(parse_quality_ratchet_args(&["unknown".to_owned()]).is_err());
        assert!(parse_quality_ratchet_args(&["check".to_owned()]).is_err());
        assert!(
            parse_quality_ratchet_args(&[
                "check".to_owned(),
                "--baseline".to_owned(),
                "b.json".to_owned(),
                "--octet-jsonl".to_owned(),
                "o.jsonl".to_owned(),
                "--write".to_owned(),
            ])
            .is_err()
        );
        assert!(
            parse_quality_ratchet_args(&[
                "ratchet-down".to_owned(),
                "--baseline".to_owned(),
                "b.json".to_owned(),
                "--octet-jsonl".to_owned(),
                "o.jsonl".to_owned(),
                "--write".to_owned(),
                "--output".to_owned(),
                "out.json".to_owned(),
            ])
            .is_err()
        );

        let parsed = parse_quality_ratchet_args(&[
            "check".to_owned(),
            "--baseline".to_owned(),
            ".cairn/quality-ratchet.json".to_owned(),
            "--octet-jsonl".to_owned(),
            "octet.jsonl".to_owned(),
            "--vein-json".to_owned(),
            "vein.json".to_owned(),
            "--source-root".to_owned(),
            "/tmp/repo".to_owned(),
            "--json".to_owned(),
        ])?;
        assert_eq!(
            parsed,
            QualityRatchetCliCommand::Run(Box::new(QualityRatchetRunOptions {
                action: QualityRatchetAction::Check,
                baseline: PathBuf::from(".cairn/quality-ratchet.json"),
                octet_jsonl: PathBuf::from("octet.jsonl"),
                vein_json: Some(PathBuf::from("vein.json")),
                source_root: PathBuf::from("/tmp/repo"),
                output_format: QualityRatchetOutputFormat::Json,
                write_target: QualityRatchetWriteTarget::StdoutOnly,
            }))
        );
        Ok(())
    }

    #[test]
    fn check_and_ratchet_down_end_to_end_pass_fail_and_lower_ceilings() -> Result<(), String> {
        let tmp = TestTempDir::new("e2e")?;
        let src_dir = tmp.path.join("crates/demo/src");
        fs::create_dir_all(&src_dir).map_err(|err| err.to_string())?;
        let src_file = src_dir.join("lib.rs");
        fs::write(&src_file, "pub fn clean() -> u64 { 1 }\n").map_err(|err| err.to_string())?;

        let baseline_path = tmp.path.join("baseline.json");
        let octet_path = tmp.path.join("octet.jsonl");
        let vein_path = tmp.path.join("vein.json");
        let out_path = tmp.path.join("ratcheted.json");

        fs::write(&baseline_path, make_baseline_json(2, 1, 1, 1)?)
            .map_err(|err| err.to_string())?;
        fs::write(&octet_path, "").map_err(|err| err.to_string())?;
        fs::write(&vein_path, r#"{"clusters": []}"#).map_err(|err| err.to_string())?;

        // Passing check with --json reports passed=true and improvements.
        let pass_outcome = execute_quality_ratchet(
            [
                "check",
                "--baseline",
                &baseline_path.display().to_string(),
                "--octet-jsonl",
                &octet_path.display().to_string(),
                "--vein-json",
                &vein_path.display().to_string(),
                "--source-root",
                &tmp.path.display().to_string(),
                "--json",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        assert_eq!(pass_outcome.exit_code, 0);
        let pass_json = pass_outcome
            .stdout
            .ok_or_else(|| "expected JSON stdout on pass".to_owned())?;
        let pass_report: QualityRatchetReport =
            serde_json::from_str(&pass_json).map_err(|err| err.to_string())?;
        assert!(pass_report.passed);
        assert!(pass_report.regressions.is_empty());
        assert!(!pass_report.improvements.is_empty());

        // Ratchet-down writes lowered ceilings cleanly to --output.
        let ratchet_outcome = execute_quality_ratchet(
            [
                "ratchet-down",
                "--baseline",
                &baseline_path.display().to_string(),
                "--octet-jsonl",
                &octet_path.display().to_string(),
                "--vein-json",
                &vein_path.display().to_string(),
                "--source-root",
                &tmp.path.display().to_string(),
                "--output",
                &out_path.display().to_string(),
                "--json",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        assert_eq!(ratchet_outcome.exit_code, 0);
        let lowered_raw = fs::read_to_string(&out_path).map_err(|err| err.to_string())?;
        let lowered =
            parse_quality_ratchet_baseline(&lowered_raw).map_err(|err| err.to_string())?;
        let scope = lowered
            .scopes
            .get("demo_scope")
            .ok_or_else(|| "missing demo_scope".to_owned())?;
        assert_eq!(scope.octet_tier1_max, 0);
        assert_eq!(scope.octet_lint_ceilings.get("no_unwrap"), Some(&0));
        assert_eq!(scope.vein_algo_equiv_max, 0);
        assert_eq!(scope.bug_class_allow_max, 0);

        // Introduce a bug-class #[allow(clippy::unwrap_used)] suppression against the lowered baseline.
        fs::write(
            &src_file,
            "#[allow(clippy::unwrap_used)]\npub fn bad() -> u64 { 1 }\n",
        )
        .map_err(|err| err.to_string())?;

        let fail_outcome = execute_quality_ratchet(
            [
                "check",
                "--baseline",
                &out_path.display().to_string(),
                "--octet-jsonl",
                &octet_path.display().to_string(),
                "--source-root",
                &tmp.path.display().to_string(),
                "--json",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        assert_eq!(fail_outcome.exit_code, EXIT_FAILURE);
        let fail_json = fail_outcome
            .stdout
            .ok_or_else(|| "expected JSON stdout on regression".to_owned())?;
        let fail_report: QualityRatchetReport =
            serde_json::from_str(&fail_json).map_err(|err| err.to_string())?;
        assert!(!fail_report.passed);
        assert!(
            fail_report
                .regressions
                .iter()
                .any(|reg| reg.metric == "suppressions.bug_class_allow")
        );

        // Ratchet-down refuses to modify baseline when any regression exists.
        let blocked_ratchet = execute_quality_ratchet(
            [
                "ratchet-down",
                "--baseline",
                &out_path.display().to_string(),
                "--octet-jsonl",
                &octet_path.display().to_string(),
                "--source-root",
                &tmp.path.display().to_string(),
                "--write",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        assert_eq!(blocked_ratchet.exit_code, EXIT_FAILURE);
        assert_eq!(
            fs::read_to_string(&out_path).map_err(|err| err.to_string())?,
            lowered_raw
        );
        Ok(())
    }
}
