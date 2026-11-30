//! Broadcast watch and SSE fanout hub with bounded admission and lag eviction.
//!
//! Fans out committed events over [`tokio::sync::broadcast`] without spawning
//! one OS thread per subscriber, enforcing [`MAX_CONCURRENT_WATCH_STREAMS`] via
//! an atomic semaphore and RAII subscriber guards. Slow subscribers that fall
//! behind [`WATCH_BROADCAST_CAPACITY`] receive an explicit
//! [`WatchItem::ResyncRequired`] frame and are closed cleanly without affecting
//! healthy subscribers.

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast};

use crate::HttpResponse;

/// Default maximum concurrent watch / SSE streams admitted by one [`WatchHub`].
pub const MAX_CONCURRENT_WATCH_STREAMS: usize = 10_240;

/// Default ring capacity for [`tokio::sync::broadcast`] watch fanout
/// (aligned with `kiln_core::fleet::watch::MAX_WATCH_RING_EVENTS`).
pub const WATCH_BROADCAST_CAPACITY: usize = 4_096;

/// Named bounds configuring a [`WatchHub`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WatchHubConfig {
    pub max_subscribers: usize,
    pub broadcast_capacity: usize,
}

impl Default for WatchHubConfig {
    fn default() -> Self {
        Self {
            max_subscribers: MAX_CONCURRENT_WATCH_STREAMS,
            broadcast_capacity: WATCH_BROADCAST_CAPACITY,
        }
    }
}

/// One item yielded by a [`WatchSubscription`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchItem<T> {
    /// A replayed or live committed event.
    Event(T),
    /// The subscriber fell behind the broadcast ring by `lagged_count` events
    /// and MUST perform a full resync; the subscription closes immediately after
    /// yielding this item.
    ResyncRequired { lagged_count: u64 },
}

/// Error returned when a new watch subscription cannot be admitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchSubscribeError {
    /// Active subscriber count reached the configured `limit`.
    Saturated { active: usize, limit: usize },
    /// The hub has been closed and no longer accepts new subscribers.
    Closed,
}

impl WatchSubscribeError {
    /// HTTP status code associated with this admission failure (`503`).
    #[must_use]
    pub const fn http_status(self) -> u16 {
        503
    }

    /// Build a bounded JSON [`HttpResponse`] describing this admission failure.
    #[must_use]
    pub fn into_http_response(self) -> HttpResponse {
        match self {
            Self::Saturated { active, limit } => HttpResponse::error(
                self.http_status(),
                "watch_hub_saturated",
                format!("watch stream limit reached ({active}/{limit})"),
            ),
            Self::Closed => HttpResponse::error(
                self.http_status(),
                "watch_hub_closed",
                "watch hub is shutting down",
            ),
        }
    }
}

impl fmt::Display for WatchSubscribeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Saturated { active, limit } => {
                write!(f, "watch hub saturated ({active}/{limit} active streams)")
            }
            Self::Closed => f.write_str("watch hub closed"),
        }
    }
}

impl std::error::Error for WatchSubscribeError {}

/// Error returned by [`WatchSubscription::try_recv`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchTryRecvError {
    /// No replayed or live event is currently buffered.
    Empty,
    /// The subscription has closed (either because the hub closed or because
    /// a prior [`WatchItem::ResyncRequired`] evicted this slow subscriber).
    Closed,
}

impl fmt::Display for WatchTryRecvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("no watch item available"),
            Self::Closed => f.write_str("watch subscription closed"),
        }
    }
}

impl std::error::Error for WatchTryRecvError {}

struct WatchHubInner<T> {
    tx: broadcast::Sender<T>,
    permits: Arc<Semaphore>,
    active_subscribers: Arc<AtomicUsize>,
    max_subscribers: usize,
    broadcast_capacity: usize,
    closed: AtomicBool,
}

/// Shared broadcast fanout hub for watch and SSE subscribers.
pub struct WatchHub<T> {
    inner: Arc<WatchHubInner<T>>,
}

impl<T> Clone for WatchHub<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<T> fmt::Debug for WatchHub<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WatchHub")
            .field(
                "active_subscribers",
                &self.inner.active_subscribers.load(Ordering::Relaxed),
            )
            .field("max_subscribers", &self.inner.max_subscribers)
            .field("broadcast_capacity", &self.inner.broadcast_capacity)
            .field("closed", &self.inner.closed.load(Ordering::Relaxed))
            .finish()
    }
}

