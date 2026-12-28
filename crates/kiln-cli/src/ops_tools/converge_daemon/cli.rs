//! CLI subcommand argument parsing and signal-handled runtime entry for `kiln iroh-converge daemon`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use kiln_adapter_iroh::parse_ed25519_public_key_hex;
use signal_hook::consts::signal::{SIGINT, SIGTERM};
use tokio::sync::watch;
use tokio::time::sleep;

use super::config::{
    ClosureFetchBackend, ConvergeDaemonConfig, DEFAULT_COMMAND_TIMEOUT_MS, DEFAULT_GC_LOCK_PATH,
    DEFAULT_MESH_OP_TIMEOUT_MS, DEFAULT_NIX_STORE_DIR, DEFAULT_PENDING_SWITCH_PATH,
    DEFAULT_POLL_INTERVAL_MS, DEFAULT_ROLLBACK_TIMER_SECS, DEFAULT_SHUTDOWN_TIMEOUT_MS,
    DEFAULT_SYSTEM_PROFILE_NAME, DEFAULT_SYSTEM_PROFILES_DIR, MAX_AUTHORITY_KEYS,
    MAX_VERIFY_RECEIPT_BYTES_U64, ProfileSwitchBackend, RaftQuorumPolicy,
};
use super::daemon_loop::run_convergence_daemon;
use super::host_port::SystemConvergeHostPort;
use super::persistence::read_bounded_utf8;
use super::ports::{ManifestFleetReadiness, SystemConvergeClock};
use super::validation::{validate_nix_copy_source_uri, validate_profile_name};
use crate::ops_tools::iroh_converge::{
    DEFAULT_IROH_FLEET_CONFIG_PATH, IrohConvergeError, load_iroh_fleet_config, next_arg,
    parse_authority_keys_content, parse_bool_flag, parse_u64_flag,
};

const DAEMON_HELP_TEXT: &str = "\
usage: kiln iroh-converge daemon [options]
       kiln iroh-converge daemon verify-serve [options]
       kiln iroh-converge daemon verify-dispatch [options]

Run the live zero-SSH pull-based fleet convergence daemon (onixos-converged).

