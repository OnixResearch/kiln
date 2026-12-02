//! End-to-end served HTTPS tests for P2 static asset caching/compression,
//! live Fair-Admission governance & AttemptMetrics, Plan Review stale-revision
//! & step-level feedback, and guarded publication/integration lifecycle actions.
// r[verify kiln.web.static_asset_caching_and_compression]
// r[verify kiln.web.static_asset_caching_and_compression.scenario.http_caching]
// r[verify kiln.admission.live_console_governance]
// r[verify kiln.admission.live_console_governance.scenario.honest_metrics]
// r[verify kiln.implementation.plan_review_console_surface]
// r[verify kiln.implementation.plan_review_console_surface.scenario.stale_plan]
// r[verify kiln.cairn.gate_passport_surface]

mod p2t;
