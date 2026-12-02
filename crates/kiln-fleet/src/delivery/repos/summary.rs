//! Pure census assembly, remote-host projection, and bounded diagnostics.

/// Pure assembly of host summaries, copies, and truncation state.
#[must_use]
pub fn assemble_census(
    input: super::types::CensusAssemblyInput,
) -> super::types::FleetRepositoriesResponse {
    let mut local_copies = input.local_copies;
    let mut is_truncated = input.is_truncated;

    local_copies.sort_by(|a, b| a.machine.cmp(&b.machine).then_with(|| a.path.cmp(&b.path)));
    if local_copies.len() > super::types::MAX_LOCAL_COPIES_PER_HOST {
        local_copies.truncate(super::types::MAX_LOCAL_COPIES_PER_HOST);
        is_truncated = true;
    }

    let mut remote_map = collect_remote_map(input.remote_hosts, &mut is_truncated);
    let mut acc = CensusAcc {
        hosts: Vec::with_capacity(
            input
                .all_machines
                .len()
                .min(super::types::MAX_MACHINES_SCAN),
        ),
        copies: Vec::new(),
    };

    for machine in input
        .all_machines
        .into_iter()
        .take(super::types::MAX_MACHINES_SCAN)
    {
        if machine == input.coordinator_machine {
            push_coordinator_host(
                machine,
                &local_copies,
                input.local_error.as_deref(),
                &mut acc,
            );
        } else if let Some((error, mut remote_copies)) = remote_map.remove(&machine) {
            let count = remote_copies.len();
            acc.hosts.push(super::types::HostCensus {
                machine,
                health: super::types::HostHealth::Unavailable,
                error: Some(error),
                copy_count: count,
            });
            acc.copies.append(&mut remote_copies);
        } else {
            acc.hosts.push(super::types::HostCensus {
                machine,
                health: super::types::HostHealth::Unavailable,
                error: Some("machine is not configured in herdr inventory".to_owned()),
                copy_count: 0,
            });
        }
    }

    acc.copies
        .sort_by(|a, b| a.machine.cmp(&b.machine).then_with(|| a.path.cmp(&b.path)));

    super::types::FleetRepositoriesResponse {
        schema: super::types::REPOSITORIES_SCHEMA.to_owned(),
        observed_at_ms: input.now_ms,
        hosts: acc.hosts,
        copies: acc.copies,
        is_bounded: true,
        is_truncated,
    }
}

struct CensusAcc {
    hosts: Vec<super::types::HostCensus>,
    copies: Vec<kiln_ci_core::repository_catalog::FleetLocalCopy>,
}

fn collect_remote_map(
    remote_hosts: Vec<super::types::RemoteHostProjection>,
    is_truncated: &mut bool,
) -> std::collections::BTreeMap<
    String,
    (
        String,
        Vec<kiln_ci_core::repository_catalog::FleetLocalCopy>,
    ),
> {
    let mut remote_map = std::collections::BTreeMap::new();
    for mut remote in remote_hosts
        .into_iter()
        .take(super::types::MAX_MACHINES_SCAN)
    {
        if remote_map.len() >= super::types::MAX_MACHINES_SCAN {
            break;
        }
        if remote.is_truncated || remote.copies.len() > super::types::MAX_LOCAL_COPIES_PER_HOST {
            *is_truncated = true;
        }
        remote.copies.sort_by(|a, b| a.path.cmp(&b.path));
        remote
            .copies
            .truncate(super::types::MAX_LOCAL_COPIES_PER_HOST);
        remote_map.insert(remote.machine, (remote.error, remote.copies));
    }
    remote_map
}

fn push_coordinator_host(
    machine: String,
    local_copies: &[kiln_ci_core::repository_catalog::FleetLocalCopy],
    local_error: Option<&str>,
    acc: &mut CensusAcc,
) {
    let count = local_copies.len();
    let health = if local_error.is_some() && count == 0 {
        super::types::HostHealth::Unavailable
    } else {
        super::types::HostHealth::Available
    };
    let error = match health {
        super::types::HostHealth::Unavailable => local_error.map(str::to_owned),
        super::types::HostHealth::Available => None,
    };
    acc.hosts.push(super::types::HostCensus {
        machine,
        health,
        error,
        copy_count: count,
    });
    acc.copies.extend(
        local_copies
            .iter()
            .take(super::types::MAX_LOCAL_COPIES_PER_HOST)
            .cloned(),
    );
}

