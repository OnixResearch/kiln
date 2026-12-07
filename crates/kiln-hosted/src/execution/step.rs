use super::*;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use bounded_exec::{
    CommandSpec, Completion, EnvironmentMode, ExecutionLimits, Input, OutcomePolicy, RunRequest,
    TerminationScope,
};
use serde_json::{Value, json};

pub(super) struct StepRequest<'a> {
    pub(super) backend: &'a Backend,
    pub(super) workspace: &'a Path,
    pub(super) step: &'a crate::pipelines::CompiledStep,
    pub(super) environment: &'a BTreeMap<String, String>,
    pub(super) unit: &'a str,
    pub(super) timeout_ms: u64,
    pub(super) output_limit: usize,
}
pub(super) fn request(
    program: PathBuf,
    args: Vec<OsString>,
    timeout_ms: u64,
    output: usize,
    input: Input,
) -> Result<RunRequest, String> {
    Ok(RunRequest {
        command: CommandSpec {
            program,
            args,
            current_dir: PathBuf::from("/"),
            environment_mode: EnvironmentMode::Clear,
            environment: vec![],
            input,
        },
        limits: ExecutionLimits {
            timeout_ms,
            stdin_max_bytes: 1_048_576,
            stdout_max_bytes: output,
            stderr_max_bytes: output,
            poll_interval_ms: 10,
            teardown_timeout_ms: 2000,
        },
        termination_scope: TerminationScope::ProcessGroup,
        outcome_policy: OutcomePolicy::new(vec![0], true, true).map_err(|e| format!("{e:?}"))?,
    })
}
pub(crate) fn manager_request(
    config: &Config,
    program: PathBuf,
    args: Vec<OsString>,
    timeout_ms: u64,
    output: usize,
    input: Input,
) -> Result<RunRequest, String> {
    let mut run = request(program, args, timeout_ms, output, input)?;
    run.command.environment.push((
        "XDG_RUNTIME_DIR".into(),
        config.manager_runtime_directory.as_os_str().to_owned(),
    ));
    Ok(run)
}
/// Reviewed systemd unit properties. `collect` marks the VMM unit, which also
/// receives `NoNewPrivileges=yes`; customer step units do not.
pub(super) fn unit_properties(config: &Config, timeout_ms: u64, collect: bool) -> Vec<String> {
    let mut properties = vec![
        format!("MemoryMax={}", config.memory_bytes),
        "MemorySwapMax=0".into(),
        format!("TasksMax={}", config.processes),
        format!("CPUQuota={}%", config.cpu_percent),
        format!("RuntimeMaxSec={}ms", timeout_ms.saturating_add(1000)),
        "KillMode=control-group".into(),
        "SendSIGKILL=yes".into(),
        "TimeoutStopSec=2s".into(),
    ];
    if collect {
        properties.push("NoNewPrivileges=yes".into());
    }
    properties
}

/// `systemd-run` arguments placing one process tree in the attempt unit with the
/// reviewed cgroup limits, followed by `env -i`. `collect` unloads the unit even
/// after failure so a later process in the same attempt can reuse its name.
pub(crate) fn unit_command(
    config: &Config,
    unit: &str,
    timeout_ms: u64,
    collect: bool,
) -> Result<Vec<OsString>, String> {
    let mut service = vec![
        OsString::from("--user"),
        OsString::from("--wait"),
        OsString::from("--pipe"),
        OsString::from(format!("--unit={unit}")),
    ];
    if collect {
        service.push(OsString::from("--collect"));
    }
    for property in unit_properties(config, timeout_ms, collect) {
        service.push(OsString::from(format!("--property={property}")));
    }
    service.push(config.env.verify()?.into_os_string());
    service.push(OsString::from("-i"));
    Ok(service)
}
pub(crate) fn systemctl(
    config: &Config,
    args: &[&str],
) -> Result<bounded_exec::ExecutionOutput, String> {
    systemctl_until(
        config,
        args,
        Instant::now() + std::time::Duration::from_millis(5000),
    )
}

