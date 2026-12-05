/// HTML entrypoint for the production Steering Cockpit.
pub const ROUTE: &str = "/cockpit";
/// Same-origin stylesheet route served under `style-src 'self'`.
pub const CSS_ROUTE: &str = "/cockpit.css";
/// Operator-authenticated HTML form action route (zero inline JS).
pub const ACTION_ROUTE: &str = "/cockpit/action";
/// Authenticated `kiln-ui-core` safety evaluator endpoint.
pub const EVALUATE_ROUTE: &str = "/api/cockpit/evaluate";
/// Authenticated real-time SSE stream pushing `mantle_status`, `fleet_summary`, and `heartbeat` frames.
pub const EVENTS_ROUTE: &str = "/api/cockpit/events";
/// Strict Content-Security-Policy for `/cockpit`: zero scripts, same-origin
/// stylesheets (`/identity.css`, `/cockpit.css`), and same-origin HTML5 form
/// submission (`POST /cockpit/action`).
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'none'; style-src 'self'; connect-src 'none'; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'; form-action 'self'";
/// Maximum request body accepted by `POST /api/cockpit/evaluate` (`16 KiB`).
pub const MAX_BODY_BYTES: usize = 16_384;
/// Maximum request body accepted by `POST /cockpit/action` (`128 KiB`).
pub const MAX_ACTION_BODY_BYTES: usize = 131_072;
/// Maximum query-string length inspected when parsing `/cockpit?modules=...`.
pub const MAX_MODULES_QUERY_BYTES: usize = 512;
/// Maximum comma-separated module tokens inspected in `?modules=...`.
pub const MAX_MODULE_TOKENS: usize = 16;

pub(in crate::cockpit) const MAX_INLINE_ROWS: usize = 25;
pub(in crate::cockpit) const MAX_FORM_FIELDS: usize = 128;
pub(in crate::cockpit) const MAX_DISPLAYED_CONDITIONS: usize = 6;
pub(in crate::cockpit) const MAX_DISPLAYED_CLAIMS: usize = 12;
pub(in crate::cockpit) const MAX_DISPLAYED_SLURM_PARTITIONS: usize = 16;
pub(in crate::cockpit) const MAX_DISPLAYED_SLURM_JOBS: usize = 24;
pub(in crate::cockpit) const MAX_DISPLAYED_CAIRN_PROJECTS: usize = 24;
pub(in crate::cockpit) const MAX_DISPLAYED_CAIRN_CHANGES_PER_PROJECT: usize = MAX_INLINE_ROWS;
pub(in crate::cockpit) const MAX_DISPLAYED_WORK_ITEMS: usize = MAX_INLINE_ROWS;
pub(in crate::cockpit) const MAX_DISPLAYED_FAIRNESS_TENANTS: usize = 24;
pub(in crate::cockpit) const MAX_DISPLAYED_MERGE_QUEUE_PRS: usize = 32;
pub(in crate::cockpit) const MAX_DISPLAYED_MERGE_QUEUE_SKIPPED: usize = 16;
pub(in crate::cockpit) const MAX_DISPLAYED_MERGE_QUEUE_EVENTS: usize = 5;
pub(in crate::cockpit) const MAX_DISPLAYED_MERGE_QUEUE_PATHS_PER_ROW: usize = 2;
pub(in crate::cockpit) const MAX_DISPLAYED_MERGE_QUEUE_CONFLICTS_PER_EVENT: usize = 3;
pub(in crate::cockpit) const MAX_MERGE_TRAIN_REASON_BYTES: usize = 256;
pub(in crate::cockpit) const MAX_SLURM_PARTITION_BYTES: usize = 64;
pub(in crate::cockpit) const MAX_DISPLAYED_SHA_CHARS: usize = 12;