pub(super) fn load_inventory_if_present(
    path: &std::path::Path,
) -> (Option<kiln_adapter_herdr::HerdrInventory>, Option<String>) {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => (
            None,
            Some("fleet inventory path must not be a symlink".to_owned()),
        ),
        Ok(_) => match crate::config::read_bounded(path, super::types::MAX_INVENTORY_BYTES)
            .and_then(|bytes| {
                std::str::from_utf8(&bytes)
                    .map(str::to_owned)
                    .map_err(|_| "fleet inventory is not UTF-8".to_owned())
            })
            .and_then(|text| kiln_adapter_herdr::HerdrInventory::from_json(&text))
        {
            Ok(inv) => (Some(inv), None),
            Err(err) => (None, Some(sanitize_error(&err))),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (None, None),
        Err(err) => (
            None,
            Some(sanitize_error(&format!(
                "fleet inventory is unreadable: {err}"
            ))),
        ),
    }
}

pub(super) fn project_remote_host(
    machine_name: &str,
    inv_machine: Option<&kiln_adapter_herdr::HerdrMachine>,
    inventory_error: Option<&str>,
    now_ms: u64,
) -> super::types::RemoteHostProjection {
    let Some(machine) = inv_machine else {
        let error = inventory_error.map_or_else(
            || "machine is not configured in herdr inventory".to_owned(),
            str::to_owned,
        );
        return super::types::RemoteHostProjection {
            machine: machine_name.to_owned(),
            error,
            copies: Vec::new(),
            is_truncated: false,
        };
    };

    let error = remote_host_error(machine);
    let total = machine.repositories.len();
    let is_truncated = total > super::types::MAX_LOCAL_COPIES_PER_HOST;
    let mut copies = Vec::with_capacity(total.min(super::types::MAX_LOCAL_COPIES_PER_HOST));
    for checkout_path in machine
        .repositories
        .values()
        .take(super::types::MAX_LOCAL_COPIES_PER_HOST)
    {
        let copy = kiln_ci_core::repository_catalog::FleetLocalCopy {
            machine: machine_name.to_owned(),
            path: truncate_utf8(
                checkout_path,
                kiln_ci_core::repository_catalog::MAX_PATH_BYTES,
            ),
            vcs: None,
            head_commit: None,
            branch_or_bookmark: None,
            dirty: None,
            ahead: None,
            behind: None,
            remotes: Vec::new(),
            cairn_count: None,
            observed_at_ms: Some(now_ms),
            health: kiln_ci_core::repository_catalog::CopyHealth::Unavailable,
            error: Some(error.clone()),
        };
        if kiln_ci_core::repository_catalog::validate_local_copy(&copy).is_ok() {
            copies.push(copy);
        }
    }
    super::types::RemoteHostProjection {
        machine: machine_name.to_owned(),
        error,
        copies,
        is_truncated,
    }
}

/// Pure diagnostic explaining why a remote host cannot be locally observed.
#[must_use]
pub fn remote_host_error(machine: &kiln_adapter_herdr::HerdrMachine) -> String {
    match (&machine.herdr_machine, &machine.ssh_target) {
        (None, None) => {
            "remote host has no herdr_machine or ssh_target configured for checkout census"
                .to_owned()
        }
        (Some(herdr), _) => {
            format!("remote host {herdr} is unreachable or offline for read-only repository census")
        }
        (None, Some(ssh)) => {
            format!("remote host ({ssh}) is unreachable or offline for read-only repository census")
        }
    }
}

pub(super) fn sanitize_error(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    truncate_utf8(cleaned.trim(), super::types::MAX_ERROR_BYTES)
}

pub(super) fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = 0_usize;
    for (idx, ch) in input.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    input.get(..end).unwrap_or("").to_owned()
}
