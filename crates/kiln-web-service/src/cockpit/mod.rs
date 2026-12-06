//! Production Kiln Factory Steering Cockpit (`/cockpit`), operator action
//! handler (`POST /cockpit/action`), and `kiln-ui-core` safety-tier evaluator
//! (`POST /api/cockpit/evaluate`).
//!
//! Zero edits to frozen `crates/kiln-web-service/src/*.js` — rendered directly
//! from Rust using Kiln's authoritative NASA-1975 `identity.css` standard,
//! pure HTML5 `<form>` operator controls (zero inline JavaScript, strict CSP
//! compliant), and backed by `kiln-ui-core::safety`.

#[cfg(test)]
mod checks;
mod controls;
mod core;
mod intake;
mod landing;
mod specs;
mod views;

pub use self::core::constants::{
    ACTION_ROUTE, COCKPIT_CSS, CONTENT_SECURITY_POLICY, CSS_ROUTE, EVALUATE_ROUTE, EVENTS_ROUTE,
    MAX_ACTION_BODY_BYTES, MAX_BODY_BYTES, MAX_MODULE_TOKENS, MAX_MODULES_QUERY_BYTES, ROUTE,
};
pub use self::core::layout::CockpitModules;
pub use self::core::tabs::CockpitModule;
pub use self::core::types::{Action, RenderData};
pub use self::intake::banners::{
    extract_notice_token, redirect_to_cockpit, redirect_to_cockpit_with_modules,
    redirect_to_cockpit_with_modules_and_notice,
};
pub use self::intake::query::{parse_action, parse_action_modules, parse_form_urlencoded};
pub use self::intake::safety::evaluate_response;
pub use self::landing::card::render_merge_queue_section;
pub use self::specs::board::render_cairn_section;
pub use self::views::backlog::quota::render_work_section;
pub use self::views::batch::render_slurm_section;
pub use self::views::page::render_html_full;
pub(crate) use self::views::page::{LiveSsrTelemetry, render_html_full_with_pulse};
