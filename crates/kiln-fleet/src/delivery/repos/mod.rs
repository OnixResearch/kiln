//! Read-only Fleet local-copy census across configured machines and scan roots.
//!
//! Inspects configured checkouts in `inventory.json` and optional shallow
//! `repository_scan_roots` (`1..=2` depth) on the coordinator host without
//! mutating working trees, running remote fetches, or invoking Radicle
//! mutations. Remote fleet hosts that cannot be observed locally are reported
//! explicitly with `health: "unavailable"` and a clear diagnostic.

pub mod aspen_vcs;
pub mod dispatch;
mod extract;
mod locate;
mod probe;
mod summary;
mod types;

#[cfg(test)]
mod tests;

pub use self::aspen_vcs::{
    ASPEN_VCS_METADATA_DIR, ASPEN_VCS_OP_HEAD_SCHEMA, ASPEN_VCS_STORE_TYPE, ASPEN_VCS_TREE_SCHEMA,
    ASPEN_VCS_WORKSPACE_SCHEMA, AspenFlushReceipt, AspenMergeReceipt, AspenTreeEntry,
    AspenTreeSnapshot, AspenVcsError, AspenVcsWorkspaceBackend, AspenWorkspaceHandle,
    AspenWorkspaceManifest, AspenWorkspaceSummary, DirtyOverlaySummary, MAX_ASPEN_BLOB_BYTES,
    MAX_ASPEN_IDENTIFIER_BYTES, MAX_ASPEN_JSON_BYTES, MAX_ASPEN_OP_HEADS, MAX_ASPEN_PATH_BYTES,
    MAX_ASPEN_TREE_ENTRIES, SharedJjOpHead, compute_jj_op_head_id, inspect_aspen_workspace,
    is_aspen_backed_workspace, validate_blake3_hex, validate_identifier, validate_op_head_id,
    validate_relative_path,
};
pub use self::dispatch::{
    ASPEN_VCS_STORE_DIR_MARKER, AgentWorkspaceSource, AspenVcsConfig, ENV_KILN_ASPEN_VCS_STORE_DIR,
    FlushAgentWorkspaceRequest, FlushedAgentWorkspace, ProvisionAgentWorkspaceRequest,
    ProvisionedAgentWorkspace, WorkspaceBackendKind, WorkspaceDispatchError, flush_agent_workspace,
    flush_agent_workspace_with_env, provision_agent_workspace, provision_agent_workspace_with_env,
    resolve_aspen_vcs_config, resolve_aspen_vcs_config_with_env,
};
pub use self::extract::{
    is_commit_hex, parse_git_ahead_behind, parse_git_config_remotes, parse_git_head_file,
    parse_git_remote_v, parse_git_status_dirty, parse_jj_log_line, parse_pijul_channel,
    parse_pijul_config_remotes, parse_pijul_log_hash,
};
pub use self::locate::{count_cairn_changes, detect_vcs};
pub use self::summary::{assemble_census, remote_host_error};
pub use self::types::{
    COMMIT_HEX_LENGTHS, CensusAssemblyInput, FleetRepositoriesResponse, HostCensus, HostHealth,
    MAX_CAIRN_CHANGES, MAX_ERROR_BYTES, MAX_GIT_CONFIG_BYTES, MAX_INVENTORY_BYTES,
    MAX_LOCAL_COPIES_PER_HOST, MAX_REMOTES_PER_COPY, MAX_SCAN_DEPTH, MAX_SCAN_ENTRIES_PER_DIR,
    MAX_VCS_OUTPUT_BYTES, REPOSITORIES_SCHEMA, RemoteHostProjection, VCS_INSPECT_TIMEOUT_MS,
};

/// Collect the read-only Fleet local-copy census for the coordinator and all
/// configured peer/inventory hosts.
// r[impl kiln.fleet.local_copy_census]
#[must_use]
pub fn collect_repositories(
    config: &crate::config::FleetConfig,
    attached_inventory: Option<&kiln_adapter_herdr::HerdrInventory>,
    now_ms: u64,
) -> FleetRepositoriesResponse {
    let (loaded_inventory, inventory_error) = match attached_inventory {
        Some(inv) => (Some(inv.clone()), None),
        None => summary::load_inventory_if_present(&config.inventory),
    };
    let inventory = loaded_inventory.as_ref();
    let tools = locate::resolve_tools(config, inventory);

    let mut all_machines: std::collections::BTreeSet<String> = config
        .machines()
        .into_iter()
        .take(types::MAX_MACHINES_SCAN)
        .map(str::to_owned)
        .collect();
    if let Some(inv) = inventory {
        for machine in &inv.machines {
            if all_machines.len() >= types::MAX_MACHINES_SCAN {
                break;
            }
            all_machines.insert(machine.label.clone());
        }
    }

    let coordinator_inventory = inventory.and_then(|inv| inv.machine(&config.machine));
    let (local_candidates, is_local_scan_truncated) =
        locate::discover_local_checkouts(coordinator_inventory, &config.repository_scan_roots);

    let mut local_copies =
        Vec::with_capacity(local_candidates.len().min(MAX_LOCAL_COPIES_PER_HOST));
    for candidate in local_candidates.iter().take(MAX_LOCAL_COPIES_PER_HOST) {
        let copy = probe::inspect_local_checkout(&config.machine, candidate, &tools, now_ms);
        if kiln_ci_core::repository_catalog::validate_local_copy(&copy).is_ok() {
            local_copies.push(copy);
        }
    }

    let mut remote_hosts = Vec::with_capacity(all_machines.len().min(types::MAX_MACHINES_SCAN));
    for machine_name in all_machines.iter().take(types::MAX_MACHINES_SCAN) {
        if machine_name == &config.machine {
            continue;
        }
        let inv_machine = inventory.and_then(|inv| inv.machine(machine_name));
        let projection = summary::project_remote_host(
            machine_name,
            inv_machine,
            inventory_error.as_deref(),
            now_ms,
        );
        remote_hosts.push(projection);
    }

    let local_error =
        inventory_error.filter(|_| coordinator_inventory.is_none() && local_candidates.is_empty());

    assemble_census(CensusAssemblyInput {
        coordinator_machine: config.machine.clone(),
        all_machines,
        local_copies,
        local_error,
        is_truncated: is_local_scan_truncated,
        remote_hosts,
        now_ms,
    })
}