impl<T: Clone + Send + 'static> Default for WatchHub<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone + Send + 'static> WatchHub<T> {
    /// Create a [`WatchHub`] with [`WatchHubConfig::default`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(WatchHubConfig::default())
    }

    /// Create a [`WatchHub`] with explicit admission and ring capacity bounds.
    ///
    /// Zero `broadcast_capacity` is clamped to `1` so the underlying broadcast
    /// channel never panics.
    #[must_use]
    pub fn with_config(config: WatchHubConfig) -> Self {
        let broadcast_capacity = config.broadcast_capacity.max(1);
        let (tx, _rx) = broadcast::channel(broadcast_capacity);
        Self {
            inner: Arc::new(WatchHubInner {
                tx,
                permits: Arc::new(Semaphore::new(config.max_subscribers)),
                active_subscribers: Arc::new(AtomicUsize::new(0)),
                max_subscribers: config.max_subscribers,
                broadcast_capacity,
                closed: AtomicBool::new(false),
            }),
        }
    }

    /// Publish one event to all currently active subscribers.
    ///
    /// Returns the number of live receivers notified (`0` if there are no
    /// active subscribers or the hub has been closed).
    pub fn publish(&self, event: T) -> usize {
        if self.is_closed() {
            return 0;
        }
        self.inner.tx.send(event).unwrap_or(0)
    }

    /// Close the hub against new subscriptions.
    pub fn close(&self) {
        self.inner.closed.store(true, Ordering::Release);
        self.inner.permits.close();
    }

    /// Whether [`WatchHub::close`] has been called.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Acquire)
    }

    /// Current number of active admitted subscribers.
    #[must_use]
    pub fn active_subscribers(&self) -> usize {
        self.inner.active_subscribers.load(Ordering::Acquire)
    }

    /// Configured maximum concurrent subscriber limit.
    #[must_use]
    pub fn max_subscribers(&self) -> usize {
        self.inner.max_subscribers
    }

    /// Configured broadcast ring capacity.
    #[must_use]
    pub fn broadcast_capacity(&self) -> usize {
        self.inner.broadcast_capacity
    }

    /// Subscribe to live events starting from now without historical replay.
    ///
    /// # Errors
    /// Returns [`WatchSubscribeError::Closed`] if the hub is closed or
    /// [`WatchSubscribeError::Saturated`] if `max_subscribers` are active.
    pub fn subscribe(&self) -> Result<WatchSubscription<T>, WatchSubscribeError> {
        self.subscribe_with_replay(std::iter::empty())
    }

    /// Subscribe to live events after draining a pre-collected `replay` sequence.
    ///
    /// # Errors
    /// Returns [`WatchSubscribeError::Closed`] if the hub is closed or
    /// [`WatchSubscribeError::Saturated`] if `max_subscribers` are active.
    pub fn subscribe_with_replay<I>(
        &self,
        replay: I,
    ) -> Result<WatchSubscription<T>, WatchSubscribeError>
    where
        I: IntoIterator<Item = T>,
    {
        let guard = self.admit_subscriber()?;
        let rx = self.inner.tx.subscribe();
        let replay_queue: VecDeque<T> = replay.into_iter().collect();
        Ok(WatchSubscription {
            replay: replay_queue,
            rx,
            evicted: false,
            _guard: guard,
        })
    }

    /// Subscribe to the live broadcast channel *before* running `collect_replay`
    /// so events published concurrently while snapshotting replay history are
    /// never lost across the replay-to-tail handoff.
    ///
    /// # Errors
    /// Returns [`WatchSubscribeError`] on admission refusal, or `Err(E)` if
    /// `collect_replay` fails (releasing the admitted subscriber slot).
    pub fn subscribe_with_replay_fn<F, I, E>(
        &self,
        collect_replay: F,
    ) -> Result<Result<WatchSubscription<T>, E>, WatchSubscribeError>
    where
        F: FnOnce() -> Result<I, E>,
        I: IntoIterator<Item = T>,
    {
        let guard = self.admit_subscriber()?;
        let rx = self.inner.tx.subscribe();
        match collect_replay() {
            Ok(items) => Ok(Ok(WatchSubscription {
                replay: items.into_iter().collect(),
                rx,
                evicted: false,
                _guard: guard,
            })),
            Err(err) => {
                drop(guard);
                Ok(Err(err))
            }
        }
    }

    fn admit_subscriber(&self) -> Result<SubscriberPermitGuard, WatchSubscribeError> {
        if self.is_closed() {
            return Err(WatchSubscribeError::Closed);
        }
        let permit = match Arc::clone(&self.inner.permits).try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                if self.is_closed() {
                    return Err(WatchSubscribeError::Closed);
                }
                return Err(WatchSubscribeError::Saturated {
                    active: self.active_subscribers(),
                    limit: self.inner.max_subscribers,
                });
            }
        };
        let active = Arc::clone(&self.inner.active_subscribers);
        active.fetch_add(1, Ordering::AcqRel);
        Ok(SubscriberPermitGuard {
            _permit: permit,
            active,
        })
    }
}

