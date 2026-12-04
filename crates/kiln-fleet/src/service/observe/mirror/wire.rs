//! Fixed outbound requests, bounds, and inbound JSON-RPC wire frames for Herdr Core.

pub(super) const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
// Core gives its remote terminal.list calls up to three seconds each, in parallel.
pub(super) const RPC_TIMEOUT_MS: u64 = 5_000;
pub(super) const RPC_TIMEOUT: std::time::Duration =
    std::time::Duration::from_millis(RPC_TIMEOUT_MS);
// Core sends a heartbeat every 15 seconds by default.
pub(super) const STREAM_TIMEOUT_MS: u64 = 30_000;
pub(super) const COALESCE_MS: u64 = 250;
pub(super) const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
#[cfg(test)]
pub(super) const MAX_FRAME_BYTES_U64: u64 = 4 * 1024 * 1024;

// All outbound bytes are fixed. Configuration and Core's data never become RPC inputs.
pub(super) const HELLO: &[u8] =
    b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"hello\",\"params\":{\"generation\":1}}\n";
pub(super) const LIST: &[u8] =
    b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"terminal.list\",\"params\":{\"all\":false}}\n";
pub(super) const SUBSCRIBE: &[u8] =
    b"{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"events.subscribe\",\"params\":{}}\n";

#[derive(serde::Deserialize)]
pub(super) enum Protocol {
    #[serde(rename = "2.0")]
    JsonRpc2,
}

#[derive(serde::Deserialize)]
pub(super) struct Reply<T> {
    #[serde(rename = "jsonrpc")]
    pub(super) _jsonrpc: Protocol,
    pub(super) id: u64,
    pub(super) result: Option<T>,
    pub(super) error: Option<serde::de::IgnoredAny>,
}

#[derive(serde::Deserialize)]
pub(super) struct Hello<'a> {
    pub(super) generation: u32,
    #[serde(borrow)]
    pub(super) version: std::borrow::Cow<'a, str>,
    #[serde(rename = "framed")]
    pub(super) is_framed: bool,
}

#[derive(serde::Deserialize)]
pub(super) struct Subscription {
    #[serde(rename = "seq")]
    pub(super) _seq: u64,
    #[serde(rename = "terminals")]
    pub(super) _terminals: serde::de::IgnoredAny,
}

#[derive(serde::Deserialize)]
pub(super) struct Notification {
    #[serde(rename = "jsonrpc")]
    pub(super) _jsonrpc: Protocol,
    pub(super) id: Option<serde::de::IgnoredAny>,
    pub(super) method: Notice,
    #[serde(rename = "params")]
    pub(super) _params: NoticeParams,
}

#[derive(serde::Deserialize)]
pub(super) struct NoticeParams {
    #[serde(rename = "seq")]
    pub(super) _seq: u64,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Notice {
    Event,
    Missed,
    Heartbeat,
}

#[derive(serde::Deserialize)]
pub(super) struct TerminalList<'a> {
    #[serde(borrow)]
    pub(super) terminals: Vec<Terminal<'a>>,
    // Core 0.1.19 omits this field when no machines are configured.
    #[serde(borrow, default = "crate::runtime::default_empty_vec")]
    pub(super) machines: Vec<Machine<'a>>,
}

#[derive(serde::Deserialize)]
pub(super) struct Machine<'a> {
    #[serde(borrow)]
    pub(super) name: std::borrow::Cow<'a, str>,
    pub(super) state: MachineState,
}

#[derive(serde::Deserialize)]
pub(super) struct Terminal<'a> {
    #[serde(borrow)]
    pub(super) address: std::borrow::Cow<'a, str>,
    pub(super) state: Lifecycle,
    pub(super) status: Option<ProgramStatus>,
    #[serde(default)]
    pub(super) status_ms: Option<u64>,
    #[serde(default)]
    pub(super) turn: Option<u64>,
    #[serde(default)]
    pub(super) cwd: Option<String>,
    #[serde(default)]
    pub(super) foreground: Option<Foreground>,
    #[serde(default)]
    pub(super) labels: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub(super) name: Option<String>,
    #[serde(default)]
    pub(super) parent: Option<String>,
    #[serde(default)]
    pub(super) reported: Option<bool>,
    #[serde(default)]
    pub(super) title: Option<String>,
}

#[derive(serde::Deserialize)]
pub(super) struct Foreground {
    #[serde(default)]
    pub(super) name: Option<String>,
    #[serde(default)]
    pub(super) cwd: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum MachineState {
    Connected,
    #[serde(other)]
    Disconnected,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Lifecycle {
    Live,
    #[serde(other)]
    NotLive,
}

#[derive(serde::Deserialize)]
pub(super) struct ProgramStatus {
    pub(super) state: ProgramState,
    #[serde(default)]
    pub(super) app: Option<String>,
    #[serde(default)]
    pub(super) kind: Option<String>,
    #[serde(default)]
    pub(super) msg: Option<String>,
    #[serde(default)]
    pub(super) progress: Option<u8>,
    #[serde(default)]
    pub(super) title: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ProgramState {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
    #[serde(other)]
    Unknown,
}

impl ProgramState {
    pub(super) const fn label(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Error => "error",
            Self::Unknown => "unknown",
        }
    }
}
