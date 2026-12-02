//! Pure operator control transitions, query validators, pane sanitization,
//! machine census projection, and bounded persistence for fleet controls.

mod census;
mod disk;
mod intake;
mod model;
mod transcript;

#[cfg(test)]
mod tests;

pub use self::census::{
    filter_draining_occupancy, project_foreign_claim, project_inventory_machine,
    project_machine_slots, select_expired_claims, summarize_tick,
};
pub use self::disk::{ControlStore, publish_controls_bytes};
pub use self::intake::{
    parse_claims_query, parse_pane_lines_query, parse_window_capture_query,
    parse_window_capture_query_with_connection, payload_hash, validate_reason, validate_request_id,
};
pub use self::model::{
    CONTROLS_SCHEMA, ClaimsInclude, DEFAULT_PANE_LINES, DeferredItem, DispatchPauseState,
    DrainRecord, FleetControls, MAX_CONTROLS_BYTES, MAX_DEFERRED_ITEMS, MAX_EXPIRED_CLAIMS,
    MAX_PANE_LINES, MAX_PANE_TEXT_BYTES, MAX_REASON_BYTES, MAX_RECORDED_REQUEST_IDS,
    MAX_REQUEST_ID_BYTES, RecordedRequest, RequestIdConflict, SanitizedPane, TickSummary,
    WindowCaptureFormat, WindowCaptureQuery,
};
pub use self::transcript::{bound_ansi_output, sanitize_pane_output};
