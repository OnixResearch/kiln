//! Local-host adapter implementing [`ConvergeHostPort`] via `bounded-exec`, `systemctl`,
//! `systemd-run`, atomic profile swaps, and pinned tool resolution.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use bounded_exec::{
    CommandSpec, Disposition, EnvironmentMode, ExecutionLimits, Input, OutcomePolicy, RunRequest,
    TerminationScope,
};
use kiln_adapter_iroh::{
    LIVE_HOST_TELEMETRY_SCHEMA, LiveHostTelemetry, VerifyJobResult, validate_nix_store_path,
};

use super::config::{
    ClosureFetchBackend, ConvergeDaemonError, DEADMAN_ROLLBACK_UNIT, MAX_CMD_CAPTURE_BYTES,
    PendingSwitchMarker, PendingSwitchOutcome, ProfileSwitchBackend,
};
use super::persistence::{
    ConvergenceLockGuard, clear_pending_switch_marker, load_local_raft_commit_index,
    load_pending_switch_marker, read_bounded_utf8, save_pending_switch_marker,
};
use super::ports::{ConvergeClock, ConvergeHostPort, SystemConvergeClock};
use super::profile::{
    find_profile_generation_num_for_store_path, read_active_profile_generation_num,
    rollback_profile_generation_atomic, switch_profile_generation_atomic_in_store,
};
use super::validation::{
    compute_generation_path_blake3, parse_mantle_fetch_stdout_verified,
    parse_systemctl_failed_units, resolve_store_path_on_disk, validate_canonical_blake3_hex,
};

/// Real local-host adapter implementing [`ConvergeHostPort`] with:
/// - exclusive `/nix/var/onixos/gc.lock` `flock` across fetch -> activate,
/// - live failed-unit telemetry (`systemctl --failed`) and optional local Raft status file,
/// - pluggable [`ClosureFetchBackend`] (native Bao-verified `mantle-iroh-mesh` OR verified `nix copy --from`),
/// - pluggable [`ProfileSwitchBackend`] (pure zero-Nix [`ProfileSwitchBackend::NativeAtomicSymlink`] OR legacy `nix-env`),
/// - bounded subprocess execution via `bounded-exec`,
/// - dead-man `systemd-run --on-active` rollback timer armed BEFORE profile mutation and
///   disarmed ONLY after detached oneshot switch + post-switch health check succeed,
/// - detached `--service-type=oneshot` activation bounded by `TimeoutStartSec` + `RuntimeMaxSec`,
/// - explicit `systemctl stop` of the forward switch unit before immediate rollback on failure.
#[derive(Clone, Debug)]
pub struct SystemConvergeHostPort {
    pub host: String,
    pub endpoint_id: String,
    pub current_system_link: PathBuf,
    pub store_root: PathBuf,
    pub closure_fetch_backend: Option<ClosureFetchBackend>,
    pub profile_switch_backend: ProfileSwitchBackend,
    pub gc_lock_path: PathBuf,
    pub pending_switch_path: PathBuf,
    pub root_fs_path: PathBuf,
    pub receipt_dir: Option<PathBuf>,
    pub raft_status_file: Option<PathBuf>,
    pub max_receipt_bytes: u64,
    pub command_timeout_ms: u64,
    pub rollback_timer_secs: u64,
}

