//! Static declarative query parameter bound tables per registered Fleet RPC.

/// Maximum line count accepted by pane/capture query parameters.
pub const MAX_PANE_QUERY_LINES: u64 = 1_000;
/// Maximum byte length for free-text query parameter values (e.g. `member`).
pub const MAX_QUERY_PARAM_TEXT_BYTES: usize = 256;

/// Declarative validation bound for one Fleet `/v1/*` query parameter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueryParamBound {
    UnsignedRange { min: u64, max: u64 },
    Enum(&'static [&'static str]),
    Hex64,
    CommaSet(&'static [&'static str]),
    CommaU64List,
    NonEmptyText { max_bytes: usize },
    RepoSlug,
    ChangeId,
    TenantId,
    MachineLabel,
    HcConnectionId,
}

/// Named query parameter bound attached to a registered Fleet RPC endpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueryParamSpec {
    pub key: &'static str,
    pub bound: QueryParamBound,
}

const SNAPSHOT_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "include_expired",
        bound: QueryParamBound::Enum(&["true", "false"]),
    },
    QueryParamSpec {
        key: "work_limit",
        bound: QueryParamBound::UnsignedRange {
            min: 0,
            max: crate::gateway::core::MAX_LISTED_WORK as u64,
        },
    },
    QueryParamSpec {
        key: "slim",
        bound: QueryParamBound::Enum(&["true", "false"]),
    },
];

const WATCH_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "since",
        bound: QueryParamBound::UnsignedRange {
            min: 0,
            max: u64::MAX,
        },
    },
    QueryParamSpec {
        key: "format",
        bound: QueryParamBound::Enum(&["json", "sse"]),
    },
    QueryParamSpec {
        key: "wait_ms",
        bound: QueryParamBound::UnsignedRange {
            min: 0,
            max: crate::gateway::core::MAX_WATCH_WAIT_MS,
        },
    },
    QueryParamSpec {
        key: "repo",
        bound: QueryParamBound::RepoSlug,
    },
];

/// Maximum page size accepted by `GET /v1/work?limit=...`.
pub const MAX_WORK_QUERY_LIMIT: u64 = 200;

const WORK_LIST_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "repo",
        bound: QueryParamBound::RepoSlug,
    },
    QueryParamSpec {
        key: "owner",
        bound: QueryParamBound::NonEmptyText { max_bytes: 128 },
    },
    QueryParamSpec {
        key: "tenant",
        bound: QueryParamBound::TenantId,
    },
    QueryParamSpec {
        key: "mine",
        bound: QueryParamBound::Enum(&["true", "false"]),
    },
    QueryParamSpec {
        key: "actionable_only",
        bound: QueryParamBound::Enum(&["true", "false"]),
    },
    QueryParamSpec {
        key: "compact",
        bound: QueryParamBound::Enum(&["true", "false"]),
    },
    QueryParamSpec {
        key: "limit",
        bound: QueryParamBound::UnsignedRange {
            min: 1,
            max: MAX_WORK_QUERY_LIMIT,
        },
    },
    QueryParamSpec {
        key: "offset",
        bound: QueryParamBound::UnsignedRange {
            min: 0,
            max: u64::MAX,
        },
    },
    QueryParamSpec {
        key: "cursor",
        bound: QueryParamBound::NonEmptyText { max_bytes: 64 },
    },
];

const WINDOWS_CONNECTION_QUERY_BOUNDS: &[QueryParamSpec] = &[QueryParamSpec {
    key: "connection",
    bound: QueryParamBound::HcConnectionId,
}];

const WINDOWS_LIST_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "machine",
        bound: QueryParamBound::MachineLabel,
    },
    QueryParamSpec {
        key: "connection",
        bound: QueryParamBound::HcConnectionId,
    },
    QueryParamSpec {
        key: "owner",
        bound: QueryParamBound::TenantId,
    },
];

const WINDOWS_STREAM_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "history",
        bound: QueryParamBound::UnsignedRange {
            min: 0,
            max: crate::pane_hub::PANE_STREAM_MAX_HISTORY as u64,
        },
    },
    QueryParamSpec {
        key: "observe",
        bound: QueryParamBound::Enum(&["true", "false"]),
    },
    QueryParamSpec {
        key: "connection",
        bound: QueryParamBound::HcConnectionId,
    },
];

const VERSION_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "after",
        bound: QueryParamBound::Hex64,
    },
    QueryParamSpec {
        key: "wait_ms",
        bound: QueryParamBound::UnsignedRange {
            min: 0,
            max: crate::gateway::core::MAX_WATCH_WAIT_MS,
        },
    },
];

const CLAIMS_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "include",
        bound: QueryParamBound::CommaSet(&["foreign", "expired"]),
    },
    QueryParamSpec {
        key: "state",
        bound: QueryParamBound::Enum(&["live", "expired", "all"]),
    },
    QueryParamSpec {
        key: "limit",
        bound: QueryParamBound::UnsignedRange {
            min: 1,
            max: crate::gateway::core::MAX_LISTED_WORK as u64,
        },
    },
    QueryParamSpec {
        key: "cursor",
        bound: QueryParamBound::NonEmptyText { max_bytes: 64 },
    },
];

