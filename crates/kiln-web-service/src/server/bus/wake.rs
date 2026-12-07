//! Event-driven wakeups for the blocking coordinator watcher threads.
//!
//! The watcher threads are plain OS threads, while change notification uses
//! `tokio::sync::watch` generations (commit announcements from the engine and
//! wake requests from the hub). This module parks the calling thread on those
//! channels: `changed()` futures stay registered while the thread is parked, so
//! a commit unparks the watcher in microseconds, and an idle watcher costs
//! nothing between heartbeats. No runtime is required.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use tokio::sync::watch;

struct ThreadWaker(std::thread::Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

/// Why a blocked watcher resumed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WakeReason {
    /// The engine announced a newly committed state version.
    Commit,
    /// A mutation site requested a watcher pass through the hub.
    Hub,
    /// Neither channel changed within the heartbeat interval.
    Heartbeat,
    /// The stop flag was observed or a sender was dropped.
    Stopped,
}

/// Park until the engine commits, the hub requests a pass, `stop` is raised
/// (callers raise it and then wake the hub), or `heartbeat` elapses.
///
/// A change that landed before this call is reported immediately because
/// `watch` receivers compare generations, so no wakeup can be lost between a
/// watcher pass and the next wait.
pub(crate) fn wait_for_change(
    commits: &mut watch::Receiver<u64>,
    hub: &mut watch::Receiver<u64>,
    stop: &AtomicBool,
    heartbeat: Duration,
) -> WakeReason {
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let deadline = Instant::now() + heartbeat;
    let mut commit_changed = pin!(commits.changed());
    let mut hub_changed = pin!(hub.changed());
    loop {
        if stop.load(Ordering::Acquire) {
            return WakeReason::Stopped;
        }
        if let Poll::Ready(result) = commit_changed.as_mut().poll(&mut cx) {
            return if result.is_ok() {
                WakeReason::Commit
            } else {
                WakeReason::Stopped
            };
        }
        if let Poll::Ready(result) = hub_changed.as_mut().poll(&mut cx) {
            return if result.is_ok() {
                WakeReason::Hub
            } else {
                WakeReason::Stopped
            };
        }
        let Some(remaining) = deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
        else {
            return WakeReason::Heartbeat;
        };
        std::thread::park_timeout(remaining);
    }
}

/// Park until the hub requests a pass or `timeout` elapses; `true` when the hub changed.
pub(crate) fn wait_for_hub(hub: &mut watch::Receiver<u64>, timeout: Duration) -> bool {
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let deadline = Instant::now() + timeout;
    let mut hub_changed = pin!(hub.changed());
    loop {
        if let Poll::Ready(result) = hub_changed.as_mut().poll(&mut cx) {
            return result.is_ok();
        }
        let Some(remaining) = deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
        else {
            return false;
        };
        std::thread::park_timeout(remaining);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_unparks_blocked_watcher_without_waiting_for_heartbeat() {
        let (commit_tx, mut commit_rx) = watch::channel(0_u64);
        let (_hub_tx, mut hub_rx) = watch::channel(0_u64);
        let stop = AtomicBool::new(false);
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            commit_tx.send_replace(1);
            commit_tx
        });
        let started = Instant::now();
        let reason = wait_for_change(&mut commit_rx, &mut hub_rx, &stop, Duration::from_secs(30));
        assert_eq!(reason, WakeReason::Commit);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(sender.join().is_ok());
    }

    #[test]
    fn change_before_wait_is_not_lost_and_heartbeat_bounds_idle_wait() {
        let (commit_tx, mut commit_rx) = watch::channel(0_u64);
        let (hub_tx, mut hub_rx) = watch::channel(0_u64);
        let stop = AtomicBool::new(false);
        hub_tx.send_replace(1);
        assert_eq!(
            wait_for_change(&mut commit_rx, &mut hub_rx, &stop, Duration::from_secs(30)),
            WakeReason::Hub
        );
        assert_eq!(
            wait_for_change(&mut commit_rx, &mut hub_rx, &stop, Duration::from_millis(15)),
            WakeReason::Heartbeat
        );
        stop.store(true, Ordering::Release);
        assert_eq!(
            wait_for_change(&mut commit_rx, &mut hub_rx, &stop, Duration::from_secs(30)),
            WakeReason::Stopped
        );
        drop(commit_tx);
    }

    #[test]
    fn hub_wait_returns_on_change_or_timeout() {
        let (hub_tx, mut hub_rx) = watch::channel(0_u64);
        assert!(!wait_for_hub(&mut hub_rx, Duration::from_millis(10)));
        hub_tx.send_replace(1);
        assert!(wait_for_hub(&mut hub_rx, Duration::from_secs(30)));
    }
}