impl SystemConvergeHostPort {
    fn run_bounded_tool_capture(
        &self,
        stage: &str,
        program_name: &str,
        args: &[&str],
    ) -> Result<String, ConvergeDaemonError> {
        let program =
            resolve_executable_path(program_name).ok_or_else(|| ConvergeDaemonError::HostPort {
                stage: stage.to_owned(),
                detail: format!("required executable '{program_name}' not found on PATH"),
            })?;
        let limits = ExecutionLimits {
            timeout_ms: self.command_timeout_ms,
            stdin_max_bytes: 4_096,
            stdout_max_bytes: MAX_CMD_CAPTURE_BYTES,
            stderr_max_bytes: MAX_CMD_CAPTURE_BYTES,
            poll_interval_ms: 25,
            teardown_timeout_ms: 5_000,
        };
        let outcome_policy = OutcomePolicy::new(vec![0], true, true).map_err(|err| {
            ConvergeDaemonError::InvalidConfig {
                reason: format!("invalid bounded-exec outcome policy: {err:?}"),
            }
        })?;
        let output = bounded_exec::run(RunRequest {
            command: CommandSpec {
                program,
                args: args.iter().map(OsString::from).collect(),
                current_dir: PathBuf::from("/"),
                environment_mode: EnvironmentMode::Clear,
                environment: pinned_tool_environment(),
                input: Input::Null,
            },
            limits,
            termination_scope: TerminationScope::ProcessGroup,
            outcome_policy,
        })
        .map_err(|err| ConvergeDaemonError::HostPort {
            stage: stage.to_owned(),
            detail: format!("failed to run '{program_name}': {err}"),
        })?;

        match output.disposition {
            Disposition::Succeeded => {
                Ok(String::from_utf8_lossy(&output.stdout.bytes).into_owned())
            }
            Disposition::TimedOut => Err(ConvergeDaemonError::Timeout {
                operation: format!("{stage}:{program_name}"),
                timeout_ms: self.command_timeout_ms,
            }),
            Disposition::ExitFailed => {
                let stderr = String::from_utf8_lossy(&output.stderr.bytes);
                Err(ConvergeDaemonError::HostPort {
                    stage: stage.to_owned(),
                    detail: format!(
                        "'{program_name}' failed (exit={:?}): {}",
                        output.exit_code,
                        stderr.trim()
                    ),
                })
            }
            Disposition::Cancelled => Err(ConvergeDaemonError::HostPort {
                stage: stage.to_owned(),
                detail: format!("'{program_name}' cancelled"),
            }),
            Disposition::OutputLimitExceeded(_) => Err(ConvergeDaemonError::HostPort {
                stage: stage.to_owned(),
                detail: format!("'{program_name}' exceeded bounded output capture limit"),
            }),
        }
    }

    fn run_bounded_tool(
        &self,
        stage: &str,
        program_name: &str,
        args: &[&str],
    ) -> Result<(), ConvergeDaemonError> {
        let _stdout = self.run_bounded_tool_capture(stage, program_name, args)?;
        Ok(())
    }

    fn collect_failed_units(&self) -> Result<Vec<String>, ConvergeDaemonError> {
        let stdout = self.run_bounded_tool_capture(
            "collect_live_telemetry.failed_units",
            "systemctl",
            &["--failed", "--no-legend", "--plain", "--no-pager"],
        )?;
        Ok(parse_systemctl_failed_units(&stdout))
    }

    fn apply_profile_switch(&self, gen_store_path: &str) -> Result<(), ConvergeDaemonError> {
        self.profile_switch_backend.validate()?;
        match &self.profile_switch_backend {
            ProfileSwitchBackend::NativeAtomicSymlink {
                profile_dir,
                profile_name,
            } => {
                let _swap = switch_profile_generation_atomic_in_store(
                    profile_dir,
                    profile_name,
                    gen_store_path,
                    &self.store_root,
                )?;
                Ok(())
            }
            ProfileSwitchBackend::NixEnvProfile {
                nix_env_bin,
                profile_path,
            } => {
                let nix_env_str = nix_env_bin.to_string_lossy().into_owned();
                let profile_str = profile_path.to_string_lossy().into_owned();
                self.run_bounded_tool(
                    "activate_generation.profile_set",
                    &nix_env_str,
                    &["-p", &profile_str, "--set", gen_store_path],
                )
            }
        }
    }

