pub(crate) const SSE_STREAM_LIFETIME_MS: u64 = 45 * 60 * 1_000;
pub(crate) const SSE_DISCONNECT_POLL_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(200);
pub(crate) const SSE_KEEPALIVE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);
pub(crate) const SSE_KEEPALIVE_INTERVAL_MS: u64 = 15 * 1_000;
pub(crate) const FLEET_HEARTBEAT_INTERVAL_MS: u64 = 4 * 1_000;
pub(crate) const MAX_SSE_SUBSCRIBER_QUEUE: usize = 64;
pub(crate) const EVENT_HUB_SCHEMA: &str = "kiln.events.v1";
pub(crate) const CHANNEL_CI: usize = 0;
pub(crate) const CHANNEL_FLEET: usize = 1;
pub(crate) const CHANNEL_CAIRN: usize = 2;
pub(crate) const CHANNEL_ATTENTION: usize = 3;

#[derive(Clone, Debug)]
pub(crate) struct CachedFleetData {
    pub(crate) available: bool,
    pub(crate) version: Option<String>,
    pub(crate) snapshot_bytes: Option<std::sync::Arc<Vec<u8>>>,
    pub(crate) claims_bytes: Option<std::sync::Arc<Vec<u8>>>,
    pub(crate) decisions_bytes: Option<std::sync::Arc<Vec<u8>>>,
    pub(crate) attempts_bytes: Option<std::sync::Arc<Vec<u8>>>,
}

#[derive(Clone, Debug)]
pub(crate) enum BroadcastEvent {
    Ci {
        data: std::sync::Arc<Vec<u8>>,
    },
    Fleet {
        version: String,
        data: std::sync::Arc<Vec<u8>>,
    },
    FleetUnavailable {
        data: std::sync::Arc<Vec<u8>>,
    },
    Cairn {
        data: std::sync::Arc<Vec<u8>>,
    },
    Attention {
        data: std::sync::Arc<Vec<u8>>,
    },
    Repositories {
        data: std::sync::Arc<Vec<u8>>,
    },
}

impl BroadcastEvent {
    pub(crate) const fn channel_index(&self) -> usize {
        match self {
            Self::Ci { .. } | Self::Repositories { .. } => CHANNEL_CI,
            Self::Fleet { .. } | Self::FleetUnavailable { .. } => CHANNEL_FLEET,
            Self::Cairn { .. } => CHANNEL_CAIRN,
            Self::Attention { .. } => CHANNEL_ATTENTION,
        }
    }

    pub(crate) fn event_name(&self) -> &'static str {
        match self {
            Self::Ci { .. } => "ci",
            Self::Fleet { .. } | Self::FleetUnavailable { .. } => "fleet",
            Self::Cairn { .. } => "cairn",
            Self::Attention { .. } => "attention",
            Self::Repositories { .. } => "repositories",
        }
    }

    pub(crate) fn payload(&self) -> &[u8] {
        match self {
            Self::Ci { data }
            | Self::Fleet { data, .. }
            | Self::FleetUnavailable { data }
            | Self::Cairn { data }
            | Self::Attention { data }
            | Self::Repositories { data } => data.as_slice(),
        }
    }
}

#[derive(Default)]
pub(crate) struct SubscriberQueue {
    pub(crate) events: std::collections::VecDeque<BroadcastEvent>,
    pub(crate) closed: bool,
}

pub(crate) struct SubscriberHandle {
    pub(crate) id: u64,
    pub(crate) channels: [bool; 4],
    pub(crate) queue: std::sync::Arc<(std::sync::Mutex<SubscriberQueue>, std::sync::Condvar)>,
}

pub(crate) struct InitialSnapshot {
    pub(crate) ci_version: u64,
    pub(crate) fleet_version: Option<String>,
    pub(crate) events: Vec<BroadcastEvent>,
}