struct SubscriberPermitGuard {
    _permit: OwnedSemaphorePermit,
    active: Arc<AtomicUsize>,
}

impl Drop for SubscriberPermitGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

/// One admitted subscriber stream receiving replayed then live events.
///
/// Dropping this handle automatically releases its admission permit and
/// decrements [`WatchHub::active_subscribers`].
pub struct WatchSubscription<T> {
    replay: VecDeque<T>,
    rx: broadcast::Receiver<T>,
    evicted: bool,
    _guard: SubscriberPermitGuard,
}

impl<T> fmt::Debug for WatchSubscription<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WatchSubscription")
            .field("pending_replay", &self.replay.len())
            .field("evicted", &self.evicted)
            .finish()
    }
}

impl<T: Clone + Send + 'static> WatchSubscription<T> {
    /// Receive the next replayed or live [`WatchItem`].
    ///
    /// Yields `Some(WatchItem::ResyncRequired { lagged_count })` once when this
    /// subscriber falls behind the broadcast ring, then marks the subscription
    /// evicted so subsequent calls return `None`.
    pub async fn recv(&mut self) -> Option<WatchItem<T>> {
        if self.evicted {
            return None;
        }
        if let Some(event) = self.replay.pop_front() {
            return Some(WatchItem::Event(event));
        }
        match self.rx.recv().await {
            Ok(event) => Some(WatchItem::Event(event)),
            Err(broadcast::error::RecvError::Lagged(lagged_count)) => {
                self.evicted = true;
                Some(WatchItem::ResyncRequired { lagged_count })
            }
            Err(broadcast::error::RecvError::Closed) => {
                self.evicted = true;
                None
            }
        }
    }

    /// Attempt to receive the next available [`WatchItem`] without awaiting.
    ///
    /// # Errors
    /// Returns [`WatchTryRecvError::Empty`] if no item is immediately ready or
    /// [`WatchTryRecvError::Closed`] if the subscription has closed or been
    /// evicted after a prior [`WatchItem::ResyncRequired`].
    pub fn try_recv(&mut self) -> Result<WatchItem<T>, WatchTryRecvError> {
        if self.evicted {
            return Err(WatchTryRecvError::Closed);
        }
        if let Some(event) = self.replay.pop_front() {
            return Ok(WatchItem::Event(event));
        }
        match self.rx.try_recv() {
            Ok(event) => Ok(WatchItem::Event(event)),
            Err(broadcast::error::TryRecvError::Lagged(lagged_count)) => {
                self.evicted = true;
                Ok(WatchItem::ResyncRequired { lagged_count })
            }
            Err(broadcast::error::TryRecvError::Empty) => Err(WatchTryRecvError::Empty),
            Err(broadcast::error::TryRecvError::Closed) => {
                self.evicted = true;
                Err(WatchTryRecvError::Closed)
            }
        }
    }

    /// Whether this subscription has been evicted due to lag or channel closure.
    #[must_use]
    pub const fn is_evicted(&self) -> bool {
        self.evicted
    }

    /// Number of buffered replay events still pending before live tailing.
    #[must_use]
    pub fn pending_replay(&self) -> usize {
        self.replay.len()
    }
}