    fn rollback_profile_switch(
        &self,
        stage: &str,
        prev_gen_path: &str,
        prev_gen_num: Option<u64>,
    ) -> Result<(), ConvergeDaemonError> {
        self.profile_switch_backend.validate()?;
        match &self.profile_switch_backend {
            ProfileSwitchBackend::NativeAtomicSymlink {
                profile_dir,
                profile_name,
            } => {
                let target_num = match prev_gen_num {
                    Some(num) => Some(num),
                    None => find_profile_generation_num_for_store_path(
                        profile_dir,
                        profile_name,
                        prev_gen_path,
                    )?,
                };
                if let Some(gen_num) = target_num {
                    let _swap =
                        rollback_profile_generation_atomic(profile_dir, profile_name, gen_num)?;
                    Ok(())
                } else {
                    let _swap = switch_profile_generation_atomic_in_store(
                        profile_dir,
                        profile_name,
                        prev_gen_path,
                        &self.store_root,
                    )?;
                    Ok(())
                }
            }
            ProfileSwitchBackend::NixEnvProfile {
                nix_env_bin,
                profile_path,
            } => {
                let nix_env_str = nix_env_bin.to_string_lossy().into_owned();
                let profile_str = profile_path.to_string_lossy().into_owned();
                self.run_bounded_tool(
                    stage,
                    &nix_env_str,
                    &["-p", &profile_str, "--set", prev_gen_path],
                )
            }
        }
    }

    fn arm_deadman_rollback_timer(
        &self,
        prev_gen_path: &str,
        prev_gen_num: Option<u64>,
    ) -> Result<(), ConvergeDaemonError> {
        let prev_disk = resolve_store_path_on_disk(&self.store_root, prev_gen_path)?;
        let prev_switch_bin = prev_disk.join("bin/switch-to-configuration");
        if !prev_switch_bin.is_file() {
            return Err(ConvergeDaemonError::HostPort {
                stage: "activate_generation.arm_deadman".to_owned(),
                detail: format!(
                    "previous generation activation binary '{}' missing; refusing unrecoverable switch",
                    prev_switch_bin.display()
                ),
            });
        }
        let exec_pre = match &self.profile_switch_backend {
            ProfileSwitchBackend::NativeAtomicSymlink {
                profile_dir,
                profile_name,
            } => {
                let ln_bin =
                    resolve_executable_path("ln").ok_or_else(|| ConvergeDaemonError::HostPort {
                        stage: "activate_generation.arm_deadman".to_owned(),
                        detail: "required executable 'ln' not found on PATH".to_owned(),
                    })?;
                let profile_link = profile_dir.join(profile_name);
                let link_target = match prev_gen_num {
                    Some(num) => format!("{profile_name}-{num}-link"),
                    None => prev_gen_path.to_owned(),
                };
                format!(
                    "--property=ExecStartPre={} -sfn -- {link_target} {}",
                    ln_bin.display(),
                    profile_link.display()
                )
            }
            ProfileSwitchBackend::NixEnvProfile {
                nix_env_bin,
                profile_path,
            } => {
                let nix_env_str = nix_env_bin.to_string_lossy().into_owned();
                let resolved = resolve_executable_path(&nix_env_str).ok_or_else(|| {
                    ConvergeDaemonError::HostPort {
                        stage: "activate_generation.arm_deadman".to_owned(),
                        detail: format!("required executable '{nix_env_str}' not found on PATH"),
                    }
                })?;
                format!(
                    "--property=ExecStartPre={} -p {} --set {prev_gen_path}",
                    resolved.display(),
                    profile_path.display()
                )
            }
        };
        // Clear any stale dead-man timer/service before arming.
        let timer_unit = format!("{DEADMAN_ROLLBACK_UNIT}.timer");
        let service_unit = format!("{DEADMAN_ROLLBACK_UNIT}.service");
        if let Err(err) = self.run_bounded_tool(
            "activate_generation.clear_deadman",
            "systemctl",
            &["stop", &timer_unit],
        ) {
            eprintln!("onixos-converged: note: stopping prior deadman timer: {err}");
        }
        if let Err(err) = self.run_bounded_tool(
            "activate_generation.reset_deadman",
            "systemctl",
            &["reset-failed", &timer_unit, &service_unit],
        ) {
            eprintln!("onixos-converged: note: resetting prior deadman unit: {err}");
        }

        let on_active = format!("--on-active={}s", self.rollback_timer_secs);
        let unit_arg = format!("--unit={DEADMAN_ROLLBACK_UNIT}");
        let prev_switch_str = prev_switch_bin.to_string_lossy().into_owned();
        self.run_bounded_tool(
            "activate_generation.arm_deadman",
            "systemd-run",
            &[
                &on_active,
                &unit_arg,
                "--timer-property=AccuracySec=1s",
                "--service-type=oneshot",
                "--property=StandardInput=null",
                "--property=StandardOutput=journal",
                "--property=StandardError=journal",
                &exec_pre,
                &prev_switch_str,
                "switch",
            ],
        )
    }

