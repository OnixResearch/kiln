pub(super) type AssetSpec = (&'static str, &'static str, &'static [u8]);

pub(super) const MAX_ASSET_SPECS: usize = 40;

pub(super) fn part_one() -> [AssetSpec; 10] {
    [
        ("/", "text/html; charset=utf-8", crate::assets::WEB_HTML),
        // r[impl kiln.web.design_system] Pinned Lucide icon data, served from Kiln's own origin.
        (
            "/icons.js",
            "text/javascript; charset=utf-8",
            crate::assets::ICONS_JS,
        ),
        (
            "/ui.js",
            "text/javascript; charset=utf-8",
            crate::assets::UI_JS,
        ),
        (
            "/web.js",
            "text/javascript; charset=utf-8",
            crate::assets::WEB_JS,
        ),
        (
            "/web.css",
            "text/css; charset=utf-8",
            crate::assets::WEB_CSS,
        ),
        (
            "/work.js",
            "text/javascript; charset=utf-8",
            crate::assets::WORK_JS,
        ),
        (
            "/work.css",
            "text/css; charset=utf-8",
            crate::assets::WORK_CSS,
        ),
        (
            "/code-review.js",
            "text/javascript; charset=utf-8",
            crate::assets::CODE_REVIEW_JS,
        ),
        (
            "/code-review.css",
            "text/css; charset=utf-8",
            crate::assets::CODE_REVIEW_CSS,
        ),
        (
            "/preview-review.js",
            "text/javascript; charset=utf-8",
            crate::assets::PREVIEW_REVIEW_JS,
        ),
    ]
}

pub(super) fn part_two() -> [AssetSpec; 10] {
    [
        (
            "/work-interaction.js",
            "text/javascript; charset=utf-8",
            crate::assets::WORK_INTERACTION_JS,
        ),
        (
            "/work-interaction.css",
            "text/css; charset=utf-8",
            crate::assets::WORK_INTERACTION_CSS,
        ),
        (
            "/work-evidence.js",
            "text/javascript; charset=utf-8",
            crate::assets::WORK_EVIDENCE_JS,
        ),
        (
            "/work-board.js",
            "text/javascript; charset=utf-8",
            crate::assets::WORK_BOARD_JS,
        ),
        (
            "/project.js",
            "text/javascript; charset=utf-8",
            crate::assets::PROJECT_JS,
        ),
        (
            "/runbooks.js",
            "text/javascript; charset=utf-8",
            crate::assets::RUNBOOKS_JS,
        ),
        (
            "/project.css",
            "text/css; charset=utf-8",
            crate::assets::PROJECT_CSS,
        ),
        // r[impl kiln.dashboard.source.navigation] Source page module, served like the project page.
        (
            "/source.js",
            "text/javascript; charset=utf-8",
            crate::assets::SOURCE_JS,
        ),
        (
            "/source.css",
            "text/css; charset=utf-8",
            crate::assets::SOURCE_CSS,
        ),
        // r[impl kiln.dashboard.reviews.view] Patchgate receipts page module, served like the source page.
        (
            "/receipts.js",
            "text/javascript; charset=utf-8",
            crate::assets::RECEIPTS_JS,
        ),
    ]
}

pub(super) fn part_three() -> [AssetSpec; 10] {
    [
        (
            "/receipts.css",
            "text/css; charset=utf-8",
            crate::assets::RECEIPTS_CSS,
        ),
        // r[impl kiln.dashboard.workers.view] One Workers presentation and shared state vocabulary.
        (
            "/workers.js",
            "text/javascript; charset=utf-8",
            crate::assets::WORKERS_JS,
        ),
        (
            "/workers.css",
            "text/css; charset=utf-8",
            crate::assets::WORKERS_CSS,
        ),
        // r[impl kiln.cairn.workspace] Cairn changes page module, served like the receipts page.
        (
            "/cairn.js",
            "text/javascript; charset=utf-8",
            crate::assets::CAIRN_JS,
        ),
        (
            "/cairn.css",
            "text/css; charset=utf-8",
            crate::assets::CAIRN_CSS,
        ),
        (
            "/fleet.js",
            "text/javascript; charset=utf-8",
            crate::assets::FLEET_JS,
        ),
        (
            "/fleet.css",
            "text/css; charset=utf-8",
            crate::assets::FLEET_CSS,
        ),
        // r[impl kiln.sdlc.herdr_viewer] Generated Rio viewer, loaded lazily by fleet.js.
        (
            "/herdr-viewer.js",
            "text/javascript; charset=utf-8",
            crate::assets::HERDR_VIEWER_JS,
        ),
        (
            "/herdr-viewer.wasm.b64",
            "text/plain; charset=utf-8",
            crate::assets::HERDR_VIEWER_WASM_B64,
        ),
        (
            "/herdr-viewer-notices.txt",
            "text/plain; charset=utf-8",
            crate::assets::HERDR_VIEWER_NOTICES_TXT,
        ),
    ]
}

pub(super) fn part_four() -> [AssetSpec; 10] {
    [
        (
            "/swarm-view.css",
            "text/css; charset=utf-8",
            crate::swarm_view::SWARM_VIEW_CSS.as_bytes(),
        ),
        (
            crate::cockpit::CSS_ROUTE,
            "text/css; charset=utf-8",
            crate::cockpit::COCKPIT_CSS.as_bytes(),
        ),
        (
            "/fleet-runtime.js",
            "text/javascript; charset=utf-8",
            crate::assets::FLEET_RUNTIME_JS,
        ),
        (
            "/fleet-capacity.js",
            "text/javascript; charset=utf-8",
            crate::assets::FLEET_CAPACITY_JS,
        ),
        (
            "/fleet-capacity.css",
            "text/css; charset=utf-8",
            crate::assets::FLEET_CAPACITY_CSS,
        ),
        (
            "/inventory.js",
            "text/javascript; charset=utf-8",
            crate::assets::INVENTORY_JS,
        ),
        (
            "/inventory.css",
            "text/css; charset=utf-8",
            crate::assets::INVENTORY_CSS,
        ),
        // r[impl kiln.identity.shared] The shared identity, then the catalog shell it styles.
        (
            "/identity.css",
            "text/css; charset=utf-8",
            crate::assets::IDENTITY_CSS,
        ),
        (
            "/catalog.css",
            "text/css; charset=utf-8",
            crate::assets::CATALOG_CSS,
        ),
        ("/favicon.svg", "image/svg+xml", crate::assets::FAVICON_SVG),
    ]
}
