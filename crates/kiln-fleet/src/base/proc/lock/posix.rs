const STOP_POLL_STEP_MS: u64 = 20;
const STOP_MAX_POLLS: u32 = 100;

pub(super) fn check_signal(signals: &super::HoldSignals) -> Option<(&'static str, i32)> {
    if signals.sigint.load(std::sync::atomic::Ordering::SeqCst) {
        Some(("SIGINT", super::EXIT_SIGINT))
    } else if signals.sigterm.load(std::sync::atomic::Ordering::SeqCst) {
        Some(("SIGTERM", super::EXIT_SIGTERM))
    } else {
        None
    }
}

#[cfg(any(
    target_os = "android",
    target_os = "freebsd",
    target_os = "haiku",
    all(target_os = "linux", not(target_env = "uclibc")),
))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChildPoll {
    Alive,
    ExitedUnreaped,
    AlreadyReaped,
}

#[cfg(any(
    target_os = "android",
    target_os = "freebsd",
    target_os = "haiku",
    all(target_os = "linux", not(target_env = "uclibc")),
))]
fn poll_child_unreaped(pid: nix::unistd::Pid) -> ChildPoll {
    match nix::sys::wait::waitid(
        nix::sys::wait::Id::Pid(pid),
        nix::sys::wait::WaitPidFlag::WEXITED
            | nix::sys::wait::WaitPidFlag::WNOWAIT
            | nix::sys::wait::WaitPidFlag::WNOHANG,
    ) {
        Ok(nix::sys::wait::WaitStatus::StillAlive) | Err(nix::errno::Errno::EINTR) => {
            ChildPoll::Alive
        }
        Ok(_) => ChildPoll::ExitedUnreaped,
        Err(nix::errno::Errno::ECHILD) => ChildPoll::AlreadyReaped,
        Err(_) => ChildPoll::ExitedUnreaped,
    }
}

#[cfg(unix)]
fn send_group_signal(pgid: nix::unistd::Pid, signal: nix::sys::signal::Signal) {
    if let Err(error) = nix::sys::signal::killpg(pgid, signal) {
        crate::log::warn(
            "hold.killpg_ignored",
            serde_json::json!({ "pgid": pgid.as_raw(), "error": error.to_string() }),
        );
    }
}

fn force_kill_and_wait(child: &mut std::process::Child) {
    if let Err(error) = child.kill() {
        crate::log::warn(
            "hold.child_kill_ignored",
            serde_json::json!({ "error": error.to_string() }),
        );
    }
    if let Err(error) = child.wait() {
        crate::log::warn(
            "hold.child_wait_ignored",
            serde_json::json!({ "error": error.to_string() }),
        );
    }
}

#[cfg(unix)]
pub(super) fn terminate_child(child: &mut std::process::Child) {
    let Ok(raw_pid) = i32::try_from(child.id()) else {
        if !matches!(child.try_wait(), Ok(Some(_))) {
            force_kill_and_wait(child);
        }
        return;
    };
    let pgid = nix::unistd::Pid::from_raw(raw_pid);

    #[cfg(any(
        target_os = "android",
        target_os = "freebsd",
        target_os = "haiku",
        all(target_os = "linux", not(target_env = "uclibc")),
    ))]
    {
        terminate_unix_waitid(pgid, child);
    }

    #[cfg(not(any(
        target_os = "android",
        target_os = "freebsd",
        target_os = "haiku",
        all(target_os = "linux", not(target_env = "uclibc")),
    )))]
    {
        terminate_unix_fallback(pgid, child);
    }
}

#[cfg(any(
    target_os = "android",
    target_os = "freebsd",
    target_os = "haiku",
    all(target_os = "linux", not(target_env = "uclibc")),
))]
fn terminate_unix_waitid(pgid: nix::unistd::Pid, child: &mut std::process::Child) {
    match poll_child_unreaped(pgid) {
        ChildPoll::AlreadyReaped => return,
        ChildPoll::ExitedUnreaped => {
            send_group_signal(pgid, nix::sys::signal::Signal::SIGKILL);
            if let Err(error) = child.wait() {
                crate::log::warn(
                    "hold.child_wait_ignored",
                    serde_json::json!({ "error": error.to_string() }),
                );
            }
            return;
        }
        ChildPoll::Alive => {}
    }
    send_group_signal(pgid, nix::sys::signal::Signal::SIGTERM);
    for _ in 0..STOP_MAX_POLLS {
        match poll_child_unreaped(pgid) {
            ChildPoll::AlreadyReaped => return,
            ChildPoll::ExitedUnreaped => break,
            ChildPoll::Alive => {}
        }
        std::thread::sleep(std::time::Duration::from_millis(STOP_POLL_STEP_MS));
    }
    send_group_signal(pgid, nix::sys::signal::Signal::SIGKILL);
    force_kill_and_wait(child);
}

#[cfg(all(
    unix,
    not(any(
        target_os = "android",
        target_os = "freebsd",
        target_os = "haiku",
        all(target_os = "linux", not(target_env = "uclibc")),
    ))
))]
fn terminate_unix_fallback(pgid: nix::unistd::Pid, child: &mut std::process::Child) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    send_group_signal(pgid, nix::sys::signal::Signal::SIGTERM);
    for _ in 0..STOP_MAX_POLLS {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) => {}
        }
        std::thread::sleep(std::time::Duration::from_millis(STOP_POLL_STEP_MS));
    }
    send_group_signal(pgid, nix::sys::signal::Signal::SIGKILL);
    force_kill_and_wait(child);
}

#[cfg(not(unix))]
pub(super) fn terminate_child(child: &mut std::process::Child) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    force_kill_and_wait(child);
}

pub(super) fn exit_outcome(status: std::process::ExitStatus) -> (i32, String) {
    if let Some(code) = status.code() {
        return (code, format!("exit {code}"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        if let Some(sig) = status.signal() {
            return (128_i32.saturating_add(sig), format!("signal {sig}"));
        }
    }
    (super::EXIT_REFUSED, "exit unknown".to_owned())
}
