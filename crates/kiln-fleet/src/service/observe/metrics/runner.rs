//! Local `/proc` + `nvidia-smi` and bounded remote SSH resource probes.

pub(super) struct RemoteProbeBatch<'a> {
    pub(super) remotes: &'a [kiln_adapter_herdr::HerdrMachine],
    pub(super) path_env: &'a str,
    pub(super) environment: &'a [(std::ffi::OsString, std::ffi::OsString)],
    pub(super) now_ms: u64,
    pub(super) cached: &'a super::lru::PressureCache,
    pub(super) cancelled: &'a std::sync::atomic::AtomicBool,
}

#[derive(Clone, Copy)]
enum ProbeSection {
    None,
    Meminfo,
    Gpu,
}

pub(super) fn probe_remotes_parallel(batch: &RemoteProbeBatch<'_>) {
    if batch.cancelled.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(batch.remotes.len());
        for machine in batch.remotes {
            handles.push(scope.spawn(move || {
                if batch.cancelled.load(std::sync::atomic::Ordering::Acquire) {
                    return None;
                }
                probe_remote(machine, batch.path_env, batch.environment, batch.now_ms)
                    .ok()
                    .map(|pressure| (machine.label.clone(), pressure))
            }));
        }
        let mut updates = Vec::with_capacity(handles.len());
        for handle in handles {
            if let Ok(Some(entry)) = handle.join() {
                updates.push(entry);
            }
        }
        if !batch.cancelled.load(std::sync::atomic::Ordering::Acquire) {
            for (label, pressure) in updates {
                let _inserted = batch.cached.insert(label, pressure);
            }
        }
    });
}

fn resolve_in_path(binary: &str, path_env: &str) -> std::path::PathBuf {
    for dir in std::env::split_paths(path_env) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return candidate;
        }
    }
    std::path::PathBuf::from(binary)
}

struct ProbeBuffers {
    meminfo: String,
    gpu: String,
}

fn append_section_line(section: ProbeSection, line: &str, buffers: &mut ProbeBuffers) {
    match section {
        ProbeSection::None => {}
        ProbeSection::Meminfo => {
            buffers.meminfo.push_str(line);
            buffers.meminfo.push('\n');
        }
        ProbeSection::Gpu => {
            buffers.gpu.push_str(line);
            buffers.gpu.push('\n');
        }
    }
}

/// Parse the structured stdout produced by the remote probe script into a
/// validated [`kiln_adapter_herdr::HostPressure`].
///
/// # Errors
/// Returns a diagnostic when required sections are missing or invalid.
pub fn parse_combined_probe_output(
    raw: &str,
    observed_at_ms: u64,
) -> Result<kiln_adapter_herdr::HostPressure, String> {
    let mut logical_cpus: Option<u32> = None;
    let mut loadavg: Option<&str> = None;
    let mut buffers = ProbeBuffers {
        meminfo: String::with_capacity(raw.len()),
        gpu: String::with_capacity(raw.len()),
    };
    let mut section = ProbeSection::None;

    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("CPUS:") {
            logical_cpus = Some(
                rest.trim()
                    .parse::<u32>()
                    .map_err(|_| "invalid CPUS count in probe output".to_owned())?,
            );
            section = ProbeSection::None;
            continue;
        }
        if let Some(rest) = line.strip_prefix("LOADAVG:") {
            loadavg = Some(rest.trim());
            section = ProbeSection::None;
            continue;
        }
        match line.trim() {
            "MEMINFO" => section = ProbeSection::Meminfo,
            "GPU" => section = ProbeSection::Gpu,
            _ => append_section_line(section, line, &mut buffers),
        }
    }

    let cpus = logical_cpus.ok_or_else(|| "missing CPUS header in probe output".to_owned())?;
    let load = loadavg.ok_or_else(|| "missing LOADAVG header in probe output".to_owned())?;
    let gpu_opt = (!buffers.gpu.trim().is_empty()).then_some(buffers.gpu.as_str());
    kiln_adapter_herdr::parse_linux_proc_pressure(
        load,
        &buffers.meminfo,
        cpus,
        gpu_opt,
        observed_at_ms,
    )
}

