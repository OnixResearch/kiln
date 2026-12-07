use super::*;
use std::path::{Component, Path};

use kiln_microvm::backend::{
    Capabilities, CloudHypervisor, ConfinementKinds, Firecracker, NetworkCapability, VmmBackend,
};
use rusqlite::{Connection, OptionalExtension, params};

pub(super) fn qualification_reference(identity: &Option<String>) -> Result<(), String> {
    match identity {
        Some(identity)
            if identity.len() != 64 || !identity.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            Err("invalid independent VM qualification identity".into())
        }
        _ => Ok(()),
    }
}

// r[impl kiln.hosted.microvm.admission]
// r[impl kiln.hosted.microvm.admission.scenario.bounds]
/// Pure Firecracker runner admission against this execution policy. Image and
/// pool filesystem checks follow in the shell.
pub(super) fn backend_declared_network(backend: &Backend) -> Option<&str> {
    match backend {
        Backend::Namespaces { network, .. }
        | Backend::Qemu { network, .. }
        | Backend::Firecracker { network, .. }
        | Backend::Unikernel { network, .. }
        | Backend::CloudHypervisor { network, .. } => network.as_deref(),
    }
}

pub(super) fn backend_capabilities(backend: &Backend) -> Capabilities {
    match backend {
        Backend::Firecracker { .. } | Backend::Unikernel { .. } => Firecracker.capabilities(),
        Backend::CloudHypervisor { .. } => CloudHypervisor.capabilities(),
        Backend::Qemu { .. } | Backend::Namespaces { .. } => Capabilities {
            network: NetworkCapability::NoDevice,
            snapshot: false,
            arch: &["x86_64", "aarch64"],
            confinement: ConfinementKinds {
                seccomp: false,
                landlock: false,
                no_new_privs: false,
                cap_eff: false,
            },
            per_job: false,
        },
    }
}

pub(super) fn cache_partition_admitted(partition: Option<&str>, resctrl_mounted: bool) -> bool {
    partition.is_none() || resctrl_mounted
}

pub(super) fn admit_cache_partition(
    backend: &Backend,
    host: &kiln_microvm::host::HostFacts,
) -> Result<(), String> {
    let partition = match backend {
        Backend::Firecracker {
            cache_partition: partition,
            ..
        } => partition.as_deref(),
        _ => None,
    };
    if cache_partition_admitted(partition, host.resctrl_mounted) {
        Ok(())
    } else {
        Err("cache partition labels require an observed resctrl mount".into())
    }
}

pub(super) fn admit_snapshot(capabilities: &Capabilities, requested: bool) -> Result<(), String> {
    if requested && !capabilities.snapshot {
        return Err("warm pool requires a snapshot-capable backend".into());
    }
    Ok(())
}

pub(super) fn admit_cloud_hypervisor(
    config: &Config,
    label: &str,
    backend: &Backend,
) -> Result<(), String> {
    let Backend::CloudHypervisor {
        kernel,
        initrd,
        qualification_identity,
        warm_pool,
        version,
        cpu_affinity,
        ..
    } = backend
    else {
        return Err("not a Cloud Hypervisor runner".into());
    };
    let capabilities = backend_capabilities(backend);
    if !capabilities.admits_arch(std::env::consts::ARCH) {
        return Err("Cloud Hypervisor runner arch is not in its reviewed capability set".into());
    }
    if backend_declared_network(backend).is_some_and(|network| network != "none") {
        return Err("backend requests a guest network device".into());
    }
    if version.as_ref().is_some_and(|version| {
        version.trim().is_empty() || version.len() > 128 || version.contains('\0')
    }) {
        return Err("invalid Cloud Hypervisor version".into());
    }
    if cpu_affinity
        .as_ref()
        .is_some_and(|affinity| !valid_cpu_affinity(affinity))
    {
        return Err("invalid Cloud Hypervisor CPU affinity".into());
    }
    kernel.verify()?;
    initrd.verify()?;
    qualification_reference(qualification_identity)?;
    let policy = crate::microvm::machine_policy(backend).ok_or("not a Cloud Hypervisor runner")?;
    kiln_microvm::admission::admit_machine(
        &policy,
        &kiln_microvm::admission::HostBounds {
            unit_memory_bytes: config.memory_bytes,
            unit_tasks: config.processes,
            maximum_concurrent: config.maximum_concurrent,
            maximum_timeout_ms: config.maximum_timeout_ms,
        },
    )?;
    if let Some(pool) = warm_pool {
        crate::microvm::admit_pool_path(&pool.directory, &config.work_root)?;
    }
    if config
        .cache
        .as_ref()
        .is_some_and(|cache| cache.policies.iter().any(|p| p.runner == label))
    {
        return Err("cache policies cannot name a Cloud Hypervisor runner".into());
    }
    Ok(())
}

