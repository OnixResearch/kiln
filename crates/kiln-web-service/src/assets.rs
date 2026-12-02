//! Embedded static web assets referenced with crate-relative paths (zero `..` or absolute spans).

include!(concat!(env!("OUT_DIR"), "/dashboard_css.rs"));

pub(crate) const WEB_HTML: &[u8] = include_bytes!("web.html");
pub(crate) const ICONS_JS: &[u8] = include_bytes!("icons.js");
pub(crate) const UI_JS: &[u8] = include_bytes!("ui.js");
pub(crate) const WEB_JS: &[u8] = include_bytes!("web.js");
pub(crate) const WEB_CSS: &[u8] = include_bytes!("web.css");
pub(crate) const WORK_JS: &[u8] = include_bytes!("work.js");
pub(crate) const WORK_CSS: &[u8] = include_bytes!("work.css");
pub(crate) const CODE_REVIEW_JS: &[u8] = include_bytes!("code-review.js");
pub(crate) const CODE_REVIEW_CSS: &[u8] = include_bytes!("code-review.css");
pub(crate) const PREVIEW_REVIEW_JS: &[u8] = include_bytes!("preview-review.js");
pub(crate) const WORK_INTERACTION_JS: &[u8] = include_bytes!("work-interaction.js");
pub(crate) const WORK_INTERACTION_CSS: &[u8] = include_bytes!("work-interaction.css");
pub(crate) const WORK_EVIDENCE_JS: &[u8] = include_bytes!("work-evidence.js");
pub(crate) const WORK_BOARD_JS: &[u8] = include_bytes!("work-board.js");
pub(crate) const PROJECT_JS: &[u8] = include_bytes!("project.js");
pub(crate) const RUNBOOKS_JS: &[u8] = include_bytes!("runbooks.js");
pub(crate) const PROJECT_CSS: &[u8] = include_bytes!("project.css");
pub(crate) const SOURCE_JS: &[u8] = include_bytes!("source.js");
pub(crate) const SOURCE_CSS: &[u8] = include_bytes!("source.css");
pub(crate) const RECEIPTS_JS: &[u8] = include_bytes!("receipts.js");
pub(crate) const RECEIPTS_CSS: &[u8] = include_bytes!("receipts.css");
pub(crate) const WORKERS_JS: &[u8] = include_bytes!("workers.js");
pub(crate) const WORKERS_CSS: &[u8] = include_bytes!("workers.css");
pub(crate) const CAIRN_JS: &[u8] = include_bytes!("cairn.js");
pub(crate) const CAIRN_CSS: &[u8] = include_bytes!("cairn.css");
pub(crate) const FLEET_JS: &[u8] = include_bytes!("fleet.js");
pub(crate) const FLEET_CSS: &[u8] = include_bytes!("fleet.css");
pub(crate) const HERDR_VIEWER_JS: &[u8] = include_bytes!("generated/herdr-viewer.js");
pub(crate) const HERDR_VIEWER_WASM_B64: &[u8] = include_bytes!("generated/herdr-viewer.wasm.b64");
pub(crate) const HERDR_VIEWER_NOTICES_TXT: &[u8] =
    include_bytes!("generated/herdr-viewer-notices.txt");
pub(crate) const FLEET_RUNTIME_JS: &[u8] = include_bytes!("fleet-runtime.js");
pub(crate) const FLEET_CAPACITY_JS: &[u8] = include_bytes!("fleet-capacity.js");
pub(crate) const FLEET_CAPACITY_CSS: &[u8] = include_bytes!("fleet-capacity.css");
pub(crate) const INVENTORY_JS: &[u8] = include_bytes!("inventory.js");
pub(crate) const INVENTORY_CSS: &[u8] = include_bytes!("inventory.css");
pub(crate) const FAVICON_SVG: &[u8] = include_bytes!("favicon.svg");
