//! Read-only Console Swarm View HTML renderer.
//!
//! Renders a self-contained HTML inspection page for Kiln-governed swarm runs:
//! - Summary (phase, envelope, concurrency, budget draw/ceiling, repair rounds),
//! - Roster (member, role, state, host, harness, model, scope, claim fence,
//!   budget draw, last post),
//! - Replayable Mention Graph (directed weighted edges + inline SVG up to any
//!   `up_to_seq` replay cursor),
//! - Board feed (seq, sender, role, kind, mentions, candidate commit, body).
//!
//! Zero external CDN dependencies. Every untrusted string from swarm runs,
//! members, or board posts is HTML-escaped before interpolation.

mod diagram;
mod markup;
mod rows;
#[cfg(test)]
mod tests;

pub use self::markup::{render_swarm_detail_html, render_swarm_list_html};

pub(super) struct HtmlDoc(pub(super) String);

impl HtmlDoc {
    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self(String::with_capacity(capacity))
    }

    pub(super) fn push_str(&mut self, text: &str) {
        self.0.push_str(text);
    }

    pub(super) fn push_fmt(&mut self, args: std::fmt::Arguments<'_>) {
        if std::fmt::Write::write_fmt(&mut self.0, args).is_err() {
            self.0.push_str("");
        }
    }

    pub(super) fn into_string(self) -> String {
        self.0
    }
}

/// Escape HTML special characters so untrusted swarm/board text is strictly data.
#[must_use]
pub fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Same-origin CSS served at `/swarm-view.css` under `style-src 'self'`.
pub const SWARM_VIEW_CSS: &str = ":root{color-scheme:light dark;--fg:#1c1c1c;--muted:#5c5c5c;--bg:#faf9f7;--panel:#fff;--line:#d9d5cf;--accent:#1f6f8b;--warn:#9a5b13;--bad:#a33;--ok:#2c6e3f}\
@media(prefers-color-scheme:dark){:root{--fg:#e8e6e1;--muted:#a4a09a;--bg:#161616;--panel:#1f1f1f;--line:#3a3a3a;--accent:#6fb3c8;--warn:#e2a856;--bad:#e08b8b;--ok:#8fcf9f}}\
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--fg);font:14px/1.45 ui-sans-serif,system-ui,sans-serif}\
header{display:flex;flex-wrap:wrap;gap:1rem;align-items:baseline;justify-content:space-between;padding:1rem 1.25rem;border-bottom:1px solid var(--line);background:var(--panel)}\
header h1{margin:0;font-size:1.15rem}header a{color:var(--accent);text-decoration:none}\
main{padding:1rem 1.25rem 3rem;display:grid;gap:1rem;max-width:1280px;margin:0 auto}\
section{background:var(--panel);border:1px solid var(--line);border-radius:6px;padding:.9rem 1rem;min-width:0}\
h2{margin:0 0 .5rem;font-size:.9rem;text-transform:uppercase;letter-spacing:.08em;color:var(--muted)}\
.meta{display:grid;grid-template-columns:repeat(auto-fit,minmax(160px,1fr));gap:.6rem;margin:0}\
.meta div{border:1px solid var(--line);border-radius:4px;padding:.5rem .65rem;background:var(--bg)}\
.meta dt{font-size:.72rem;text-transform:uppercase;letter-spacing:.06em;color:var(--muted)}\
.meta dd{margin:.15rem 0 0;font-weight:600;font-family:ui-monospace,monospace;font-size:.86rem;overflow-wrap:anywhere}\
table{width:100%;border-collapse:collapse;font-size:.84rem}\
th,td{text-align:left;padding:.4rem .45rem;border-bottom:1px solid var(--line);vertical-align:top}\
th{color:var(--muted);font-size:.72rem;text-transform:uppercase;letter-spacing:.05em}\
code,.mono{font-family:ui-monospace,monospace;font-size:.78rem;overflow-wrap:anywhere}\
.badge{display:inline-block;border:1px solid var(--line);border-radius:999px;padding:.05rem .45rem;font-size:.72rem;font-family:ui-monospace,monospace}\
.badge-verifier{border-color:var(--accent);color:var(--accent)}\
.badge-author{border-color:var(--ok);color:var(--ok)}\
.badge-coordinator{border-color:var(--warn);color:var(--warn)}\
.replay{display:flex;flex-wrap:wrap;gap:.45rem;align-items:center;margin-bottom:.75rem}\
.replay a{display:inline-block;padding:.2rem .55rem;border:1px solid var(--line);border-radius:4px;background:var(--bg);color:var(--fg);text-decoration:none;font-family:ui-monospace,monospace;font-size:.78rem}\
.replay a.active{border-color:var(--accent);color:var(--accent);font-weight:600}\
.graph-wrap{display:grid;grid-template-columns:minmax(260px,420px) minmax(0,1fr);gap:1rem;align-items:start}\
@media(max-width:52rem){.graph-wrap{grid-template-columns:minmax(0,1fr)}}\
svg.mention-svg{width:100%;height:auto;border:1px solid var(--line);border-radius:4px;background:var(--bg)}\
.post-body{white-space:pre-wrap;overflow-wrap:anywhere;margin:0;font-family:ui-monospace,monospace;font-size:.8rem}\
.empty{color:var(--muted);font-style:italic;margin:0}\
.note{color:var(--muted);font-size:.8rem;margin:.25rem 0 0}";