pub(crate) fn systemctl_until(
    config: &Config,
    args: &[&str],
    deadline: Instant,
) -> Result<bounded_exec::ExecutionOutput, String> {
    let executable = config.systemctl.verify()?;
    let timeout_ms = u64::try_from(
        deadline
            .saturating_duration_since(Instant::now())
            .as_millis(),
    )
    .unwrap_or(u64::MAX);
    if timeout_ms == 0 {
        return Err("systemctl deadline exhausted".into());
    }
    bounded_exec::run(manager_request(
        config,
        executable,
        std::iter::once(OsString::from("--user"))
            .chain(args.iter().map(OsString::from))
            .collect(),
        timeout_ms,
        16384,
        Input::Null,
    )?)
    .map_err(|e| e.to_string())
}
/// Stop is owned and bounded. Missing, inactive, or failed units with no cgroup
/// are authoritative systemd cleanup observations; any ambiguity retains a slot.
pub(crate) fn cleanup_unit(config: &Config, unit: &str) -> bool {
    let stopped = systemctl(config, &["stop", unit]);
    if stopped.as_ref().is_err() {
        return false;
    }
    let Ok(output) = systemctl(
        config,
        &[
            "show",
            unit,
            "--property=LoadState",
            "--property=ActiveState",
            "--property=ControlGroup",
        ],
    ) else {
        return false;
    };
    if output.completion != Completion::Exited || output.stdout.truncated {
        return false;
    }
    let text = String::from_utf8_lossy(&output.stdout.bytes);
    let properties = text
        .lines()
        .filter_map(|l| l.split_once('='))
        .collect::<BTreeMap<_, _>>();
    properties.get("ControlGroup") == Some(&"")
        && (matches!(properties.get("ActiveState"), Some(&"inactive" | &"failed"))
            || properties.get("LoadState") == Some(&"not-found"))
}
pub(super) fn run_step(
    config: &Config,
    request: StepRequest<'_>,
    cancellation: &AtomicBool,
) -> Result<StepObservation, String> {
    let StepRequest {
        backend,
        workspace,
        step,
        environment,
        unit,
        timeout_ms,
        output_limit,
    } = request;
    let root = tempfile::Builder::new()
        .prefix("kiln-hosted-root-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let mut service = unit_command(config, unit, timeout_ms, false)?;
    let input = match backend {
        Backend::Namespaces {
            unshare,
            jq,
            mount,
            shell,
            runtime_roots,
            network: _,
        } => {
            let unshare_path = unshare.verify()?;
            let jq_path = jq.verify()?;
            let mount_path = mount.verify()?;
            let shell_path = shell.verify()?;
            let env_path = config.env.verify()?;
            let unshare_dir = unshare_path
                .parent()
                .ok_or("unshare executable has no parent directory")?;
            let setpriv_path = {
                let candidate = unshare_dir.join("setpriv");
                if candidate.is_file() {
                    candidate
                } else {
                    let mount_dir = mount_path
                        .parent()
                        .ok_or("mount executable has no parent directory")?;
                    let fallback = mount_dir.join("setpriv");
                    if !fallback.is_file() {
                        return Err("setpriv executable unavailable in util-linux store dir".into());
                    }
                    fallback
                }
            };
            let coreutils_dir = env_path
                .parent()
                .ok_or("env executable has no parent directory")?;
            let chroot_path = coreutils_dir.join("chroot");
            let mkdir_path = coreutils_dir.join("mkdir");
            let ln_path = coreutils_dir.join("ln");
            let env_exec_path = coreutils_dir.join("env");
            if !chroot_path.is_file()
                || !mkdir_path.is_file()
                || !ln_path.is_file()
                || !env_exec_path.is_file()
            {
                return Err("required coreutils executables unavailable in env store dir".into());
            }
            let data = json!({
                "root": root.path(),
                "workspace": workspace,
                "mount": mount_path,
                "setpriv": setpriv_path,
                "chroot": chroot_path,
                "mkdir": mkdir_path,
                "ln": ln_path,
                "env_bin": env_exec_path,
                "runtime_roots": runtime_roots,
                "shell": shell_path,
                "run": step.run,
                "env": environment,
                "cwd": step.working_directory,
                "bash": matches!(step.shell, crate::pipelines::Shell::Bash),
            });
            let payload = serde_json::to_vec(&data).map_err(|e| e.to_string())?;
            if payload.len() > 1_048_576 {
                return Err("namespace request exceeds protocol bound".into());
            }
            let payload_path = root.path().join("namespace-request.json");
            std::fs::write(&payload_path, payload).map_err(|e| e.to_string())?;
            service.extend([
                unshare_path.into_os_string(),
                "--user".into(),
                "--map-root-user".into(),
                "--mount".into(),
                "--pid".into(),
                "--fork".into(),
                "--kill-child=KILL".into(),
                "--net".into(),
                "--ipc".into(),
                "--uts".into(),
                shell_path.into_os_string(),
                "-e".into(),
                "-c".into(),
                NAMESPACE_INIT.into(),
                "kiln-namespace-init".into(),
                jq_path.into_os_string(),
                payload_path.into_os_string(),
            ]);
            Input::Null
        }
        Backend::Qemu {
            qemu,
            kernel,
            initramfs,
            root_image,
            guest_shell,
            acceleration,
            ..
        } => {
            service.push(qemu.verify()?.into_os_string());
            let mut args = vec![
                "-nodefaults".to_string(),
                "-no-user-config".into(),
                "-nographic".into(),
                "-no-reboot".into(),
                "-monitor".into(),
                "none".into(),
                "-serial".into(),
                "stdio".into(),
                "-m".into(),
                (config.memory_bytes / 1_048_576)
                    .saturating_sub(32)
                    .max(32)
                    .to_string(),
                "-smp".into(),
                "1".into(),
                "-accel".into(),
                acceleration.clone(),
                "-sandbox".into(),
                "on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny".into(),
                "-kernel".into(),
                kernel.verify()?.to_string_lossy().into_owned(),
                "-initrd".into(),
                initramfs.verify()?.to_string_lossy().into_owned(),
                "-append".into(),
                "console=ttyS0 panic=-1 rdinit=/init quiet".into(),
                "-virtfs".into(),
                format!(
                    "local,path={},mount_tag=kilnsource,security_model=mapped-xattr",
                    workspace
                        .to_str()
                        .filter(|p| !p.contains(','))
                        .ok_or("VM workspace path encoding denied")?
                ),
            ];
            if let Some(image) = root_image {
                let path = image.verify()?;
                if path.to_string_lossy().contains(',') {
                    return Err("VM image path invalid".into());
                }
                args.extend([
                    "-drive".into(),
                    format!("file={},format=raw,if=virtio,readonly=on", path.display()),
                ]);
            }
            let payload=serde_json::to_vec(&json!({"schema":"kiln.hosted.guest.v1","shell":guest_shell,"run":step.run,"env":environment,"cwd":step.working_directory,"bash":matches!(step.shell,crate::pipelines::Shell::Bash)})).map_err(|e|e.to_string())?;
            if payload.len() > 1_048_576 {
                return Err("VM request exceeds protocol bound".into());
            }
            let payload_path = root.path().join("guest-request.json");
            std::fs::write(&payload_path, payload).map_err(|e| e.to_string())?;
            args.extend([
                "-fw_cfg".into(),
                format!("name=opt/kiln/request,file={}", payload_path.display()),
            ]);
            service.extend(args.into_iter().map(OsString::from));
            Input::Null
        }
        Backend::Firecracker { .. }
        | Backend::CloudHypervisor { .. }
        | Backend::Unikernel { .. } => {
            return Err("microVM runners execute whole jobs, not single steps".into());
        }
    };
    let started = Instant::now();
    let observed = bounded_exec::run_with_cancellation(
        manager_request(
            config,
            config.systemd_run.verify()?,
            service,
            timeout_ms,
            output_limit,
            input,
        )?,
        cancellation,
    );
    let cleaned = cleanup_unit(config, unit);
    // The private root is safe to remove only after the owning unit is gone.
    if !cleaned {
        let _retained = root.keep();
    }
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match observed {
        Ok(output) => {
            let cancelled = output.completion == Completion::Cancelled;
            let stdout = String::from_utf8_lossy(&output.stdout.bytes).into_owned();
            let mut guest = None;
            let mut qemu_success = true;
            if matches!(backend, Backend::Qemu { .. }) {
                guest = stdout
                    .lines()
                    .filter_map(|line| line.strip_prefix("KILN_RESULT:"))
                    .next_back()
                    .and_then(|line| serde_json::from_str::<Value>(line).ok());
                qemu_success = guest.as_ref().is_some_and(|r| {
                    r.get("schema") == Some(&json!("kiln.hosted.guest.v1"))
                        && r.get("exit_code") == Some(&json!(0))
                });
            }
            Ok(step_observation(
                ProcessFacts {
                    name: &step.name,
                    exited: output.completion == Completion::Exited,
                    timed_out: output.completion == Completion::TimedOut,
                    cancelled,
                    exit_code: output.exit_code,
                    signal: output.signal,
                    stdout,
                    stderr: String::from_utf8_lossy(&output.stderr.bytes).into_owned(),
                    stdout_truncated: output.stdout.truncated,
                    stderr_truncated: output.stderr.truncated,
                    elapsed_ms,
                    cleaned,
                },
                qemu_success,
                guest,
            ))
        }
        Err(error) => {
            let (state, cancelled) =
                infrastructure_failure_state(cancellation.load(Ordering::Acquire), cleaned);
            Ok(StepObservation {
                success: false,
                cancelled,
                cleaned,
                value: json!({"name":step.name,"state":state,"reason":error.to_string(),"cleaned":cleaned,"elapsed_ms":elapsed_ms}),
            })
        }
    }
}