options:
  --fleet <path>                 Fleet manifest path (default: /etc/kiln/iroh-fleet.json)
  --host <name>                  Override host name (defaults to manifest host)
  --iroh-secret-key <path>       Path to Ed25519 Iroh secret key file (required; must match manifest self endpoint_id)
  --authority-key <64-hex>       Trusted Ed25519 authority public key (repeatable)
  --authority-keys-file <path>   File containing trusted authority keys
  --receipt-dir <path>           Directory holding QEMU Gate 1-10 VerifyJobResult JSON receipts
  --require-qemu-receipt <bool>  Require verified Gate 1-10 receipt before apply (default: true)
  --watermark-file <path>        Persistent monotonic replay watermark file
  --pending-switch-file <path>   Persistent pending-switch marker path (default: /var/lib/onixos-converged/pending-switch.json)
  --gc-lock <path>               GC mutual-exclusion lock path (default: /nix/var/onixos/gc.lock)
  --raft-status-file <path>      Optional local JSON file exposing {\"raft_commit_index\": u64}
  --quorum-policy <policy>       Quorum policy: require-raft-commit (default) or peer-health-majority
  --rollback-timer-secs <u64>    Dead-man rollback timer window in seconds (default: 180)
  --poll-interval-ms <u64>       Poll/gossip tick interval in milliseconds (default: 15000)
  --mesh-op-timeout-ms <u64>     Per-operation Iroh mesh timeout in ms (default: 10000)
  --command-timeout-ms <u64>     External command timeout in ms (default: 300000)
  --shutdown-timeout-ms <u64>    Graceful shutdown timeout in ms (default: 5000)
  --min-free-bytes <u64>         Minimum free root disk bytes before apply
  --max-ticks <u64>              Stop cleanly after N ticks (omit to run until SIGINT/SIGTERM)
  --relay-enabled <bool>         Enable Iroh relay fallback (default: false)
  --loopback-only <bool>         Bind Iroh endpoint on 127.0.0.1 only (default: false)
  --closure-backend <kind>       Closure fetch backend: mantle or nix-copy
  --mantle-bin <path>            Path to mantle-iroh-mesh executable (for --closure-backend mantle)
  --mantle-peer <64-hex>         Optional pinned peer Ed25519 endpoint ID for mantle fetch
  --nix-copy-from <uri>          Optional nix copy --from URI for missing store closures (verified)
  --profile-backend <kind>       Profile switch backend: native (default, zero-Nix) or nix-env
  --profile-dir <path>           System profile directory (default: /nix/var/nix/profiles)
  --profile-name <name>          System profile name (default: system)
  --nix-env-bin <path>           Path to nix-env executable (for --profile-backend nix-env)
  -h, --help";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CliClosureBackendChoice {
    Mantle,
    NixCopy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CliProfileBackendChoice {
    Native,
    NixEnv,
}

/// Execute the `kiln iroh-converge daemon` CLI subcommand (plus `verify-serve` / `verify-dispatch`)
/// and return JSON output.
///
/// # Errors
/// Returns [`IrohConvergeError`] on invalid arguments, config/manifest rejection, key mismatch,
/// or daemon failure.
pub fn run_daemon_from_args(args: &[String]) -> Result<String, IrohConvergeError> {
    if let Some((first, rest)) = args.split_first() {
        match first.as_str() {
            "verify-serve" => {
                return crate::ops_tools::verify_runner::run_verify_serve_from_args(rest);
            }
            "verify-dispatch" => {
                return crate::ops_tools::verify_runner::run_verify_dispatch_from_args(rest);
            }
            _ => {}
        }
    }

    let mut fleet_path = PathBuf::from(DEFAULT_IROH_FLEET_CONFIG_PATH);
    let mut host_override: Option<String> = None;
    let mut secret_key_path: Option<PathBuf> = None;
    let mut extra_authority_keys: Vec<String> = Vec::new();
    let mut authority_keys_file: Option<PathBuf> = None;
    let mut receipt_dir: Option<PathBuf> = None;
    let mut watermark_path: Option<PathBuf> = None;
    let mut pending_switch_path = PathBuf::from(DEFAULT_PENDING_SWITCH_PATH);
    let mut gc_lock_path = PathBuf::from(DEFAULT_GC_LOCK_PATH);
    let mut raft_status_file: Option<PathBuf> = None;
    let mut quorum_policy = RaftQuorumPolicy::RequireRaftCommitIndex;
    let mut rollback_timer_secs = DEFAULT_ROLLBACK_TIMER_SECS;
    let mut require_qemu_receipt = true;
    let mut poll_interval_ms = DEFAULT_POLL_INTERVAL_MS;
    let mut mesh_op_timeout_ms = DEFAULT_MESH_OP_TIMEOUT_MS;
    let mut command_timeout_ms = DEFAULT_COMMAND_TIMEOUT_MS;
    let mut shutdown_timeout_ms = DEFAULT_SHUTDOWN_TIMEOUT_MS;
    let mut min_free_bytes_override: Option<u64> = None;
    let mut max_ticks: Option<u64> = None;
    let mut relay_enabled = false;
    let mut bind_loopback_only = false;
    let mut closure_backend_choice: Option<CliClosureBackendChoice> = None;
    let mut mantle_bin: Option<PathBuf> = None;
    let mut mantle_peer: Option<String> = None;
    let mut nix_copy_from: Option<String> = None;
    let mut profile_backend_choice = CliProfileBackendChoice::Native;
    let mut profile_dir = PathBuf::from(DEFAULT_SYSTEM_PROFILES_DIR);
    let mut profile_name = DEFAULT_SYSTEM_PROFILE_NAME.to_owned();
    let mut nix_env_bin = PathBuf::from("nix-env");

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-h" | "--help" => return Ok(DAEMON_HELP_TEXT.to_owned()),
            "--fleet" => {
                fleet_path = PathBuf::from(next_arg(args, &mut idx, "--fleet")?);
            }
            "--host" => {
                host_override = Some(next_arg(args, &mut idx, "--host")?);
            }
            "--iroh-secret-key" => {
                secret_key_path = Some(PathBuf::from(next_arg(
                    args,
                    &mut idx,
                    "--iroh-secret-key",
                )?));
            }
            "--authority-key" => {
                let cap = usize::try_from(MAX_AUTHORITY_KEYS).map_err(|_| {
                    IrohConvergeError::InvalidArgs {
                        reason: "MAX_AUTHORITY_KEYS exceeds platform usize".to_owned(),
                    }
                })?;
                if extra_authority_keys.len() >= cap {
                    return Err(IrohConvergeError::InvalidArgs {
                        reason: format!(
                            "too many --authority-key flags (max {MAX_AUTHORITY_KEYS})"
                        ),
                    });
                }
                extra_authority_keys.push(next_arg(args, &mut idx, "--authority-key")?);
            }
            "--authority-keys-file" => {
                authority_keys_file = Some(PathBuf::from(next_arg(
                    args,
                    &mut idx,
                    "--authority-keys-file",
                )?));
            }
            "--receipt-dir" => {
                receipt_dir = Some(PathBuf::from(next_arg(args, &mut idx, "--receipt-dir")?));
            }
            "--watermark-file" => {
                watermark_path = Some(PathBuf::from(next_arg(args, &mut idx, "--watermark-file")?));
            }
            "--pending-switch-file" => {
                pending_switch_path =
                    PathBuf::from(next_arg(args, &mut idx, "--pending-switch-file")?);
            }
            "--gc-lock" => {
                gc_lock_path = PathBuf::from(next_arg(args, &mut idx, "--gc-lock")?);
            }
            "--raft-status-file" => {
                raft_status_file = Some(PathBuf::from(next_arg(
                    args,
                    &mut idx,
                    "--raft-status-file",
                )?));
            }
            "--quorum-policy" => {
                let raw = next_arg(args, &mut idx, "--quorum-policy")?;
                quorum_policy = match raw.as_str() {
                    "require-raft-commit" => RaftQuorumPolicy::RequireRaftCommitIndex,
                    "peer-health-majority" => RaftQuorumPolicy::PeerHealthMajorityOnly,
                    other => {
                        return Err(IrohConvergeError::InvalidArgs {
                            reason: format!(
                                "invalid --quorum-policy '{other}' (expected 'require-raft-commit' or 'peer-health-majority')"
                            ),
                        });
                    }
                };
            }
            "--rollback-timer-secs" => {
                let raw = next_arg(args, &mut idx, "--rollback-timer-secs")?;
                rollback_timer_secs = parse_u64_flag("--rollback-timer-secs", &raw)?;
            }
            "--require-qemu-receipt" => {
                let raw = next_arg(args, &mut idx, "--require-qemu-receipt")?;
                require_qemu_receipt = parse_bool_flag("--require-qemu-receipt", &raw)?;
            }
            "--poll-interval-ms" => {
                let raw = next_arg(args, &mut idx, "--poll-interval-ms")?;
                poll_interval_ms = parse_u64_flag("--poll-interval-ms", &raw)?;
            }
            "--mesh-op-timeout-ms" => {
                let raw = next_arg(args, &mut idx, "--mesh-op-timeout-ms")?;
                mesh_op_timeout_ms = parse_u64_flag("--mesh-op-timeout-ms", &raw)?;
            }
            "--command-timeout-ms" => {
                let raw = next_arg(args, &mut idx, "--command-timeout-ms")?;
                command_timeout_ms = parse_u64_flag("--command-timeout-ms", &raw)?;
            }
            "--shutdown-timeout-ms" => {
                let raw = next_arg(args, &mut idx, "--shutdown-timeout-ms")?;
                shutdown_timeout_ms = parse_u64_flag("--shutdown-timeout-ms", &raw)?;
            }
            "--min-free-bytes" => {
                let raw = next_arg(args, &mut idx, "--min-free-bytes")?;
                min_free_bytes_override = Some(parse_u64_flag("--min-free-bytes", &raw)?);
            }
            "--max-ticks" => {
                let raw = next_arg(args, &mut idx, "--max-ticks")?;
                max_ticks = Some(parse_u64_flag("--max-ticks", &raw)?);
            }
            "--relay-enabled" => {
                let raw = next_arg(args, &mut idx, "--relay-enabled")?;
                relay_enabled = parse_bool_flag("--relay-enabled", &raw)?;
            }
            "--loopback-only" => {
                let raw = next_arg(args, &mut idx, "--loopback-only")?;
                bind_loopback_only = parse_bool_flag("--loopback-only", &raw)?;
            }
            "--closure-backend" => {
                let raw = next_arg(args, &mut idx, "--closure-backend")?;
                closure_backend_choice = Some(match raw.as_str() {
                    "mantle" => CliClosureBackendChoice::Mantle,
                    "nix-copy" => CliClosureBackendChoice::NixCopy,
                    other => {
                        return Err(IrohConvergeError::InvalidArgs {
                            reason: format!(
                                "invalid --closure-backend '{other}' (expected 'mantle' or 'nix-copy')"
                            ),
                        });
                    }
                });
            }
            "--mantle-bin" => {
                mantle_bin = Some(PathBuf::from(next_arg(args, &mut idx, "--mantle-bin")?));
            }
            "--mantle-peer" => {
                let peer = next_arg(args, &mut idx, "--mantle-peer")?;
                let _vk = parse_ed25519_public_key_hex(&peer, "--mantle-peer")?;
                mantle_peer = Some(peer);
            }
            "--nix-copy-from" => {
                let uri = next_arg(args, &mut idx, "--nix-copy-from")?;
                validate_nix_copy_source_uri(&uri).map_err(|err| {
                    IrohConvergeError::InvalidArgs {
                        reason: err.to_string(),
                    }
                })?;
                nix_copy_from = Some(uri);
            }
            "--profile-backend" => {
                let raw = next_arg(args, &mut idx, "--profile-backend")?;
                profile_backend_choice = match raw.as_str() {
                    "native" => CliProfileBackendChoice::Native,
                    "nix-env" => CliProfileBackendChoice::NixEnv,
                    other => {
                        return Err(IrohConvergeError::InvalidArgs {
                            reason: format!(
                                "invalid --profile-backend '{other}' (expected 'native' or 'nix-env')"
                            ),
                        });
                    }
                };
            }
            "--profile-dir" => {
                profile_dir = PathBuf::from(next_arg(args, &mut idx, "--profile-dir")?);
            }
            "--profile-name" => {
                let name = next_arg(args, &mut idx, "--profile-name")?;
                validate_profile_name(&name).map_err(|err| IrohConvergeError::InvalidArgs {
                    reason: err.to_string(),
                })?;
                profile_name = name;
            }
            "--nix-env-bin" => {
                nix_env_bin = PathBuf::from(next_arg(args, &mut idx, "--nix-env-bin")?);
            }
            other => {
                return Err(IrohConvergeError::InvalidArgs {
                    reason: format!("unexpected daemon argument '{other}'"),
                });
            }
        }
        idx = idx.saturating_add(1);
    }

    if secret_key_path.is_none() {
        return Err(IrohConvergeError::InvalidArgs {
            reason: "missing required --iroh-secret-key <path>".to_owned(),
        });
    }
    if quorum_policy == RaftQuorumPolicy::RequireRaftCommitIndex && raft_status_file.is_none() {
        return Err(IrohConvergeError::InvalidArgs {
            reason: "--quorum-policy require-raft-commit requires --raft-status-file <path> (or explicitly pass --quorum-policy peer-health-majority)".to_owned(),
        });
    }

    let has_mantle_flags = mantle_bin.is_some() || mantle_peer.is_some();
    let closure_fetch_backend = match closure_backend_choice {
        Some(CliClosureBackendChoice::Mantle) => {
            if nix_copy_from.is_some() {
                return Err(IrohConvergeError::InvalidArgs {
                    reason: "cannot combine --closure-backend mantle with --nix-copy-from"
                        .to_owned(),
                });
            }
            Some(ClosureFetchBackend::MantleIrohMesh {
                mantle_bin: mantle_bin.unwrap_or_else(|| PathBuf::from("mantle-iroh-mesh")),
                fleet_config: fleet_path.clone(),
                peer_endpoint: mantle_peer,
            })
        }
        Some(CliClosureBackendChoice::NixCopy) => {
            if has_mantle_flags {
                return Err(IrohConvergeError::InvalidArgs {
                    reason:
                        "cannot combine --closure-backend nix-copy with --mantle-bin/--mantle-peer"
                            .to_owned(),
                });
            }
            let uri = nix_copy_from.ok_or_else(|| IrohConvergeError::InvalidArgs {
                reason: "--closure-backend nix-copy requires --nix-copy-from <uri>".to_owned(),
            })?;
            Some(ClosureFetchBackend::NixCopy { source_uri: uri })
        }
        None => {
            if has_mantle_flags && nix_copy_from.is_some() {
                return Err(IrohConvergeError::InvalidArgs {
                    reason: "cannot combine --mantle-bin/--mantle-peer with --nix-copy-from"
                        .to_owned(),
                });
            }
            if has_mantle_flags {
                Some(ClosureFetchBackend::MantleIrohMesh {
                    mantle_bin: mantle_bin.unwrap_or_else(|| PathBuf::from("mantle-iroh-mesh")),
                    fleet_config: fleet_path.clone(),
                    peer_endpoint: mantle_peer,
                })
            } else {
                nix_copy_from.map(|source_uri| ClosureFetchBackend::NixCopy { source_uri })
            }
        }
    };
    if let Some(ref backend) = closure_fetch_backend {
        backend
            .validate()
            .map_err(|err| IrohConvergeError::InvalidArgs {
                reason: err.to_string(),
            })?;
    }

    let profile_switch_backend = match profile_backend_choice {
        CliProfileBackendChoice::Native => ProfileSwitchBackend::NativeAtomicSymlink {
            profile_dir,
            profile_name,
        },
        CliProfileBackendChoice::NixEnv => ProfileSwitchBackend::NixEnvProfile {
            nix_env_bin,
            profile_path: profile_dir.join(profile_name),
        },
    };
    profile_switch_backend
        .validate()
        .map_err(|err| IrohConvergeError::InvalidArgs {
            reason: err.to_string(),
        })?;

    if let Some(trust_file) = authority_keys_file {
        let trust_raw =
            read_bounded_utf8(&trust_file, MAX_VERIFY_RECEIPT_BYTES_U64).map_err(|err| {
                IrohConvergeError::InvalidConfig {
                    reason: err.to_string(),
                }
            })?;
        let parsed_keys = parse_authority_keys_content(&trust_raw)?;
        let cap =
            usize::try_from(MAX_AUTHORITY_KEYS).map_err(|_| IrohConvergeError::InvalidArgs {
                reason: "MAX_AUTHORITY_KEYS exceeds platform usize".to_owned(),
            })?;
        for key in parsed_keys {
            if extra_authority_keys.len() >= cap {
                return Err(IrohConvergeError::InvalidConfig {
                    reason: format!("authority keys exceed maximum {MAX_AUTHORITY_KEYS}"),
                });
            }
            extra_authority_keys.push(key);
        }
    }

    let fleet = load_iroh_fleet_config(&fleet_path)?;
    let self_endpoint_id = fleet.resolve_self_endpoint_id()?;
    let effective_host = host_override.unwrap_or_else(|| fleet.host.clone());
    let mut config = ConvergeDaemonConfig::with_defaults(effective_host.clone(), fleet_path);
    config.iroh_secret_key_path = secret_key_path;
    config.trusted_authority_keys = extra_authority_keys;
    config.receipt_dir = receipt_dir.clone();
    config.watermark_path = watermark_path;
    config.raft_status_file = raft_status_file.clone();
    config.quorum_policy = quorum_policy;
    config.rollback_timer_secs = rollback_timer_secs;
    config.require_qemu_receipt = require_qemu_receipt;
    config.poll_interval_ms = poll_interval_ms;
    config.mesh_op_timeout_ms = mesh_op_timeout_ms;
    config.command_timeout_ms = command_timeout_ms;
    config.shutdown_timeout_ms = shutdown_timeout_ms;
    config.min_free_bytes = min_free_bytes_override.unwrap_or(fleet.min_free_bytes);
    config.max_ticks = max_ticks;
    config.relay_enabled = relay_enabled;
    config.bind_loopback_only = bind_loopback_only;
    config
        .validate()
        .map_err(|err| IrohConvergeError::InvalidConfig {
            reason: err.to_string(),
        })?;

    let readiness = ManifestFleetReadiness::from_fleet_config(
        &fleet,
        config.quorum_policy,
        config.max_telemetry_age_ms,
        config.max_future_skew_ms,
    )
    .map_err(|err| IrohConvergeError::InvalidConfig {
        reason: err.to_string(),
    })?;

    let host_port = SystemConvergeHostPort {
        host: effective_host,
        endpoint_id: self_endpoint_id,
        current_system_link: PathBuf::from("/run/current-system"),
        store_root: PathBuf::from(DEFAULT_NIX_STORE_DIR),
        closure_fetch_backend,
        profile_switch_backend,
        gc_lock_path,
        pending_switch_path,
        root_fs_path: PathBuf::from("/"),
        receipt_dir,
        raft_status_file,
        max_receipt_bytes: config.max_receipt_bytes,
        command_timeout_ms: config.command_timeout_ms,
        rollback_timer_secs: config.rollback_timer_secs,
    };

    let stop_flag = Arc::new(AtomicBool::new(false));
    let mut sig_ids = Vec::with_capacity(2);
    for sig in [SIGINT, SIGTERM] {
        let sig_id = signal_hook::flag::register(sig, Arc::clone(&stop_flag)).map_err(|err| {
            IrohConvergeError::InvalidConfig {
                reason: format!("failed to register signal handler for signal {sig}: {err}"),
            }
        })?;
        sig_ids.push(sig_id);
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| IrohConvergeError::InvalidConfig {
            reason: format!("failed to build tokio runtime: {err}"),
        })?;

    let run_result = runtime.block_on(async move {
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let flag_ref = Arc::clone(&stop_flag);
        let _watcher = tokio::spawn(async move {
            loop {
                if flag_ref.load(Ordering::Relaxed) {
                    if let Err(err) = shutdown_tx.send(true) {
                        eprintln!(
                            "onixos-converged: shutdown channel already closed on signal: {err}"
                        );
                    }
                    break;
                }
                sleep(Duration::from_millis(50)).await;
            }
        });
        let clock = SystemConvergeClock;
        run_convergence_daemon(&config, &host_port, &clock, &readiness, &mut shutdown_rx).await
    });

    for sig_id in sig_ids {
        let _unregistered = signal_hook::low_level::unregister(sig_id);
    }

    let report = run_result.map_err(|err| IrohConvergeError::InvalidConfig {
        reason: err.to_string(),
    })?;

    serde_json::to_string_pretty(&report).map_err(|err| IrohConvergeError::InvalidJson {
        context: "convergence daemon report".to_owned(),
        detail: err.to_string(),
    })
}