pub(super) fn probe_local(
    path_env: &str,
    environment: &[(std::ffi::OsString, std::ffi::OsString)],
    now_ms: u64,
) -> Result<kiln_adapter_herdr::HostPressure, String> {
    let loadavg = std::fs::read_to_string("/proc/loadavg")
        .map_err(|error| format!("read /proc/loadavg: {error}"))?;
    let meminfo = std::fs::read_to_string("/proc/meminfo")
        .map_err(|error| format!("read /proc/meminfo: {error}"))?;
    let parallelism = std::thread::available_parallelism()
        .map_err(|error| format!("read available parallelism: {error}"))?;
    let cpus = u32::try_from(parallelism.get())
        .map_err(|_| "available parallelism exceeds u32 range".to_owned())?;
    let gpu_csv = probe_local_nvidia_smi(path_env, environment);
    kiln_adapter_herdr::parse_linux_proc_pressure(
        &loadavg,
        &meminfo,
        cpus,
        gpu_csv.as_deref(),
        now_ms,
    )
}

fn probe_local_nvidia_smi(
    path_env: &str,
    environment: &[(std::ffi::OsString, std::ffi::OsString)],
) -> Option<String> {
    let bin = resolve_in_path("nvidia-smi", path_env);
    let mut child = crate::exec::Child::new(
        &bin,
        std::path::Path::new("/"),
        super::limits::PRESSURE_PROBE_TIMEOUT_MS,
        super::limits::MAX_PRESSURE_PROBE_BYTES,
    )
    .args([
        "--query-gpu=utilization.gpu,memory.used,memory.total",
        "--format=csv,noheader,nounits",
    ]);
    for (name, value) in environment {
        child = child.env(name.clone(), value.clone());
    }
    let output = child.run().ok()?;
    if output.exit_code != Some(0) {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    (!text.trim().is_empty()).then_some(text)
}

fn probe_remote(
    machine: &kiln_adapter_herdr::HerdrMachine,
    path_env: &str,
    environment: &[(std::ffi::OsString, std::ffi::OsString)],
    now_ms: u64,
) -> Result<kiln_adapter_herdr::HostPressure, String> {
    let target = machine
        .ssh_target
        .as_deref()
        .ok_or_else(|| format!("machine {} has no ssh_target", machine.label))?;
    let mut child = if let Some(helper) =
        crate::runtime::env_var_os(super::limits::PRESSURE_HELPER_ENV)
            .filter(|value| !value.is_empty())
    {
        crate::exec::Child::new(
            std::path::Path::new(&helper),
            std::path::Path::new("/"),
            super::limits::PRESSURE_PROBE_TIMEOUT_MS,
            super::limits::MAX_PRESSURE_PROBE_BYTES,
        )
        .args([target])
    } else {
        let ssh_bin = resolve_in_path("ssh", path_env);
        crate::exec::Child::new(
            &ssh_bin,
            std::path::Path::new("/"),
            super::limits::PRESSURE_PROBE_TIMEOUT_MS,
            super::limits::MAX_PRESSURE_PROBE_BYTES,
        )
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=2",
            target,
            super::limits::REMOTE_PROBE_SCRIPT,
        ])
    };
    for (name, value) in environment {
        child = child.env(name.clone(), value.clone());
    }
    let output = child.run()?;
    if output.exit_code != Some(0) {
        return Err(format!(
            "remote pressure probe exited with {:?}",
            output.exit_code
        ));
    }
    let raw = String::from_utf8(output.stdout)
        .map_err(|_| "remote pressure probe returned non-UTF-8 stdout".to_owned())?;
    parse_combined_probe_output(&raw, now_ms)
}
