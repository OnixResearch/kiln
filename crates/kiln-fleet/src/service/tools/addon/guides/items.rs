//! Operational MCP prompt metadata (`prompts/list`, 8 prompts).

struct PromptArg {
    name: &'static str,
    description: &'static str,
    required: bool,
}

struct PromptMeta {
    name: &'static str,
    description: &'static str,
    arguments: &'static [PromptArg],
}

const PROMPTS: &[PromptMeta] = &[
    PromptMeta {
        name: "kiln_claim_and_work",
        description: "Coordinate safely on a shared repository using Kiln claims, verification, and release/handoff.",
        arguments: &[
            PromptArg {
                name: "scope",
                description: "`<owner>/<repo> <path>` scope to claim",
                required: true,
            },
            PromptArg {
                name: "purpose",
                description: "Short description of the planned edit",
                required: true,
            },
        ],
    },
    PromptMeta {
        name: "kiln_cairn_dag_slurm",
        description: "Sync enrolled Cairn changes, preview the topological DAG, and launch Slurm coding-agent waves.",
        arguments: &[
            PromptArg {
                name: "repository",
                description: "Target `<owner>/<repo>`",
                required: true,
            },
            PromptArg {
                name: "agent_kind",
                description: "Coding agent (`omp`, `claude`, `codex`, `agy`)",
                required: false,
            },
            PromptArg {
                name: "partition",
                description: "Slurm partition (`batch` or `compute`)",
                required: false,
            },
        ],
    },
    PromptMeta {
        name: "kiln_merge_train_triage",
        description: "Inspect the Merge Train, resolve conflict groups, and manage pause/reorder/flush operations.",
        arguments: &[PromptArg {
            name: "repository",
            description: "Optional `<owner>/<repo>` focus",
            required: false,
        }],
    },
    PromptMeta {
        name: "kiln_swarm_orchestrate",
        description: "Create and run a Kiln-governed multi-agent swarm with board coordination and verdicts.",
        arguments: &[
            PromptArg {
                name: "title",
                description: "Swarm title",
                required: true,
            },
            PromptArg {
                name: "scope",
                description: "Allowed repository scope",
                required: true,
            },
        ],
    },
    PromptMeta {
        name: "kiln_reconcile_fleet",
        description: "Inspect machine drift, stuck finalizers, and dry-run reconciliation plans before applying remediation.",
        arguments: &[PromptArg {
            name: "machine",
            description: "Optional target machine label",
            required: false,
        }],
    },
    PromptMeta {
        name: "kiln_attempt_handoff",
        description: "Inspect an active Fleet attempt pane, answer open decisions, and hand off a verified commit.",
        arguments: &[PromptArg {
            name: "attempt",
            description: "64-hex attempt identity",
            required: true,
        }],
    },
    PromptMeta {
        name: "kiln_placement_move",
        description: "Evaluate placement capabilities and preview/submit workload split, move, or live Cloud Hypervisor guest moves.",
        arguments: &[PromptArg {
            name: "kind",
            description: "`split`, `move`, or `guest-move`",
            required: false,
        }],
    },
    PromptMeta {
        name: "kiln_project_onboard",
        description: "Enroll a project in Kiln, verify Cairn detection, and run initial Cairn sync.",
        arguments: &[
            PromptArg {
                name: "repository",
                description: "Repository `<owner>/<repo>`",
                required: true,
            },
            PromptArg {
                name: "checkout",
                description: "Local checkout path on the coordinator",
                required: false,
            },
        ],
    },
];

pub(super) fn all() -> serde_json::Value {
    serde_json::Value::Array(
        PROMPTS
            .iter()
            .map(|prompt| {
                let arguments: Vec<serde_json::Value> = prompt
                    .arguments
                    .iter()
                    .map(|arg| {
                        serde_json::json!({
                            "name": arg.name,
                            "description": arg.description,
                            "required": arg.required,
                        })
                    })
                    .collect();
                serde_json::json!({
                    "name": prompt.name,
                    "description": prompt.description,
                    "arguments": arguments,
                })
            })
            .collect(),
    )
}
