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

/// Same-origin CSS served at `/swarm-view.css` under `style-src 'self'` after `/identity.css`.
/// Declares zero colors of its own — all palette, type, and square-geometry tokens come from `/identity.css`.
pub const SWARM_VIEW_CSS: &str = "\
*,*::before,*::after{box-sizing:border-box}\
body{margin:0;padding:18px;background:var(--background);color:var(--foreground);font:14px/1.45 var(--sans)}\
a{color:var(--link)}\
.shell{max-width:1040px;width:100%;margin:0 auto;display:flex;flex-direction:column;gap:14px;min-width:0}\
.bar{display:flex;align-items:flex-end;justify-content:space-between;gap:12px;padding-bottom:14px;flex-wrap:wrap;min-width:0}\
.bar-brand{display:flex;align-items:flex-start;gap:12px;min-width:0;flex:1 1 300px}\
.bar-title{min-width:0;flex:1 1 220px;display:flex;flex-direction:column;gap:3px}\
.title{margin:0;font-size:20px;line-height:1.15;letter-spacing:-.01em;overflow-wrap:anywhere}\
.actions{display:flex;align-items:center;gap:8px;flex-wrap:wrap;min-width:0}\
a.btn{display:inline-flex;align-items:center;justify-content:center;padding:6px 10px;border:1px solid var(--frame);border-radius:0;background:var(--secondary);color:var(--foreground);text-decoration:none;font:600 12px/1 var(--mono);letter-spacing:.04em;text-transform:uppercase;white-space:nowrap}\
a.btn:hover{background:var(--muted)}\
a.btn.mod-on{background:var(--foreground);color:var(--background);border-color:var(--foreground)}\
a.btn.mod-on:hover{opacity:.85}\
section.card{background:var(--secondary);border:1px solid var(--frame);border-radius:0;padding:12px;display:flex;flex-direction:column;gap:8px;min-width:0}\
h2{margin:0;font:700 12px/1.3 var(--mono);text-transform:uppercase;letter-spacing:.07em;color:var(--foreground)}\
.meta{display:grid;grid-template-columns:repeat(auto-fit,minmax(160px,1fr));gap:8px;margin:0}\
.meta div{border:1px solid var(--border);border-radius:0;padding:8px 10px;background:var(--background);min-width:0}\
.meta dt{font:var(--label-font);letter-spacing:var(--label-tracking);text-transform:uppercase;color:var(--muted-foreground)}\
.meta dd{margin:3px 0 0;font-weight:600;font-family:var(--mono);font-size:12.5px;overflow-wrap:anywhere}\
.tbl-wrap{width:100%;max-width:100%;overflow-x:auto;-webkit-overflow-scrolling:touch}\
table{width:100%;min-width:max-content;border-collapse:collapse;font:12px/1.4 var(--mono)}\
th,td{text-align:left;padding:6px 10px;border-top:1px solid var(--border);vertical-align:top;white-space:nowrap}\
td.col-wrap{white-space:normal;min-width:180px;max-width:320px;overflow-wrap:break-word}\
th{color:var(--muted-foreground);font:700 11px/1.3 var(--mono);text-transform:uppercase;letter-spacing:.05em;border-top:none;border-bottom:1px solid var(--frame);white-space:nowrap;background:var(--table-head)}\
code,.mono{font-family:var(--mono);font-size:12px;overflow-wrap:anywhere}\
.muted{color:var(--muted-foreground);font-size:12px;overflow-wrap:anywhere}\
.badge{display:inline-block;border:1px solid var(--border-emphasis);border-radius:0;background:var(--muted);color:var(--foreground);padding:2px 6px;font:600 11px/1.3 var(--mono);text-transform:uppercase;white-space:nowrap}\
.badge-verifier{border-color:var(--info);color:var(--info);background:var(--info-background)}\
.badge-author{border-color:var(--success);color:var(--success);background:var(--success-background)}\
.badge-coordinator{border-color:var(--warning);color:var(--warning);background:var(--warning-background)}\
.replay{display:flex;flex-wrap:wrap;gap:6px;align-items:center}\
.replay span{font:var(--label-font);letter-spacing:var(--label-tracking);text-transform:uppercase;color:var(--muted-foreground)}\
.replay a{display:inline-flex;align-items:center;justify-content:center;padding:4px 8px;border:1px solid var(--frame);border-radius:0;background:var(--secondary);color:var(--foreground);text-decoration:none;font:600 12px/1 var(--mono)}\
.replay a:hover{background:var(--muted)}\
.replay a.active{background:var(--foreground);color:var(--background);border-color:var(--foreground)}\
.graph-wrap{display:grid;grid-template-columns:minmax(240px,400px) minmax(0,1fr);gap:12px;align-items:start}\
@media(max-width:52rem){.graph-wrap{grid-template-columns:minmax(0,1fr)}}\
svg.mention-svg{display:block;width:100%;max-width:100%;height:auto;border:1px solid var(--border-emphasis);border-radius:0;background:var(--background)}\
.post-body{white-space:pre-wrap;overflow-wrap:anywhere;min-width:240px;max-width:420px;margin:0;font-family:var(--mono);font-size:12px}\
.empty{color:var(--muted-foreground);font-style:italic;margin:0}\
.note{color:var(--muted-foreground);font-size:12.5px;margin:0}\
@media(max-width:720px){body{padding:12px max(12px,env(safe-area-inset-right)) max(16px,env(safe-area-inset-bottom)) max(12px,env(safe-area-inset-left))}a.btn,.replay a{min-height:44px;padding:8px 12px}table{font-size:11.5px}th,td{padding:6px}}\
";