    fn disarm_deadman_rollback_timer(&self) -> Result<(), ConvergeDaemonError> {
        let timer_unit = format!("{DEADMAN_ROLLBACK_UNIT}.timer");
        let service_unit = format!("{DEADMAN_ROLLBACK_UNIT}.service");
        self.run_bounded_tool(
            "activate_generation.disarm_deadman",
            "systemctl",
            &["stop", &timer_unit],
        )?;
        if let Err(err) = self.run_bounded_tool(
            "activate_generation.reset_deadman",
            "systemctl",
            &["reset-failed", &timer_unit, &service_unit],
        ) {
            eprintln!("onixos-converged: note: reset-failed after disarming deadman timer: {err}");
        }
        Ok(())
    }

    fn stop_transient_switch_unit(&self, unit_name: &str) {
        let service_unit = format!("{unit_name}.service");
        if let Err(err) = self.run_bounded_tool(
            "activate_generation.stop_switch",
            "systemctl",
            &["stop", &service_unit],
        ) {
            eprintln!("onixos-converged: warning: failed to stop '{service_unit}': {err}");
        }
        if let Err(err) = self.run_bounded_tool(
            "activate_generation.reset_switch",
            "systemctl",
            &["reset-failed", &service_unit],
        ) {
            eprintln!("onixos-converged: warning: failed to reset-failed '{service_unit}': {err}");
        }
    }

    fn run_detached_switch(
        &self,
        stage: &str,
        unit_name: &str,
        gen_store_path: &str,
    ) -> Result<(), ConvergeDaemonError> {
        let disk_gen = resolve_store_path_on_disk(&self.store_root, gen_store_path)?;
        let switch_bin = disk_gen.join("bin/switch-to-configuration");
        if !switch_bin.is_file() {
            return Err(ConvergeDaemonError::HostPort {
                stage: stage.to_owned(),
                detail: format!("missing activation binary '{}'", switch_bin.display()),
            });
        }
        // Reset any leftover failed state on the transient unit name before starting.
        let service_unit = format!("{unit_name}.service");
        if let Err(err) = self.run_bounded_tool(
            "activate_generation.reset_before_switch",
            "systemctl",
            &["reset-failed", &service_unit],
        ) {
            eprintln!("onixos-converged: note: pre-switch reset-failed '{service_unit}': {err}");
        }
        let unit_arg = format!("--unit={unit_name}");
        let timeout_secs = self.command_timeout_ms.div_ceil(1_000).max(1);
        let timeout_prop = format!("--property=TimeoutStartSec={timeout_secs}");
        let runtime_prop = format!("--property=RuntimeMaxSec={timeout_secs}");
        let switch_bin_str = switch_bin.to_string_lossy().into_owned();
        self.run_bounded_tool(
            stage,
            "systemd-run",
            &[
                "--wait",
                "--pipe",
                "--service-type=oneshot",
                &unit_arg,
                "--property=StandardInput=null",
                &timeout_prop,
                &runtime_prop,
                &switch_bin_str,
                "switch",
            ],
        )
    }

    fn query_unit_active_state(&self, unit_name: &str) -> Result<String, ConvergeDaemonError> {
        let service_unit = format!("{unit_name}.service");
        let out = self.run_bounded_tool_capture(
            "finalize_pending_switch.unit_state",
            "systemctl",
            &["show", "-p", "ActiveState", "--value", &service_unit],
        )?;
        Ok(out.trim().to_owned())
    }

