//! Static MCP resources (`resources/list`, 28 endpoints).

const STATIC_ITEMS: &[(&str, &str, &str, &str)] = &[
    (
        "kiln-fleet://health",
        "Coordinator health",
        "Health check of the Kiln Fleet coordinator.",
        "application/json",
    ),
    (
        "kiln-fleet://version",
        "Coordinator version",
        "Coordinator binary version and metadata.",
        "application/json",
    ),
    (
        "kiln-fleet://snapshot",
        "Full fleet snapshot",
        "Complete snapshot of machines, claims, work, attempts, and swarms.",
        "application/json",
    ),
    (
        "kiln-fleet://whoami",
        "Caller identity",
        "Active caller principal, role, and repository permissions.",
        "application/json",
    ),
    (
        "kiln-fleet://metrics",
        "Prometheus metrics",
        "Live Prometheus exposition metrics from the coordinator.",
        "text/plain",
    ),
    (
        "kiln-fleet://machines",
        "Fleet machines",
        "Registered machines, occupancy, health, and pause status.",
        "application/json",
    ),
    (
        "kiln-fleet://drift",
        "Machine drift report",
        "Desired machine specs, observed statuses, conditions, and drift classifications.",
        "application/json",
    ),
    (
        "kiln-fleet://repositories",
        "Known repositories",
        "Repositories configured or enrolled in Kiln Fleet.",
        "application/json",
    ),
    (
        "kiln-fleet://claims",
        "Open fleet claims",
        "Live claims with holders, scopes, fences and lease expiry.",
        "application/json",
    ),
    (
        "kiln-fleet://work",
        "Fleet work",
        "Ranked ready work and canonical work blocked with reasons.",
        "application/json",
    ),
    (
        "kiln-fleet://attempts",
        "Fleet attempts",
        "Attempts with phase, session and lease observations.",
        "application/json",
    ),
    (
        "kiln-fleet://decisions",
        "Fleet decisions",
        "Questions raised by fleet work and their recorded answers.",
        "application/json",
    ),
    (
        "kiln-fleet://dispatch",
        "Dispatcher status",
        "Dispatcher pause state and recent scheduling tick summary.",
        "application/json",
    ),
    (
        "kiln-fleet://disruption-budgets",
        "Disruption budgets",
        "Fleet disruption budgets governing concurrent maintenance.",
        "application/json",
    ),
    (
        "kiln-fleet://finalizers",
        "Attempt lifecycle finalizers",
        "Cleanup finalizer state machines for terminating and stuck attempts.",
        "application/json",
    ),
    (
        "kiln-fleet://reconcile-plan",
        "Dry-run reconciliation plan",
        "Side-effect-free drift rollout and finalizer cleanup plan (GET /v1/reconcile/plan).",
        "application/json",
    ),
    (
        "kiln-fleet://swarms",
        "Swarm runs",
        "Kiln-governed swarm runs with rosters, boards, verdicts, and budgets.",
        "application/json",
    ),
    (
        "kiln-fleet://merge-train",
        "Merge train status",
        "Live merge train queue, conflict groups, and pause state.",
        "application/json",
    ),
    (
        "kiln-fleet://projects",
        "Enrolled projects",
        "Enrolled projects, checkouts, and Cairn detection status.",
        "application/json",
    ),
    (
        "kiln-fleet://windows",
        "Fleet terminal windows",
        "Coalesced terminal panes across all Fleet hosts.",
        "application/json",
    ),
    (
        "kiln-fleet://presence",
        "Cockpit presence",
        "Active operators and currently focused views.",
        "application/json",
    ),
    (
        "kiln-fleet://fairness",
        "DRF tenant fairness",
        "Dominant resource fairness slot and GPU share status.",
        "application/json",
    ),
    (
        "kiln-fleet://slurm",
        "Slurm cluster status",
        "Live Slurm partitions, node capacity, and active jobs.",
        "application/json",
    ),
    (
        "kiln-fleet://hc-connections",
        "Herdr connections",
        "Registered per-user and shared Herdr (hc) connection profiles.",
        "application/json",
    ),
    (
        "kiln-fleet://tokens",
        "Issued API tokens",
        "Active API tokens and scoped repository permissions.",
        "application/json",
    ),
    (
        "kiln-fleet://approvals",
        "PR contributor approvals",
        "Pending candidate-bound external contributor approvals.",
        "application/json",
    ),
    (
        "kiln-fleet://placement/capabilities",
        "Placement capabilities",
        "Available split, move, and live guest-move capabilities.",
        "application/json",
    ),
    (
        "kiln-fleet://placement/guest-move",
        "Guest-move overview",
        "Live Cloud Hypervisor guest-move prerequisites and history.",
        "application/json",
    ),
];

pub(super) fn build() -> serde_json::Value {
    STATIC_ITEMS
        .iter()
        .map(|(uri, name, description, mime)| {
            serde_json::json!({
                "uri": uri,
                "name": name,
                "description": format!("{description} {}", super::super::UNTRUSTED),
                "mimeType": mime,
            })
        })
        .collect::<Vec<serde_json::Value>>()
        .into()
}
