//! Dynamic MCP resource templates (`resources/templates/list`, 12 templates).

const TEMPLATE_ITEMS: &[(&str, &str, &str)] = &[
    (
        "kiln-fleet://swarms/{id}",
        "Swarm detail",
        "Single Kiln swarm run state, roster, and verdicts.",
    ),
    (
        "kiln-fleet://swarms/{id}/board",
        "Swarm board",
        "Ordered swarm message board for one swarm run.",
    ),
    (
        "kiln-fleet://swarms/{id}/graph",
        "Swarm graph",
        "Mention and lineage graph for one swarm run.",
    ),
    (
        "kiln-fleet://slurm/jobs/{id}",
        "Slurm job detail",
        "Slurm job metadata and stdout/stderr log tails.",
    ),
    (
        "kiln-fleet://attempts/{id}/pane",
        "Attempt pane output",
        "Sanitized terminal output of a live attempt.",
    ),
    (
        "kiln-fleet://machines/{name}/windows",
        "Machine terminal windows",
        "Terminal panes on a specific Fleet machine.",
    ),
    (
        "kiln-fleet://machines/{name}/windows/{pane}/control",
        "Pane control lease",
        "Current interactive control lease state for a pane.",
    ),
    (
        "kiln-fleet://cairn/{repository}/changes",
        "Repository Cairn changes",
        "Active Cairn changes for one repository (percent-encode `/` as `%2F`).",
    ),
    (
        "kiln-fleet://cairn/{repository}/changes/{change_id}",
        "Cairn change detail",
        "Proposal, design, tasks, and dependencies for one Cairn change.",
    ),
    (
        "kiln-fleet://placement/split/{id}",
        "Split placement status",
        "Status of a workload split placement.",
    ),
    (
        "kiln-fleet://placement/move/{id}",
        "Move placement status",
        "Status of a queued workload move.",
    ),
    (
        "kiln-fleet://placement/guest-move/{id}",
        "Guest-move status",
        "Status of a live Cloud Hypervisor guest move.",
    ),
];

pub(super) fn build() -> serde_json::Value {
    TEMPLATE_ITEMS
        .iter()
        .map(|(template, name, description)| {
            serde_json::json!({
                "uriTemplate": template,
                "name": name,
                "description": format!("{description} {}", super::super::UNTRUSTED),
                "mimeType": "application/json",
            })
        })
        .collect::<Vec<serde_json::Value>>()
        .into()
}
