//! Standalone Rex (by Superlogical) terminal multiplexer adapter for Kiln.
//!
//! Completely independent of `kiln-adapter-herdr` (Herdr / Herdr Core):
//! Kiln hosts can observe and control **both** Herdr Core (`hc`) panes and
//! Rex (`rex`) terminal blocks side-by-side without conflating the two systems.
//!
//! Supports Rex 1.0.1 (API revision 31) and its open terminal protocols:
//! - **OSC 7501 — Program Status Protocol** (`com.superlogical.terminal.program_status`)
//! - **OSC 7577 — Program Resume Protocol** (`com.superlogical.terminal.program_resume_records`)
//! - **OSC 7 — Working Directory** (`com.superlogical.terminal.pwd`)
//! - **Listening TCP Ports** (`com.superlogical.terminal.ports`)
//! - **Process Tree & Title & Size** (`process`, `title`, `size`)
//! - **Real-Time Events** (`rex events --all --json`)
//! - **Interactive I/O & Streaming** (`capture`, `send`, `send-key`, `run`, `block close`, `block stream`).

pub mod client;
pub mod protocol;

pub use client::{
    DEFAULT_REX_MAX_OUTPUT_BYTES, DEFAULT_REX_TIMEOUT_MS, RexClient, RexFailure, RexFailureClass,
    RexHost, RexServerConfig, RexStreamSpec,
};
pub use protocol::{
    MAX_REX_ENRICHED_BLOCKS, MAX_REX_PANES, MAX_REX_PORTS, MAX_REX_SESSIONS,
    REX_NO_AUTOSTART_FLAG, REX_TERMINAL_CREATOR, RexBlockItem, RexEvent, RexPane, RexPaneSize,
    RexProgramState, RexServerStatus, RexSessionItem, is_rex_block_id, parse_rex_event_line,
    parse_rfc3339_to_epoch_ms, rex_block_call_args, rex_capture_args, rex_close_block_args,
    rex_events_args, rex_global_args, rex_interrupt_args, rex_list_blocks_args,
    rex_ls_sessions_args, rex_run_args, rex_send_args, rex_send_keys_args, rex_server_status_args,
    rex_stream_args, validate_rex_keys, validate_rex_text,
};
