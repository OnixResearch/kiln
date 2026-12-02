use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::os::unix::process::ExitStatusExt;

use nix::sys::time::TimeValLike;

struct ParsedHelperArgs {
    stdout: std::path::PathBuf,
    stderr: std::path::PathBuf,
    program: std::path::PathBuf,
    usage: std::path::PathBuf,
    limits: Option<crate::execution::IsolationPolicy>,
}

fn next_flag_value(
    arguments: &mut impl Iterator<Item = std::ffi::OsString>,
    flag: &str,
) -> Option<std::ffi::OsString> {
    if arguments.next().as_deref() != Some(std::ffi::OsStr::new(flag)) {
        return None;
    }
    arguments.next()
}

fn parse_helper_args(
    selector: Option<std::ffi::OsString>,
    arguments: &mut impl Iterator<Item = std::ffi::OsString>,
) -> Option<ParsedHelperArgs> {
    if selector.as_deref() != Some(std::ffi::OsStr::new("--stdout")) {
        return None;
    }
    let stdout = std::path::PathBuf::from(arguments.next()?);
    let stderr = std::path::PathBuf::from(next_flag_value(arguments, "--stderr")?);
    let usage = std::path::PathBuf::from(next_flag_value(arguments, "--usage")?);
    let limits_raw = next_flag_value(arguments, "--limits")?.into_string().ok()?;
    let limits: Option<crate::execution::IsolationPolicy> =
        serde_json::from_str(&limits_raw).ok()?;
    let program = std::path::PathBuf::from(next_flag_value(arguments, "--")?);
    if [&stdout, &stderr, &program, &usage]
        .iter()
        .any(|path| !path.is_absolute())
    {
        return None;
    }
    Some(ParsedHelperArgs {
        stdout,
        stderr,
        program,
        usage,
        limits,
    })
}

/// Bounded Exec owns this adapter and its child process group. Each newly exec'd
/// adapter spawns exactly one child; its child rusage cannot include other jobs.
pub(crate) fn run_main(mut arguments: impl Iterator<Item = std::ffi::OsString>) -> i32 {
    let selector = arguments.next();
    if selector.as_deref() == Some(std::ffi::OsStr::new("--limit-child")) {
        return limit_main(arguments);
    }
    if selector.as_deref() == Some(std::ffi::OsStr::new("--measure-child")) {
        return measure_main(arguments);
    }
    let Some(parsed) = parse_helper_args(selector, &mut arguments) else {
        return 2;
    };
    let connected = std::os::unix::net::UnixStream::connect(&parsed.stdout).and_then(|stdout| {
        std::os::unix::net::UnixStream::connect(&parsed.stderr).map(|stderr| (stdout, stderr))
    });
    let Ok((stdout, stderr)) = connected else {
        return 126;
    };
    let stdout: std::os::fd::OwnedFd = stdout.into();
    let stderr: std::os::fd::OwnedFd = stderr.into();
    if parsed
        .limits
        .as_ref()
        .is_some_and(|policy| policy.admit().is_err())
    {
        return 126;
    }
    let mut command = std::process::Command::new(parsed.program);
    command
        .args(arguments)
        .stdout(std::process::Stdio::from(stdout))
        .stderr(std::process::Stdio::from(stderr));
    observe(command, parsed.limits.is_none().then_some(&parsed.usage))
}

const MAX_EINTR_RETRIES: u32 = 1024;

