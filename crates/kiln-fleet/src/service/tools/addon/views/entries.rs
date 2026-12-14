//! Static MCP resources (`resources/list`, 28 endpoints) and dynamic resource
//! templates (`resources/templates/list`, 12 templates).

const JSON_MIME: &str = "application/json";

const STATIC_ITEMS: &[(&str, &str, &str, &str)] = &[
    (
        "kiln-fleet://health",
        "Coordinator health",
        "Health check of the Kiln Fleet coordinator.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://version",
        "Coordinator version",
        "Coordinator binary version and metadata.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://snapshot",
        "Full fleet snapshot",
        "Complete snapshot of machines, claims, work, attempts, and swarms.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://whoami",
        "Caller identity",
        "Active caller principal, role, and repository permissions.",
        JSON_MIME,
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
        JSON_MIME,
    ),
    (
        "kiln-fleet://drift",
        "Machine drift report",
        "Desired machine specs, observed statuses, conditions, and drift classifications.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://repositories",
        "Known repositories",
        "Repositories configured or enrolled in Kiln Fleet.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://claims",
        "Open fleet claims",
        "Live claims with holders, scopes, fences and lease expiry.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://work",
        "Fleet work",
        "Ranked ready work and canonical work blocked with reasons.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://attempts",
        "Fleet attempts",
        "Attempts with phase, session and lease observations.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://decisions",
        "Fleet decisions",
        "Questions raised by fleet work and their recorded answers.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://dispatch",
        "Dispatcher status",
        "Dispatcher pause state and recent scheduling tick summary.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://disruption-budgets",
        "Disruption budgets",
        "Fleet disruption budgets governing concurrent maintenance.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://finalizers",
        "Attempt lifecycle finalizers",
        "Cleanup finalizer state machines for terminating and stuck attempts.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://reconcile-plan",
        "Dry-run reconciliation plan",
        "Side-effect-free drift rollout and finalizer cleanup plan (GET /v1/reconcile/plan).",
        JSON_MIME,
    ),
    (
        "kiln-fleet://swarms",
        "Swarm runs",
        "Kiln-governed swarm runs with rosters, boards, verdicts, and budgets.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://merge-train",
        "Merge train status",
        "Live merge train queue, conflict groups, and pause state.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://projects",
        "Enrolled projects",
        "Enrolled projects, checkouts, and Cairn detection status.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://windows",
        "Fleet terminal windows",
        "Coalesced terminal panes across all Fleet hosts.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://presence",
        "Cockpit presence",
        "Active operators and currently focused views.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://fairness",
        "DRF tenant fairness",
        "Dominant resource fairness slot and GPU share status.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://slurm",
        "Slurm cluster status",
        "Live Slurm partitions, node capacity, and active jobs.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://hc-connections",
        "Herdr connections",
        "Registered per-user and shared Herdr (hc) connection profiles.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://tokens",
        "Issued API tokens",
        "Active API tokens and scoped repository permissions.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://approvals",
        "PR contributor approvals",
        "Pending candidate-bound external contributor approvals.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://placement/capabilities",
        "Placement capabilities",
        "Available split, move, and live guest-move capabilities.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://placement/guest-move",
        "Guest-move overview",
        "Live Cloud Hypervisor guest-move prerequisites and history.",
        JSON_MIME,
    ),
];

const TEMPLATE_ITEMS: &[(&str, &str, &str, &str)] = &[
    (
        "kiln-fleet://swarms/{id}",
        "Swarm detail",
        "Single Kiln swarm run state, roster, and verdicts.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://swarms/{id}/board",
        "Swarm board",
        "Ordered swarm message board for one swarm run.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://swarms/{id}/graph",
        "Swarm graph",
        "Mention and lineage graph for one swarm run.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://slurm/jobs/{id}",
        "Slurm job detail",
        "Slurm job metadata and stdout/stderr log tails.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://attempts/{id}/pane",
        "Attempt pane output",
        "Sanitized terminal output of a live attempt.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://machines/{name}/windows",
        "Machine terminal windows",
        "Terminal panes on a specific Fleet machine.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://machines/{name}/windows/{pane}/control",
        "Pane control lease",
        "Current interactive control lease state for a pane.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://cairn/{repository}/changes",
        "Repository Cairn changes",
        "Active Cairn changes for one repository (percent-encode `/` as `%2F`).",
        JSON_MIME,
    ),
    (
        "kiln-fleet://cairn/{repository}/changes/{change_id}",
        "Cairn change detail",
        "Proposal, design, tasks, and dependencies for one Cairn change.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://placement/split/{id}",
        "Split placement status",
        "Status of a workload split placement.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://placement/move/{id}",
        "Move placement status",
        "Status of a queued workload move.",
        JSON_MIME,
    ),
    (
        "kiln-fleet://placement/guest-move/{id}",
        "Guest-move status",
        "Status of a live Cloud Hypervisor guest move.",
        JSON_MIME,
    ),
];

fn build_catalog(uri_key: &str, items: &[(&str, &str, &str, &str)]) -> serde_json::Value {
    items
        .iter()
        .map(|(uri, name, description, mime)| {
            serde_json::json!({
                uri_key: uri,
                "name": name,
                "description": format!("{description} {}", super::super::UNTRUSTED),
                "mimeType": mime,
            })
        })
        .collect::<Vec<serde_json::Value>>()
        .into()
}

pub(super) fn build_static() -> serde_json::Value {
    build_catalog("uri", STATIC_ITEMS)
}

pub(super) fn build_templates() -> serde_json::Value {
    build_catalog("uriTemplate", TEMPLATE_ITEMS)
}