pub(super) fn admit_firecracker(
    config: &Config,
    _label: &str,
    backend: &Backend,
) -> Result<(), String> {
    let Backend::Firecracker {
        qualification_identity,
        host_preflight_override,
        warm_pool,
        debug_hold,
        version,
        ..
    } = backend
    else {
        return Err("not a Firecracker runner".into());
    };
    if version.as_ref().is_some_and(|version| {
        version.trim().is_empty() || version.len() > 128 || version.contains('\0')
    }) {
        return Err("invalid Firecracker version".into());
    }
    let capabilities = backend_capabilities(backend);
    if !capabilities.admits_arch(std::env::consts::ARCH) {
        return Err("Firecracker runner arch is not in its reviewed capability set".into());
    }
    if host_preflight_override.as_ref().is_some_and(|reason| {
        reason.trim().is_empty() || reason.len() > 1024 || reason.contains('\0')
    }) {
        return Err("invalid host preflight override".into());
    }
    let policy = crate::microvm::machine_policy(backend).ok_or("not a Firecracker runner")?;
    kiln_microvm::admission::admit_machine(
        &policy,
        &kiln_microvm::admission::HostBounds {
            unit_memory_bytes: config.memory_bytes,
            unit_tasks: config.processes,
            maximum_concurrent: config.maximum_concurrent,
            maximum_timeout_ms: config.maximum_timeout_ms,
        },
    )?;
    qualification_reference(qualification_identity)?;
    admit_snapshot(&capabilities, warm_pool.is_some())?;
    if let Some(pool) = warm_pool {
        crate::microvm::admit_pool_path(&pool.directory, &config.work_root)?;
    }
    // r[impl kiln.hosted.microvm.debug_hold.policy]
    // r[impl kiln.hosted.microvm.debug_hold.policy.scenario.bounds]
    if let Some(policy) = debug_hold {
        kiln_microvm::debug_hold::admit(policy, config.maximum_concurrent)?;
    }
    Ok(())
}
pub(super) fn clean(p: &Path) -> bool {
    p.is_absolute()
        && p.components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
}

pub fn init(db: &Connection) -> Result<(), String> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS hosted_execution_config(singleton INTEGER PRIMARY KEY CHECK(singleton=1),identity TEXT NOT NULL,config TEXT NOT NULL);
      CREATE TABLE IF NOT EXISTS hosted_execution(org TEXT NOT NULL,project TEXT NOT NULL,attempt TEXT NOT NULL,pipeline TEXT NOT NULL,request_identity TEXT NOT NULL,config_identity TEXT NOT NULL,unit TEXT NOT NULL,state TEXT NOT NULL,reserved_ms INTEGER NOT NULL,result TEXT,PRIMARY KEY(org,attempt));
      CREATE TABLE IF NOT EXISTS hosted_microvm_job(org TEXT NOT NULL,attempt TEXT NOT NULL,job TEXT NOT NULL,lifecycle TEXT NOT NULL,result TEXT,PRIMARY KEY(org,attempt,job));
      CREATE TABLE IF NOT EXISTS hosted_microvm_placement(org TEXT NOT NULL,attempt TEXT NOT NULL,job TEXT NOT NULL,host TEXT NOT NULL,trust_domain TEXT NOT NULL,class TEXT NOT NULL CHECK(class IN('untrusted','workload','trusted')),started_ms INTEGER NOT NULL,PRIMARY KEY(org,attempt,job));
      CREATE INDEX IF NOT EXISTS hosted_microvm_placement_host ON hosted_microvm_placement(host);") .map_err(|e|e.to_string())?;
    crate::placement::init(db)?;
    crate::debug_hold::init(db)
}
/// Trusted startup only. Existing in-flight/unknown effects pin their configuration.
pub fn configure(db: &mut Connection, config: &Config) -> Result<(), String> {
    config.validate()?;
    let identity = crate::identity(config)?;
    let tx = db.transaction().map_err(|e| e.to_string())?;
    let old: Option<String> = tx
        .query_row(
            "SELECT identity FROM hosted_execution_config WHERE singleton=1",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if old.as_ref().is_some_and(|v| v != &identity) {
        let active:u64=tx.query_row("SELECT count(*) FROM hosted_execution WHERE state IN ('reserved','running','unknown')",[],|r|crate::sqlite_u64(r,0)).map_err(|e|e.to_string())?;
        if active > 0 {
            return Err("execution configuration pinned by uncertain effects".into());
        }
    }
    tx.execute("INSERT INTO hosted_execution_config VALUES(1,?1,?2) ON CONFLICT(singleton) DO UPDATE SET identity=excluded.identity,config=excluded.config",params![identity,serde_json::to_string(config).map_err(|e|e.to_string())?]).map_err(|e|e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}
pub(super) fn configuration(db: &Connection) -> Result<(String, Config), String> {
    let (id, raw): (String, String) = db
        .query_row(
            "SELECT identity,config FROM hosted_execution_config WHERE singleton=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|_| "execution backend not configured")?;
    let config: Config = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    config.validate()?;
    Ok((id, config))
}