/// Same-origin CSS served at `/cockpit.css` under `style-src 'self'` after `/identity.css`.
/// Declares zero colors of its own — all palette, type, and square-geometry tokens come from `/identity.css`.
pub const COCKPIT_CSS: &str = "\
*,*::before,*::after{box-sizing:border-box}\
body{margin:0;padding:18px;background:var(--background);color:var(--foreground);font:14px/1.45 var(--sans)}\
a{color:var(--link)}\
.shell{max-width:1040px;width:100%;margin:0 auto;display:flex;flex-direction:column;gap:14px;min-width:0}\
.bar{display:flex;align-items:flex-end;justify-content:space-between;gap:12px;padding-bottom:14px;flex-wrap:wrap;min-width:0}\
.bar-brand{display:flex;align-items:flex-start;gap:12px;min-width:0;flex:1 1 320px}\
.bar-title{min-width:0;flex:1 1 240px;display:flex;flex-direction:column;gap:3px}\
.title{margin:0;font-size:20px;line-height:1.15;letter-spacing:-.01em;overflow-wrap:anywhere}\
.modbar{display:flex;align-items:center;gap:6px;flex-wrap:wrap;min-width:0}\
.card{border:1px solid var(--frame);border-radius:0;background:var(--secondary);padding:12px;display:flex;flex-direction:column;gap:8px;min-width:0}\
.card-title{font:700 12px/1.3 var(--mono);letter-spacing:.07em;text-transform:uppercase}\
.sub-title{font:700 12px/1.3 var(--mono);letter-spacing:.05em;text-transform:uppercase;margin-bottom:6px}\
.row{display:flex;align-items:center;justify-content:space-between;gap:10px;padding:8px 0;border-top:1px solid var(--border);flex-wrap:wrap;min-width:0}\
.row:first-child{border-top:none}\
.row-cairn{flex-direction:column;align-items:stretch;gap:6px}\
.cairn-top{display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;min-width:0}\
.cairn-controls{display:flex;align-items:center;gap:8px;flex-wrap:wrap;min-width:0}\
details.cairn-details{margin-top:4px;border-top:1px dashed var(--border);padding-top:6px;width:100%;min-width:0}\
details.cairn-details summary{cursor:pointer;display:flex;align-items:center;min-height:32px;font-family:var(--mono);font-size:11.5px;color:var(--muted-foreground)}\
details.cairn-details summary:hover{color:var(--foreground)}\
.tenant-strip{display:flex;flex-wrap:wrap;gap:6px;min-width:0}\
.row-main{min-width:0;flex:1 1 280px;display:flex;flex-direction:column;gap:4px}\
.row-head{display:flex;align-items:center;gap:6px;flex-wrap:wrap;min-width:0}\
.row-full{width:100%;min-width:0}\
.actions{display:flex;align-items:center;gap:8px;flex-wrap:wrap;min-width:0}\
.inline-form{display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap;margin:0;max-width:100%}\
.proof-form{display:flex;flex-direction:column;gap:8px;margin:0}\
.field{padding:6px 8px;font:12px/1.2 var(--mono);border:1px solid var(--frame);border-radius:0;background:var(--background);color:var(--foreground);max-width:100%;min-width:0}\
.field::placeholder{color:var(--muted-foreground);opacity:1}\
.check-label{display:inline-flex;align-items:center;gap:6px;white-space:nowrap;font-family:var(--mono);font-size:12px}\
.pill{display:inline-block;padding:2px 6px;border:1px solid var(--border-emphasis);border-radius:0;background:var(--muted);font:600 11px/1.3 var(--mono);text-transform:uppercase;white-space:nowrap}\
.pill-banner{white-space:normal;overflow-wrap:anywhere}\
.pill.ok{color:var(--success);background:var(--success-background);border-color:var(--success)}\
.pill.warn{color:var(--warning);background:var(--warning-background);border-color:var(--warning)}\
.pill.danger{color:var(--danger);background:var(--danger-background);border-color:var(--danger)}\
.mono{font-family:var(--mono);font-size:12px;overflow-wrap:anywhere}\
.muted{color:var(--muted-foreground);font-size:12.5px;overflow-wrap:anywhere}\
.event-list{display:flex;flex-direction:column;gap:6px}\
.event-item{display:flex;align-items:baseline;gap:6px;flex-wrap:wrap;min-width:0}\
.tbl-wrap{width:100%;max-width:100%;overflow-x:auto;-webkit-overflow-scrolling:touch}\
table.tbl{width:100%;border-collapse:collapse;font:12px/1.4 var(--mono)}\
table.tbl th,table.tbl td{text-align:left;padding:6px 8px;border-top:1px solid var(--border);vertical-align:top;overflow-wrap:anywhere}\
table.tbl th{color:var(--muted-foreground);font:700 11px/1.3 var(--mono);text-transform:uppercase;letter-spacing:.05em;border-top:none;border-bottom:1px solid var(--frame);white-space:nowrap;background:var(--table-head)}\
table.tbl td.col-nowrap{white-space:nowrap}\
a.btn,button.btn{display:inline-flex;align-items:center;justify-content:center;gap:6px;padding:6px 10px;border:1px solid var(--frame);border-radius:0;background:var(--secondary);color:var(--foreground);text-decoration:none;font:600 12px/1 var(--mono);letter-spacing:.04em;text-transform:uppercase;cursor:pointer;white-space:nowrap}\
button.btn-sm{padding:5px 8px;font-size:11px}\
a.btn:hover,button.btn:hover{background:var(--muted)}\
a.btn.mod-on{background:var(--foreground);color:var(--background);border-color:var(--foreground)}\
a.btn.mod-on:hover{opacity:.85}\
a.btn.mod-off{opacity:.75;border-style:dashed}\
textarea.proof-in{width:100%;min-height:105px;padding:8px;border:1px solid var(--frame);border-radius:0;background:var(--background);color:var(--foreground);font:12px/1.4 var(--mono)}\
pre.proof-out{margin:0;padding:10px;border:1px solid var(--border-emphasis);border-radius:0;background:var(--background);color:var(--foreground);font:12px/1.4 var(--mono);overflow:auto}\
.cairn-change-id{min-width:13ch}\
@media(max-width:720px){body{padding:12px max(12px,env(safe-area-inset-right)) max(16px,env(safe-area-inset-bottom)) max(12px,env(safe-area-inset-left))}a.btn,button.btn,button.btn-sm,.field,.check-label,details.cairn-details summary{min-height:44px}a.btn,button.btn{padding:8px 12px}button.btn-sm{padding:8px 10px}.inline-form{width:100%}.inline-form .field{flex:1 1 140px;max-width:100%}table.tbl{font-size:11.5px}table.tbl th,table.tbl td{padding:6px}table.tbl .field{min-height:40px;min-width:110px;max-width:180px;padding:6px 8px;font-size:12px}}\
";

pub(in crate::cockpit) const DEFAULT_EGGLOG_SAMPLE: &str = r#"{
  "mode": "workflow_equivalence",
  "old": { "nodes": { "gate": { "kind": "test", "depends_on": ["fmt", "lint"] } } },
  "new": { "nodes": { "gate": { "depends_on": ["lint", "fmt", "fmt"], "kind": "test" } } }
}"#;
