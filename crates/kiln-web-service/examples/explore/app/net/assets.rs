//! Static console HTML/CSS/JS asset table using canonical workspace paths.

const JS: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";

const START_HERE_STRIP: &str = r#"</header>
<section aria-labelledby="start-here-title">
<h2 id="start-here-title">Start here in 60 seconds</h2>
<div class="example-grid">
<article class="example-card">
<p class="example-eyebrow">1.1 · Live cockpit</p>
<h3><a href="/?page=overview">1.1 Factory</a></h3>
<p>Inspect attention escalations, the delivery spine, speculative merge trains, machine slot census, and expiring claims.</p>
<p class="example-meta"><a href="/?page=inbox">1.2 Attention inbox →</a></p>
</article>
<article class="example-card">
<p class="example-eyebrow">2.2 · Failed run logs &amp; CI</p>
<h3><a href="/?page=runs">2.2 Runs &amp; Evidence</a></h3>
<p>Browse retained synthetic runs, inspect failed stderr logs and test reports, or start a source-bound CI project run.</p>
<p class="example-meta"><a href="/?page=projects">CI projects →</a></p>
</article>
<article class="example-card">
<p class="example-eyebrow">2.3 · Diff &amp; merge queue</p>
<h3><a href="/?page=code-review">2.3 Code Review &amp; Queue</a></h3>
<p>Review exact revisions, interdiffs, inline threads, and the speculative merge train queue.</p>
<p class="example-meta"><a href="/?page=code-review&amp;review_tab=queue">Merge queue →</a></p>
</article>
</div>
</section>"#;

fn render_root_html() -> kiln_web_service::engine::ApiResponse {
    let html = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/web.html"))
        .replace(
            "</head>",
            "<link rel=\"stylesheet\" href=\"/example.css\"></head>",
        )
        .replace(
            "<span class=\"topbar-workspace\">Kiln</span>",
            "<a class=\"topbar-workspace example-link\" href=\"/examples\">Synthetic examples</a>",
        )
        .replace(
            "<main id=\"main\" class=\"app-main\" tabindex=\"-1\">",
            "<main id=\"main\" class=\"app-main\" tabindex=\"-1\"><aside class=\"example-boundary\"><strong>Disposable example workspace.</strong> Execution and feed observations are simulated; edits stay in this temporary workspace. <a href=\"/examples\">All examples &amp; what to try →</a></aside>",
        )
        .replace(
            "Authenticated live service. Actions affect the configured execution provider. Recorded evidence is not acceptance authority.",
            "Synthetic loopback example. No provider is contacted or source command executed. Local edits affect disposable stores only. Restart resets every example.",
        );
    crate::app::bytes("text/html; charset=utf-8", html.as_bytes())
}

fn render_examples_html() -> kiln_web_service::engine::ApiResponse {
    let html = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/explore/index.html"
    ))
    .replace("</header>", START_HERE_STRIP);
    crate::app::bytes("text/html; charset=utf-8", html.as_bytes())
}

fn console_bundle(name: &str) -> kiln_web_service::engine::ApiResponse {
    macro_rules! bundle {
        ($($file:literal => $kind:expr),* $(,)?) => {
            match name {
                $(concat!("/", $file) => crate::app::bytes($kind, include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/", $file))),)*
                _ => crate::app::error(404, "Only listed console assets are served; no filesystem paths are exposed"),
            }
        };
    }
    bundle! {
        "icons.js" => JS,
        "ui.js" => JS,
        "web.js" => JS,
        "web.css" => CSS,
        "work.js" => JS,
        "work.css" => CSS,
        "work-interaction.js" => JS,
        "work-interaction.css" => CSS,
        "work-evidence.js" => JS,
        "work-board.js" => JS,
        "code-review.js" => JS,
        "code-review.css" => CSS,
        "project.js" => JS,
        "project.css" => CSS,
        "source.js" => JS,
        "source.css" => CSS,
        "receipts.js" => JS,
        "receipts.css" => CSS,
        "workers.js" => JS,
        "workers.css" => CSS,
        "runbooks.js" => JS,
        "cairn.js" => JS,
        "cairn.css" => CSS,
        "fleet.js" => JS,
        "fleet.css" => CSS,
        "fleet-runtime.js" => JS,
        "fleet-capacity.js" => JS,
        "fleet-capacity.css" => CSS,
        "inventory.js" => JS,
        "inventory.css" => CSS,
        "preview-review.js" => JS,
    }
}

pub(crate) fn resolve(path: &str) -> kiln_web_service::engine::ApiResponse {
    match path {
        "/" => render_root_html(),
        "/examples" => render_examples_html(),
        "/example.css" => crate::app::bytes(
            CSS,
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/examples/explore/example.css"
            )),
        ),
        "/example.js" => crate::app::bytes(
            JS,
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/examples/explore/index.js"
            )),
        ),
        "/identity.css" => crate::app::bytes(
            CSS,
            include_bytes!(concat!(
                env!("KILN_WORKSPACE_ROOT"),
                "/crates/kiln-dashboard/src/render/identity.css"
            )),
        ),
        "/catalog.css" => crate::app::bytes(
            CSS,
            include_bytes!(concat!(
                env!("KILN_WORKSPACE_ROOT"),
                "/crates/kiln-dashboard/src/render/catalog.css"
            )),
        ),
        "/favicon.svg" => crate::app::bytes(
            "image/svg+xml",
            include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/favicon.svg")),
        ),
        "/herdr-viewer.js" => crate::app::bytes(
            JS,
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/src/generated/herdr-viewer.js"
            )),
        ),
        "/herdr-viewer.wasm.b64" => crate::app::bytes(
            "text/plain; charset=utf-8",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/src/generated/herdr-viewer.wasm.b64"
            )),
        ),
        "/herdr-viewer-notices.txt" => crate::app::bytes(
            "text/plain; charset=utf-8",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/src/generated/herdr-viewer-notices.txt"
            )),
        ),
        "/healthz" => crate::app::json(200, serde_json::json!({"status": "ok", "synthetic": true})),
        name => console_bundle(name),
    }
}