    fn execute_immediate_rollback(
        &self,
        prev_gen_path: &str,
        prev_gen_num: Option<u64>,
        switch_unit: &str,
        rollback_unit: &str,
    ) -> String {
        self.stop_transient_switch_unit(switch_unit);
        let rb_profile = self.rollback_profile_switch(
            "activate_generation.rollback_profile",
            prev_gen_path,
            prev_gen_num,
        );
        let rb_switch = self.run_detached_switch(
            "activate_generation.rollback_switch",
            rollback_unit,
            prev_gen_path,
        );
        match (rb_profile, rb_switch) {
            (Ok(()), Ok(())) => {
                if let Err(disarm_err) = self.disarm_deadman_rollback_timer() {
                    eprintln!(
                        "onixos-converged: warning: failed to disarm deadman timer after rollback: {disarm_err}"
                    );
                }
                if let Err(clear_err) = clear_pending_switch_marker(&self.pending_switch_path) {
                    eprintln!(
                        "onixos-converged: warning: failed to clear pending switch marker after rollback: {clear_err}"
                    );
                }
                "immediate rollback to previous generation succeeded".to_owned()
            }
            (Err(e), _) | (_, Err(e)) => {
                format!("immediate rollback failed ({e}); dead-man rollback timer remains armed")
            }
        }
    }
}

impl ConvergeHostPort for SystemConvergeHostPort {
    fn acquire_gc_lock(&self) -> Result<Option<ConvergenceLockGuard>, ConvergeDaemonError> {
        let guard = ConvergenceLockGuard::acquire_exclusive(&self.gc_lock_path)?;
        Ok(Some(guard))
    }

    fn record_pending_switch(
        &self,
        marker: &PendingSwitchMarker,
    ) -> Result<(), ConvergeDaemonError> {
        save_pending_switch_marker(&self.pending_switch_path, marker)
    }

    fn finalize_pending_switch_if_present(
        &self,
    ) -> Result<Option<PendingSwitchOutcome>, ConvergeDaemonError> {
        let Some(marker) = load_pending_switch_marker(&self.pending_switch_path)? else {
            return Ok(None);
        };
        let unit_state = self.query_unit_active_state(&marker.switch_unit)?;
        if unit_state == "activating" || unit_state == "active" {
            return Ok(Some(PendingSwitchOutcome::StillSwitching { marker }));
        }

        let short_id = marker.generation_blake3.get(..12).unwrap_or("target");
        let rollback_unit = format!("onixos-converged-rollback-{short_id}");

        if unit_state == "failed" {
            let note = self.execute_immediate_rollback(
                &marker.prev_gen_store_path,
                None,
                &marker.switch_unit,
                &rollback_unit,
            );
            return Ok(Some(PendingSwitchOutcome::FailedOrRolledBack {
                marker,
                reason: format!("detached switch unit entered failed state after restart; {note}"),
            }));
        }

        let current_target =
            fs::read_link(&self.current_system_link).map_err(|err| ConvergeDaemonError::Io {
                path: self.current_system_link.display().to_string(),
                detail: err.to_string(),
            })?;
        let current_gen = current_target.to_string_lossy().into_owned();
        if current_gen != marker.target_gen_store_path {
            if let Err(err) = self.rollback_profile_switch(
                "finalize_pending_switch.restore_profile",
                &marker.prev_gen_store_path,
                None,
            ) {
                eprintln!(
                    "onixos-converged: warning: failed to restore boot profile after aborted switch: {err}"
                );
            }
            if let Err(err) = self.disarm_deadman_rollback_timer() {
                eprintln!(
                    "onixos-converged: note: disarming deadman timer after aborted/rolled-back switch: {err}"
                );
            }
            clear_pending_switch_marker(&self.pending_switch_path)?;
            return Ok(Some(PendingSwitchOutcome::FailedOrRolledBack {
                marker,
                reason: format!(
                    "post-restart /run/current-system points to '{current_gen}' instead of target (restored boot profile / already rolled back)"
                ),
            }));
        }

        let failed_units = self.collect_failed_units()?;
        if !failed_units.is_empty() {
            let note = self.execute_immediate_rollback(
                &marker.prev_gen_store_path,
                None,
                &marker.switch_unit,
                &rollback_unit,
            );
            return Ok(Some(PendingSwitchOutcome::FailedOrRolledBack {
                marker,
                reason: format!(
                    "post-restart failed units detected ({}); {note}",
                    failed_units.join(", ")
                ),
            }));
        }

        // Healthy post-restart convergence: disarm dead-man rollback timer and clear marker!
        self.disarm_deadman_rollback_timer()?;
        clear_pending_switch_marker(&self.pending_switch_path)?;
        Ok(Some(PendingSwitchOutcome::ConfirmedHealthy { marker }))
    }

