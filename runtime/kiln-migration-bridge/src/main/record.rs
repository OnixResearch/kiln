//! Per-host outcome record beside Aspen's canonical evidence.
use std::path::Path;

use kiln_migration_bridge::BridgeOutcome;

use crate::create;
use crate::prerequisites::Vmm;

const OUTCOME_SCHEMA: &str = "kiln.migration-bridge.cli-outcome.v1";
const NON_CLAIMS: [&str; 5] = [
    "operator qualification reservation, not placement or resource authority",
    "byte-stream delivery does not commit placement, resume the destination or retire the source",
    "no guest TCP continuity, downtime or live-migration qualification",
    "no relay, WAN or NAT traversal",
    "one host's record; two-host qualification needs both hosts' records and the run manifest",
];

pub(crate) fn record(directory: &Path, outcome: &BridgeOutcome, vmm: &Vmm) -> Result<(), String> {
    let side = outcome.side.as_str();
    let receipt = outcome.receipt.as_ref();
    if let Some(receipt) = receipt {
        create(
            &directory.join(format!("{side}-evidence.preserves")),
            &receipt.evidence,
        )?;
    }
    let value = serde_json::json!({
        "schema": OUTCOME_SCHEMA,
        "plan_identity": outcome.plan_identity,
        "side": side,
        "verdict": outcome.verdict.as_str(),
        "listener_closed": outcome.listener_closed,
        "placement_committed": outcome.placement_committed,
        "receipt": receipt.map(|receipt| serde_json::json!({
            "evidence_ref": receipt.evidence_ref,
            "terminal": receipt.terminal,
            "delivery": receipt.delivery,
            "path": receipt.path,
            "sent_bytes": receipt.sent_bytes,
            "received_bytes": receipt.received_bytes,
            "sent_frames": receipt.sent_frames,
            "received_frames": receipt.received_frames,
            "local_consumed_bytes": receipt.local_consumed_bytes,
            "automatic_retry_count": receipt.automatic_retry_count,
            "duration_ms": receipt.duration_ms,
            "reset_observed": receipt.reset_observed,
            "cleanup_observed": receipt.cleanup_observed,
        })),
        "vmm": {
            "binary": vmm.binary,
            "version": vmm.version,
            "pid": vmm.pid,
            "uid": vmm.uid,
        },
        "non_claims": NON_CLAIMS,
    });
    let bytes =
        serde_json::to_vec_pretty(&value).map_err(|error| format!("outcome record: {error}"))?;
    create(&directory.join(format!("{side}-outcome.json")), &bytes)
}