const PANE_QUERY_BOUNDS: &[QueryParamSpec] = &[QueryParamSpec {
    key: "lines",
    bound: QueryParamBound::UnsignedRange {
        min: 1,
        max: MAX_PANE_QUERY_LINES,
    },
}];

const WINDOW_CAPTURE_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "lines",
        bound: QueryParamBound::UnsignedRange {
            min: 1,
            max: MAX_PANE_QUERY_LINES,
        },
    },
    QueryParamSpec {
        key: "format",
        bound: QueryParamBound::Enum(&["text", "ansi"]),
    },
    QueryParamSpec {
        key: "source",
        bound: QueryParamBound::Enum(&["visible"]),
    },
    QueryParamSpec {
        key: "connection",
        bound: QueryParamBound::HcConnectionId,
    },
];

const SWARM_BOARD_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "since",
        bound: QueryParamBound::UnsignedRange {
            min: 0,
            max: u64::MAX,
        },
    },
    QueryParamSpec {
        key: "limit",
        bound: QueryParamBound::UnsignedRange {
            min: 0,
            max: usize::MAX as u64,
        },
    },
    QueryParamSpec {
        key: "seqs",
        bound: QueryParamBound::CommaU64List,
    },
    QueryParamSpec {
        key: "member",
        bound: QueryParamBound::NonEmptyText {
            max_bytes: MAX_QUERY_PARAM_TEXT_BYTES,
        },
    },
];

const SWARM_GRAPH_QUERY_BOUNDS: &[QueryParamSpec] = &[QueryParamSpec {
    key: "up_to_seq",
    bound: QueryParamBound::UnsignedRange {
        min: 0,
        max: u64::MAX,
    },
}];

const CAIRN_CHANGES_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "repository",
        bound: QueryParamBound::RepoSlug,
    },
    QueryParamSpec {
        key: "include_archived",
        bound: QueryParamBound::Enum(&["true", "false"]),
    },
];

const CAIRN_DETAIL_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "repository",
        bound: QueryParamBound::RepoSlug,
    },
    QueryParamSpec {
        key: "change",
        bound: QueryParamBound::ChangeId,
    },
    QueryParamSpec {
        key: "archived",
        bound: QueryParamBound::Enum(&["true", "false"]),
    },
];

const CLAIMS_UNITS_QUERY_BOUNDS: &[QueryParamSpec] = &[
    QueryParamSpec {
        key: "repo",
        bound: QueryParamBound::RepoSlug,
    },
    QueryParamSpec {
        key: "repository",
        bound: QueryParamBound::RepoSlug,
    },
];

const ROLLOUT_STATUS_QUERY_BOUNDS: &[QueryParamSpec] = &[QueryParamSpec {
    key: "since_seq",
    bound: QueryParamBound::UnsignedRange {
        min: 0,
        max: u64::MAX,
    },
}];

/// Declarative query parameter bounds for one registered Fleet RPC identifier.
#[must_use]
pub fn rpc_query_bounds(rpc_id: &str) -> &'static [QueryParamSpec] {
    if rpc_id == "fleet.snapshot" {
        return SNAPSHOT_QUERY_BOUNDS;
    }
    let Some(route) = kiln_fleet_core::routes::FleetRpcId::from_spec_id(rpc_id) else {
        return &[];
    };
    match route.query_kind() {
        kiln_fleet_core::routes::QueryKind::Watch => WATCH_QUERY_BOUNDS,
        kiln_fleet_core::routes::QueryKind::Version => VERSION_QUERY_BOUNDS,
        kiln_fleet_core::routes::QueryKind::ClaimsList => CLAIMS_QUERY_BOUNDS,
        kiln_fleet_core::routes::QueryKind::ClaimsUnits => CLAIMS_UNITS_QUERY_BOUNDS,
        kiln_fleet_core::routes::QueryKind::WorkList => WORK_LIST_QUERY_BOUNDS,
        kiln_fleet_core::routes::QueryKind::AttemptPane => PANE_QUERY_BOUNDS,
        kiln_fleet_core::routes::QueryKind::WindowCapture => WINDOW_CAPTURE_QUERY_BOUNDS,
        kiln_fleet_core::routes::QueryKind::WindowsConnection => WINDOWS_CONNECTION_QUERY_BOUNDS,
        kiln_fleet_core::routes::QueryKind::WindowsList => WINDOWS_LIST_QUERY_BOUNDS,
        kiln_fleet_core::routes::QueryKind::WindowsStream => WINDOWS_STREAM_QUERY_BOUNDS,
        kiln_fleet_core::routes::QueryKind::SwarmBoard => SWARM_BOARD_QUERY_BOUNDS,
        kiln_fleet_core::routes::QueryKind::SwarmGraph => SWARM_GRAPH_QUERY_BOUNDS,
        kiln_fleet_core::routes::QueryKind::CairnChanges => CAIRN_CHANGES_QUERY_BOUNDS,
        kiln_fleet_core::routes::QueryKind::CairnDetail => CAIRN_DETAIL_QUERY_BOUNDS,
        kiln_fleet_core::routes::QueryKind::RolloutStatus => ROLLOUT_STATUS_QUERY_BOUNDS,
        kiln_fleet_core::routes::QueryKind::None => &[],
    }
}