/// Called inside the namespace for isolated jobs, outside it for legacy jobs.
/// A single child is waited here, so kernel accounting includes actual job CPU.
fn observe(mut command: std::process::Command, usage: Option<&std::path::Path>) -> i32 {
    let Ok(mut process) = command.spawn() else {
        return 126;
    };
    let mut waited = None;
    for _ in 0..MAX_EINTR_RETRIES {
        match process.wait() {
            Ok(status) => {
                waited = Some(status);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => (),
            Err(_) => return 126,
        }
    }
    let Some(status) = waited else {
        return 126;
    };
    let code = status
        .code()
        .unwrap_or_else(|| status.signal().map_or(126, |signal| 128 + signal));
    let Some(usage) = usage else {
        return code;
    };
    if write_rusage(usage, code).is_err() {
        return 126;
    }
    code
}

fn write_rusage(usage: &std::path::Path, code: i32) -> Result<(), std::io::Error> {
    // There are no prior child processes in this freshly exec'd adapter. Unlike
    // RUSAGE_CHILDREN in a worker daemon, this is one step's exact child cohort.
    let resources = nix::sys::resource::getrusage(nix::sys::resource::UsageWho::RUSAGE_CHILDREN)
        .map_err(|_| std::io::Error::other("rusage unavailable"))?;
    let user_us = u64::try_from(resources.user_time().num_microseconds())
        .map_err(|_| std::io::Error::other("negative user rusage"))?;
    let system_us = u64::try_from(resources.system_time().num_microseconds())
        .map_err(|_| std::io::Error::other("negative system rusage"))?;
    let max_rss_kb = u64::try_from(resources.max_rss())
        .map_err(|_| std::io::Error::other("negative rss rusage"))?;
    let record = super::ResourceRecord {
        exit_code: code,
        cpu_time_us: user_us.saturating_add(system_us),
        peak_memory_bytes: max_rss_kb.saturating_mul(1024),
    };
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(usage)?;
    let bytes = serde_json::to_vec(&record).map_err(std::io::Error::other)?;
    file.write_all(&bytes)
}

fn measure_main(mut arguments: impl Iterator<Item = std::ffi::OsString>) -> i32 {
    let Some(usage) = arguments.next().map(std::path::PathBuf::from) else {
        return 2;
    };
    let Some(encoded) = arguments.next() else {
        return 2;
    };
    if !usage.is_absolute() || arguments.next().as_deref() != Some(std::ffi::OsStr::new("--")) {
        return 2;
    }
    let Some(program) = arguments.next().map(std::path::PathBuf::from) else {
        return 2;
    };
    if !program.is_absolute() {
        return 2;
    }
    let Ok((executable, mut args)) = entry_command() else {
        return 126;
    };
    args.extend([
        std::ffi::OsString::from("--limit-child"),
        encoded,
        std::ffi::OsString::from("--"),
        program.into_os_string(),
    ]);
    let mut command = std::process::Command::new(executable);
    command.args(args).args(arguments);
    observe(command, Some(&usage))
}

/// Resource limits belong to the command, not to the process which must retain
/// its resource report. exec preserves the owned PID and Bounded Exec group.
fn limit_main(mut arguments: impl Iterator<Item = std::ffi::OsString>) -> i32 {
    let Some(encoded) = arguments.next().and_then(|v| v.into_string().ok()) else {
        return 2;
    };
    let Ok(policy) = serde_json::from_str::<crate::execution::IsolationPolicy>(&encoded) else {
        return 2;
    };
    if policy.admit().is_err() || arguments.next().as_deref() != Some(std::ffi::OsStr::new("--")) {
        return 2;
    }
    let Some(program) = arguments.next().map(std::path::PathBuf::from) else {
        return 2;
    };
    if !program.is_absolute() {
        return 2;
    }
    let mut command = std::process::Command::new(program);
    command.args(arguments);
    for (resource, bound) in [
        (nix::sys::resource::Resource::RLIMIT_CPU, policy.cpu_seconds),
        (
            nix::sys::resource::Resource::RLIMIT_AS,
            policy.address_space_bytes,
        ),
        (
            nix::sys::resource::Resource::RLIMIT_FSIZE,
            policy.maximum_file_bytes,
        ),
        (
            nix::sys::resource::Resource::RLIMIT_NOFILE,
            policy.maximum_open_files,
        ),
    ] {
        if nix::sys::resource::setrlimit(resource, bound, bound).is_err() {
            return 126;
        }
    }
    let _error = command.exec();
    126
}

pub(crate) fn entry_command() -> Result<(std::path::PathBuf, Vec<std::ffi::OsString>), String> {
    let executable = std::env::current_exe().map_err(|_| "worker executable unavailable")?;
    #[cfg(not(test))]
    let args = vec![std::ffi::OsString::from("stream-child")];
    // Unit-test executables are libtest, not the deployed CLI. Both accounting
    // and quota launchers use this same real helper entry, never a fake runner.
    #[cfg(test)]
    let args = vec![
        std::ffi::OsString::from("--exact"),
        std::ffi::OsString::from("jobrunner::exec::pipe::tests::child_entry"),
        std::ffi::OsString::from("--ignored"),
        std::ffi::OsString::from("--nocapture"),
        std::ffi::OsString::from("--"),
    ];
    Ok((executable, args))
}

pub(crate) fn helper_command(
    spec: &super::HelperSpec<'_>,
) -> Result<(std::path::PathBuf, Vec<std::ffi::OsString>), String> {
    let (executable, mut args) = entry_command()?;
    args.extend([
        std::ffi::OsString::from("--stdout"),
        spec.stdout.as_os_str().to_owned(),
        std::ffi::OsString::from("--stderr"),
        spec.stderr.as_os_str().to_owned(),
        std::ffi::OsString::from("--usage"),
        spec.usage.as_os_str().to_owned(),
        std::ffi::OsString::from("--limits"),
        std::ffi::OsString::from(
            serde_json::to_string(&spec.limits)
                .map_err(|_| "worker resource policy encoding failed")?,
        ),
        std::ffi::OsString::from("--"),
        spec.program.as_os_str().to_owned(),
    ]);
    args.extend(spec.argv.iter().map(std::ffi::OsString::from));
    Ok((executable, args))
}