    fn collect_live_telemetry(&self) -> Result<LiveHostTelemetry, ConvergeDaemonError> {
        let current_target =
            fs::read_link(&self.current_system_link).map_err(|err| ConvergeDaemonError::Io {
                path: self.current_system_link.display().to_string(),
                detail: err.to_string(),
            })?;
        let current_gen_store_path = current_target.to_string_lossy().into_owned();
        let current_gen_blake3 = compute_generation_path_blake3(&current_gen_store_path)?;

        let disk_free_bytes =
            fs2::available_space(&self.root_fs_path).map_err(|err| ConvergeDaemonError::Io {
                path: self.root_fs_path.display().to_string(),
                detail: err.to_string(),
            })?;
        let disk_total_bytes =
            fs2::total_space(&self.root_fs_path).map_err(|err| ConvergeDaemonError::Io {
                path: self.root_fs_path.display().to_string(),
                detail: err.to_string(),
            })?;
        let failed_units = self.collect_failed_units()?;
        let raft_commit_index = match &self.raft_status_file {
            Some(status_path) => load_local_raft_commit_index(status_path)?,
            None => None,
        };
        let reported_ms = SystemConvergeClock.now_ms()?;

        Ok(LiveHostTelemetry {
            schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
            host: self.host.clone(),
            endpoint_id: self.endpoint_id.clone(),
            current_gen_store_path,
            current_gen_blake3,
            running_pid_exe_hashes: BTreeMap::new(),
            disk_free_bytes,
            disk_total_bytes,
            failed_units,
            raft_commit_index,
            reported_ms,
        })
    }

    fn fetch_store_closure(
        &self,
        gen_store_path: &str,
        gen_blake3: &str,
    ) -> Result<(), ConvergeDaemonError> {
        validate_nix_store_path(gen_store_path, "gen_store_path")?;
        validate_canonical_blake3_hex(gen_blake3, "gen_blake3")?;

        let disk_path = resolve_store_path_on_disk(&self.store_root, gen_store_path)?;
        if fs::metadata(&disk_path).is_ok() {
            return Ok(());
        }
        let Some(backend) = &self.closure_fetch_backend else {
            return Err(ConvergeDaemonError::HostPort {
                stage: "fetch_store_closure".to_owned(),
                detail: format!(
                    "generation '{gen_store_path}' is not present locally and no closure fetch backend was configured"
                ),
            });
        };
        backend.validate()?;

        match backend {
            ClosureFetchBackend::MantleIrohMesh {
                mantle_bin,
                fleet_config,
                peer_endpoint,
            } => {
                if !fleet_config.is_file() {
                    return Err(ConvergeDaemonError::HostPort {
                        stage: "fetch_store_closure.mantle_iroh_mesh".to_owned(),
                        detail: format!(
                            "fleet_config '{}' does not exist or is not a file",
                            fleet_config.display()
                        ),
                    });
                }
                let mantle_bin_str = mantle_bin.to_string_lossy().into_owned();
                let fleet_cfg_str = fleet_config.to_string_lossy().into_owned();
                let mut argv: Vec<&str> = vec![
                    "fetch",
                    "--fleet-config",
                    &fleet_cfg_str,
                    "--store-path",
                    gen_store_path,
                    "--expected-blake3",
                    gen_blake3,
                    "--json",
                ];
                if let Some(peer_ep) = peer_endpoint.as_deref() {
                    argv.push("--peer");
                    argv.push(peer_ep);
                }
                let stdout = self.run_bounded_tool_capture(
                    "fetch_store_closure.mantle_iroh_mesh",
                    &mantle_bin_str,
                    &argv,
                )?;
                parse_mantle_fetch_stdout_verified(&stdout, gen_store_path, gen_blake3)?;
            }
            ClosureFetchBackend::NixCopy { source_uri } => {
                // Enforce Nix trusted-public-keys signature verification (NEVER pass --no-check-sigs).
                self.run_bounded_tool(
                    "fetch_store_closure",
                    "nix",
                    &["copy", "--from", source_uri.as_str(), gen_store_path],
                )?;
            }
        }

        if fs::metadata(&disk_path).is_err() {
            return Err(ConvergeDaemonError::HostPort {
                stage: "fetch_store_closure".to_owned(),
                detail: format!(
                    "generation path '{gen_store_path}' missing at '{}' after closure fetch completed",
                    disk_path.display()
                ),
            });
        }
        Ok(())
    }

