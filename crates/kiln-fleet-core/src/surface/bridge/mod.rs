//! Pure Agent Client Protocol (ACP v1) kernel for Kiln Factory.
//!
//! Models both sides of ACP (JSON-RPC 2.0, `protocolVersion: 1`) without I/O,
//! clocks, or processes:
//! - [`AcpServerMachine`]: Kiln acting as an ACP Agent exposing 100% of
//!   [`crate::rpc_registry::FLEET_RPC_REGISTRY`] (`120/120` RPCs), modes,
//!   config options, permission gating, and session history replay.
//! - [`AcpClientMachine`]: Kiln acting as an ACP Client driving external
//!   ACP-speaking coding agents (`omp`, `claude`, `codex`, `agy`) with
//!   strict workspace-root path confinement for `fs/*` callbacks.

mod alpha;
mod beta;
#[cfg(test)]
mod checks;
mod gamma;

pub use self::alpha::AcpAvailableCommand;
pub use self::alpha::AcpClientCapabilities;
pub use self::alpha::AcpContentBlock;
pub use self::alpha::AcpFsCapabilities;
pub use self::alpha::AcpMode;
pub use self::alpha::AcpPermissionDecision;
pub use self::alpha::AcpPermissionOption;
pub use self::alpha::AcpPermissionOptionKind;
pub use self::alpha::AcpPlanEntry;
pub use self::alpha::AcpPlanPriority;
pub use self::alpha::AcpPlanStatus;
pub use self::alpha::AcpSessionConfig;
pub use self::alpha::AcpSessionUpdate;
pub use self::alpha::AcpStopReason;
pub use self::alpha::AcpToolCallStatus;
pub use self::alpha::AcpToolKind;
pub use self::alpha::available_commands;
pub use self::alpha::default_permission_options;
pub use self::alpha::tool_kind_for_rpc;
pub use self::beta::AcpPromptAction;
pub use self::beta::AcpServerMachine;
pub use self::beta::AcpSession;
pub use self::beta::format_tools_catalog;
pub use self::beta::jsonrpc_error;
pub use self::beta::jsonrpc_result;
pub use self::beta::parse_acp_prompt;
pub use self::beta::session_update_notification;
pub use self::beta::validate_confined_path;
pub use self::gamma::AcpClientCallbackEffect;
pub use self::gamma::AcpClientMachine;
pub use self::gamma::AcpClientState;

/// Current supported Agent Client Protocol major version.
pub const ACP_PROTOCOL_VERSION: u32 = 1;
/// Maximum byte size of a single newline-delimited JSON-RPC 2.0 ACP frame.
pub const MAX_ACP_LINE_BYTES: usize = 1_024 * 1_024;
/// Maximum concurrent ACP sessions retained by one server instance.
pub const MAX_ACP_SESSIONS: usize = 64;
/// Maximum `session/update` notifications retained per session for `session/load` replay.
pub const MAX_ACP_HISTORY_UPDATES: usize = 256;
/// Maximum content blocks accepted in a single `session/prompt` request.
pub const MAX_ACP_PROMPT_BLOCKS: usize = 64;
/// Maximum combined UTF-8 byte length of text prompt blocks in a single turn.
pub const MAX_ACP_PROMPT_TEXT_BYTES: usize = 128 * 1_024;
/// Maximum byte length of an ACP session identifier.
pub const MAX_ACP_SESSION_ID_BYTES: usize = 64;
/// Maximum byte length of a filesystem path in ACP `cwd` or `fs/*` callbacks.
pub const MAX_ACP_PATH_BYTES: usize = 4_096;
/// Maximum byte length of a config option value.
pub const MAX_ACP_CONFIG_VALUE_BYTES: usize = 128;

/// Standard JSON-RPC 2.0 & ACP error codes.
pub const ACP_ERR_PARSE: i64 = -32_700;
pub const ACP_ERR_INVALID_REQUEST: i64 = -32_600;
pub const ACP_ERR_METHOD_NOT_FOUND: i64 = -32_601;
pub const ACP_ERR_INVALID_PARAMS: i64 = -32_602;
pub const ACP_ERR_INTERNAL: i64 = -32_603;
pub const ACP_ERR_AUTH_REQUIRED: i64 = -32_000;
pub const ACP_ERR_RESOURCE_NOT_FOUND: i64 = -32_002;

fn validate_abs_path(path: &str, field: &str) -> Result<(), alloc::string::String> {
    if path.is_empty()
        || path.len() > MAX_ACP_PATH_BYTES
        || !path.starts_with('/')
        || path.chars().any(char::is_control)
    {
        return Err(alloc::format!(
            "{field} must be a non-empty absolute path without control characters"
        ));
    }
    if path.split('/').any(|seg| seg == "..") {
        return Err(alloc::format!(
            "{field} must not contain `..` traversal segments"
        ));
    }
    Ok(())
}
