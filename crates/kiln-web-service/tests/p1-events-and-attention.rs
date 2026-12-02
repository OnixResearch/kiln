//! End-to-end served HTTPS tests for P1 multiplexed `/api/events` SSE fan-out,
//! prompt disconnect cleanup, `/api/implementation/attention`, campaign wake,
//! termination reconciliation, and inline plan review.
// r[verify kiln.web.multiplexed_sse_events]
// r[verify kiln.web.multiplexed_sse_events.scenario.fanout]
// r[verify kiln.implementation.campaign.unified_attention_and_recovery]
// r[verify kiln.implementation.campaign.unified_attention_and_recovery.scenario.resolve]

mod p1e;