    fn activate_generation(
        &self,
        gen_store_path: &str,
        gen_blake3: &str,
    ) -> Result<(), ConvergeDaemonError> {
        validate_nix_store_path(gen_store_path, "gen_store_path")?;
        validate_canonical_blake3_hex(gen_blake3, "gen_blake3")?;

        // Snapshot current generation before mutating the system profile so we can roll back.
        let prev_target =
            fs::read_link(&self.current_system_link).map_err(|err| ConvergeDaemonError::Io {
                path: self.current_system_link.display().to_string(),
                detail: err.to_string(),
            })?;
        let prev_gen_path = prev_target.to_string_lossy().into_owned();
        validate_nix_store_path(&prev_gen_path, "previous_gen_store_path")?;

        let prev_gen_num = match &self.profile_switch_backend {
            ProfileSwitchBackend::NativeAtomicSymlink {
                profile_dir,
                profile_name,
            } => read_active_profile_generation_num(
                profile_dir,
                profile_name,
                "activate_generation.snapshot_profile",
            )?,
            ProfileSwitchBackend::NixEnvProfile { .. } => None,
        };

        let short_id = gen_blake3.get(..12).unwrap_or("target");
        let switch_unit = format!("onixos-converged-switch-{short_id}");
        let rollback_unit = format!("onixos-converged-rollback-{short_id}");

        // 1. Arm a dead-man rollback timer BEFORE mutating the boot profile so even if
        //    switch-to-configuration restarts onixos-converged mid-flight, systemd restores
        //    both the boot profile and previous generation automatically.
        if let Err(arm_err) = self.arm_deadman_rollback_timer(&prev_gen_path, prev_gen_num) {
            if let Err(clear_err) = clear_pending_switch_marker(&self.pending_switch_path) {
                eprintln!(
                    "onixos-converged: warning: failed to clear pending switch marker after arm_deadman error: {clear_err}"
                );
            }
            return Err(arm_err);
        }

        // 2. Update boot profile so the generation persists across reboots (zero-Nix native or nix-env).
        if let Err(profile_err) = self.apply_profile_switch(gen_store_path) {
            if let Err(disarm_err) = self.disarm_deadman_rollback_timer() {
                eprintln!(
                    "onixos-converged: warning: failed to disarm deadman timer after profile error: {disarm_err}"
                );
            }
            if let Err(clear_err) = clear_pending_switch_marker(&self.pending_switch_path) {
                eprintln!(
                    "onixos-converged: warning: failed to clear pending switch marker after profile error: {clear_err}"
                );
            }
            return Err(profile_err);
        }

        // 3. Run detached oneshot systemd-run switch bounded by TimeoutStartSec + RuntimeMaxSec.
        let switch_res = self.run_detached_switch(
            "activate_generation.detached_switch",
            &switch_unit,
            gen_store_path,
        );

        // 4. Post-switch health gate: verify zero failed systemd units and active generation link.
        let post_check_res = match switch_res {
            Ok(()) => match self.collect_failed_units() {
                Ok(failed) if !failed.is_empty() => Err(ConvergeDaemonError::HostPort {
                    stage: "activate_generation.post_switch_health".to_owned(),
                    detail: format!("post-switch failed units detected: {}", failed.join(", ")),
                }),
                Ok(_) => match fs::read_link(&self.current_system_link) {
                    Ok(link_target) if link_target.to_string_lossy() == gen_store_path => Ok(()),
                    Ok(link_target) => Err(ConvergeDaemonError::HostPort {
                        stage: "activate_generation.post_switch_health".to_owned(),
                        detail: format!(
                            "/run/current-system points to '{}' instead of '{gen_store_path}'",
                            link_target.display()
                        ),
                    }),
                    Err(err) => Err(ConvergeDaemonError::Io {
                        path: self.current_system_link.display().to_string(),
                        detail: err.to_string(),
                    }),
                },
                Err(err) => Err(err),
            },
            Err(err) => Err(err),
        };

        if let Err(activate_err) = post_check_res {
            // Stop the forward transient switch unit first so rollback can never race it.
            let rollback_note = self.execute_immediate_rollback(
                &prev_gen_path,
                prev_gen_num,
                &switch_unit,
                &rollback_unit,
            );
            return Err(ConvergeDaemonError::HostPort {
                stage: "activate_generation".to_owned(),
                detail: format!("activation failed ({activate_err}); {rollback_note}"),
            });
        }

        // 5. Post-switch health check passed: disarm dead-man rollback timer and clear marker.
        self.disarm_deadman_rollback_timer()?;
        clear_pending_switch_marker(&self.pending_switch_path)?;
        Ok(())
    }

