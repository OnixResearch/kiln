//! Explicit, profile-pinned HTTPS developer client. Mutations are sent once.
// r[impl kiln.web.developer_loop.cli]

mod actions;
mod config;
mod entry;
mod ops;
mod ref_watch;
mod shadow_status;
mod tail;
mod transport;
mod worker_daemon;

#[cfg(test)]
mod checks;

const MAX_PROFILE_BYTES: usize = 65_536;
const MAX_HTTP_BYTES: usize = 16_777_216;
const MAX_LOG_BYTES: u64 = 1_073_741_824;
const MAX_LOG_PAGES: usize = 1_048_576;
const MAX_WATCH_MS: u64 = 86_400_000;

pub use self::config::{DeveloperProfile, load_profile};
pub use self::entry::cli_main;
pub use self::ops::args::{
    dispatch_body, dispatch_body_with_schema, extract_runbook_param_kinds, parse_dispatch_params,
    parse_dispatch_params_with_schema, parse_dispatch_target, parse_param_value,
    parse_param_value_for_kind,
};
pub use self::ops::intake::review_authorship;
pub use self::ops::plans::{
    PreviewTargetMode, fanout_body_with_schema, fanout_exit, preview_body, preview_body_with_mode,
    preview_body_with_schema,
};
pub use self::ops::queries::{dispatch_list_path, fanout_list_path, rollup_path};
pub use self::ops::render::{
    format_dispatch_text, format_fanout_text, format_fanout_view_text, format_preview_text,
    format_rollup_text,
};
pub use self::transport::outcome_exit;
pub use self::worker_daemon::{WORKER_DAEMON_USAGE, worker_daemon_cli_args};
pub use crate::engine::model::life::migrate::{AUTOMATION_MIGRATE_USAGE, automation_migrate_cli_args};