    fn load_qemu_receipt(
        &self,
        _gen_blake3: &str,
        receipt_blake3: &str,
    ) -> Result<Option<VerifyJobResult>, ConvergeDaemonError> {
        validate_canonical_blake3_hex(receipt_blake3, "receipt_blake3")?;
        let Some(dir) = &self.receipt_dir else {
            return Ok(None);
        };
        let candidate = dir.join(format!("{receipt_blake3}.json"));
        let meta = match fs::symlink_metadata(&candidate) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(ConvergeDaemonError::Io {
                    path: candidate.display().to_string(),
                    detail: err.to_string(),
                });
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(ConvergeDaemonError::HostPort {
                stage: "load_qemu_receipt".to_owned(),
                detail: format!(
                    "refusing non-regular or symlink receipt path '{}'",
                    candidate.display()
                ),
            });
        }
        let raw = read_bounded_utf8(&candidate, self.max_receipt_bytes)?;
        let parsed: VerifyJobResult =
            serde_json::from_str(&raw).map_err(|err| ConvergeDaemonError::InvalidJson {
                context: candidate.display().to_string(),
                detail: err.to_string(),
            })?;
        Ok(Some(parsed))
    }
}

pub(super) const PINNED_SYSTEM_BIN_DIRS: &[&str] =
    &["/run/current-system/sw/bin", "/usr/bin", "/bin"];
pub(super) const PINNED_SYSTEM_PATH_ENV: &str = "/run/current-system/sw/bin:/usr/bin:/bin";

pub(super) fn pinned_tool_environment() -> Vec<(OsString, OsString)> {
    vec![
        (
            OsString::from("PATH"),
            OsString::from(PINNED_SYSTEM_PATH_ENV),
        ),
        (OsString::from("LC_ALL"), OsString::from("C")),
    ]
}

pub(super) fn resolve_executable_path(program: &str) -> Option<PathBuf> {
    if program.is_empty() || program.contains('\0') {
        return None;
    }
    let direct = Path::new(program);
    if direct.is_absolute() {
        return direct.is_file().then(|| direct.to_owned());
    }
    // Reject relative paths containing path separators (e.g. `./systemctl`, `../bin/ln`).
    if program.contains('/') || program.contains('\\') || program == "." || program == ".." {
        return None;
    }
    for dir in PINNED_SYSTEM_BIN_DIRS {
        let candidate = Path::new(dir).join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
