use super::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::fleet::Executable;
use kiln_types::ContentId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Image {
    pub path: PathBuf,
    pub blake3: ContentId,
}
impl Image {
    pub(crate) fn verify(&self) -> Result<PathBuf, String> {
        // Images and executables share the immutable content identity contract.
        Executable {
            path: self.path.clone(),
            blake3: self.blake3.clone(),
        }
        .verify()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Backend {
    #[serde(rename = "unikernel-test")]
    Unikernel {
        firecracker: Executable,
        kernel: Image,
        project: String,
        version: String,
        vcpus: u8,
        memory_mib: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<String>,
    },
    Namespaces {
        unshare: Executable,
        jq: Executable,
        mount: Executable,
        shell: Executable,
        runtime_roots: Vec<PathBuf>,
        /// Optional reviewed guest-network request; only `none` is admissible.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<String>,
    },
    Qemu {
        qemu: Executable,
        kernel: Image,
        initramfs: Image,
        root_image: Option<Image>,
        guest_shell: String,
        acceleration: String,
        qualification_identity: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<String>,
    },
    /// One Firecracker microVM per job: kernel and initramfs from the reviewed
    /// `microvm-guest` flake output, the source snapshot as a read-only
    /// virtio-blk image, vsock for the guest protocol and no network device.
    Firecracker {
        firecracker: Executable,
        kernel: Image,
        initrd: Image,
        guest_shell: String,
        vcpus: u8,
        memory_mib: u32,
        boot_timeout_ms: u64,
        source_image_mib: u32,
        warm_pool: Option<crate::microvm::WarmPool>,
        /// Opt-in debug hold of failed jobs; absent means disabled and keeps
        /// the configuration identity of profiles without the option.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        debug_hold: Option<kiln_microvm::debug_hold::DebugHoldPolicy>,
        qualification_identity: Option<String>,
        /// Operator declaration that this per-job microVM runner may execute
        /// approved untrusted pull-request runs (never with credentials or
        /// cache). Absent means not untrusted-capable and keeps identity.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        untrusted_capable: bool,
        /// Explicit operator override for unsafe host preflight facts on an
        /// untrusted-capable runner; recorded by the receipt.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_preflight_override: Option<String>,
        /// Reviewed trust-domain label. Runners sharing a domain are treated as
        /// one placement pool; untrusted and workload-bearing pools must differ.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trust_domain: Option<String>,
        /// Reviewed physical-host identity used for static co-residency checks.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_identity: Option<String>,
        /// Existing operator-created resctrl CAT group. Every VMM/vCPU thread
        /// is assigned before guest job dispatch; MBA is not full partitioning.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_partition: Option<String>,
        /// Reviewed CPU list for this runner's VMM, e.g. `0-3,8,10-11`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cpu_affinity: Option<String>,
        /// Reviewed VMM version; recorded in receipts and snapshot identity v2.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<String>,
    },
    /// One Cloud Hypervisor microVM per job. Cold boot and warm restore use the
    /// same guest agent, read-only source drive and vsock protocol.
    #[serde(rename = "cloud-hypervisor")]
    CloudHypervisor {
        cloud_hypervisor: Executable,
        kernel: Image,
        initrd: Image,
        guest_shell: String,
        vcpus: u8,
        memory_mib: u32,
        boot_timeout_ms: u64,
        source_image_mib: u32,
        qualification_identity: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        warm_pool: Option<crate::microvm::WarmPool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cpu_affinity: Option<String>,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretEnvironment {
    pub environment: String,
    pub name: String,
    pub revision: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkloadPolicy {
    pub organization: String,
    pub project: String,
    pub runner: String,
    pub audience: Option<String>,
    /// Operator-selected expected fleet tuple; actual binding is read from SQLite.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fleet: Option<crate::secrets::FleetGeneration>,
    pub secrets: Vec<SecretEnvironment>,
}
// r[impl kiln.hosted.fleet.secret_generation]
pub(super) fn workload_fleet_valid(policy: &WorkloadPolicy) -> bool {
    let credentials = policy.audience.is_some() || !policy.secrets.is_empty();
    match &policy.fleet {
        Some(fleet) => {
            credentials
                && crate::identifier(&fleet.instance_id)
                && crate::identifier(&fleet.request_id)
                && fleet.revision > 0
                && fleet.revision <= i64::MAX as u64
        }
        None => !credentials,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedProject {
    pub organization: String,
    pub project: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PricingPolicy {
    pub organization: String,
    pub runner: String,
    pub price_id: String,
    pub class: String,
    pub max_units: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub systemd_run: Executable,
    pub systemctl: Executable,
    /// Absolute taskset path; required only when a Firecracker runner pins CPUs.
    #[serde(default)]
    pub taskset: Option<Executable>,
    pub manager_runtime_directory: PathBuf,
    #[serde(default)]
    pub workload: Vec<WorkloadPolicy>,
    #[serde(default)]
    pub trusted_projects: Vec<TrustedProject>,
    #[serde(default)]
    pub pricing: Vec<PricingPolicy>,
    #[serde(default)]
    pub cache: Option<crate::cache::HostedCacheConfig>,
    pub env: Executable,
    pub work_root: PathBuf,
    pub runners: BTreeMap<String, Backend>,
    pub maximum_concurrent: u32,
    pub memory_bytes: u64,
    pub processes: u32,
    pub cpu_percent: u32,
    pub maximum_timeout_ms: u64,
    pub maximum_output_bytes: usize,
}
pub(super) fn valid_cpu_affinity(value: &str) -> bool {
    if value.is_empty() || value.len() > 256 || value.contains('\0') {
        return false;
    }
    let mut seen = std::collections::BTreeSet::new();
    for item in value.split(',') {
        let mut range = item.split('-');
        let Some(start) = range.next().and_then(|v| v.parse::<u32>().ok()) else {
            return false;
        };
        let end = match range.next() {
            Some(end) => match end.parse::<u32>() {
                Ok(end) => end,
                Err(_) => return false,
            },
            None => start,
        };
        if range.next().is_some() || start > end || end > 4095 {
            return false;
        }
        for cpu in start..=end {
            if !seen.insert(cpu) {
                return false;
            }
        }
    }
    true
}

pub(super) fn validate_trust_domains(
    runners: &std::collections::BTreeMap<String, Backend>,
    workload: &[WorkloadPolicy],
) -> Result<(), String> {
    let mut domains: std::collections::BTreeMap<&str, (bool, bool)> =
        std::collections::BTreeMap::new();
    let mut hosts: std::collections::BTreeMap<&str, (bool, bool)> =
        std::collections::BTreeMap::new();
    let mut partitions: std::collections::BTreeMap<&str, (bool, bool)> =
        std::collections::BTreeMap::new();
    for (label, backend) in runners {
        if let Backend::Firecracker {
            trust_domain,
            host_identity,
            cache_partition,
            cpu_affinity,
            untrusted_capable,
            ..
        } = backend
        {
            if *untrusted_capable
                && trust_domain.as_ref().is_none_or(|domain| {
                    domain.trim().is_empty() || domain.len() > 128 || domain.contains('\0')
                })
            {
                return Err("untrusted-capable Firecracker runner needs a trust domain".into());
            }
            if let Some(affinity) = cpu_affinity
                && !valid_cpu_affinity(affinity)
            {
                return Err("invalid Firecracker CPU affinity".into());
            }
            if *untrusted_capable
                && host_identity.as_ref().is_none_or(|host| {
                    host.trim().is_empty() || host.len() > 128 || host.contains('\0')
                })
            {
                return Err("untrusted-capable Firecracker runner needs a host identity".into());
            }
            let domain = trust_domain.as_deref().unwrap_or(label.as_str());
            if domain.trim().is_empty() || domain.len() > 128 || domain.contains('\0') {
                return Err("invalid Firecracker trust domain".into());
            }
            let workload = workload.iter().any(|policy| policy.runner == *label);
            let entry = domains.entry(domain).or_default();
            entry.0 |= *untrusted_capable;
            entry.1 |= workload;
            let host = host_identity.as_deref().unwrap_or(label.as_str());
            if host.trim().is_empty() || host.len() > 128 || host.contains('\0') {
                return Err("invalid Firecracker host identity".into());
            }
            let host_entry = hosts.entry(host).or_default();
            host_entry.0 |= *untrusted_capable;
            host_entry.1 |= workload;
            if let Some(partition) = cache_partition {
                if !crate::identifier(partition) || partition.len() > 128 {
                    return Err("invalid cache partition label".into());
                }
                let partition_entry = partitions.entry(partition).or_default();
                partition_entry.0 |= *untrusted_capable;
                partition_entry.1 |= workload;
            }
        }
    }
    if domains
        .values()
        .any(|(untrusted, workload)| *untrusted && *workload)
    {
        return Err("untrusted and workload-bearing runners cannot share a trust domain".into());
    }
    if hosts
        .values()
        .any(|(untrusted, workload)| *untrusted && *workload)
    {
        return Err("untrusted and workload-bearing runners cannot share a host".into());
    }
    if partitions
        .values()
        .any(|(untrusted, workload)| *untrusted && *workload)
    {
        return Err("untrusted and workload-bearing runners cannot share a cache partition".into());
    }
    Ok(())
}

impl Config {
    pub(super) fn validate(&self) -> Result<(), String> {
        if self.maximum_concurrent == 0
            || self.maximum_concurrent > 128
            || !(67_108_864..=68_719_476_736).contains(&self.memory_bytes)
            || !(8..=1024).contains(&self.processes)
            || !(1..=800).contains(&self.cpu_percent)
            || !(100..=3_600_000).contains(&self.maximum_timeout_ms)
            || !(1024..=1_048_576).contains(&self.maximum_output_bytes)
            || self.runners.is_empty()
            || self.runners.len() > 32
            || !clean(&self.work_root)
        {
            return Err("execution policy outside reviewed finite bounds".into());
        }
        self.systemd_run.verify()?;
        self.systemctl.verify()?;
        self.env.verify()?;
        if self.runners.values().any(|backend| {
            matches!(
                backend,
                Backend::Firecracker {
                    cpu_affinity: Some(_),
                    ..
                }
            )
        }) {
            self.taskset
                .as_ref()
                .ok_or("CPU affinity requires a configured taskset")?
                .verify()?;
        }
        for backend in self.runners.values() {
            if backend_declared_network(backend).is_some_and(|network| network != "none") {
                return Err("backend requests a guest network device".into());
            }
        }
        if let Some(cache) = &self.cache {
            cache.validate(&self.work_root)?;
            if cache
                .policies
                .iter()
                .any(|p| !self.runners.contains_key(&p.runner))
            {
                return Err("cache references an unreviewed runner".into());
            }
            for (label, backend) in &self.runners {
                if matches!(backend, Backend::Firecracker { .. }) {
                    cache.validate_microvm(label)?;
                }
            }
        }
        if !clean(&self.manager_runtime_directory)
            || self.manager_runtime_directory.parent() != Some(Path::new("/run/user"))
            || self
                .manager_runtime_directory
                .file_name()
                .and_then(|v| v.to_str())
                .is_none_or(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err("user manager runtime directory invalid".into());
        }
        if self.workload.len() > 128 {
            return Err("workload policy bound exceeded".into());
        }
        if self.trusted_projects.len() > 128
            || self
                .trusted_projects
                .iter()
                .any(|p| !crate::identifier(&p.organization) || !crate::identifier(&p.project))
        {
            return Err("invalid operator trusted-project allowlist".into());
        }
        if self.pricing.len() > 128 {
            return Err("execution pricing policy bound exceeded".into());
        }
        let mut prices = std::collections::BTreeSet::new();
        for price in &self.pricing {
            if !crate::identifier(&price.organization)
                || !self.runners.contains_key(&price.runner)
                || !crate::identifier(&price.price_id)
                || !crate::identifier(&price.class)
                || price.max_units == 0
                || price.max_units > 1_000_000_000
                || !prices.insert((
                    &price.organization,
                    &price.runner,
                    &price.price_id,
                    &price.class,
                ))
            {
                return Err("invalid exact operator execution price".into());
            }
        }
        validate_trust_domains(&self.runners, &self.workload)?;
        let mut grants = std::collections::BTreeSet::new();
        for policy in &self.workload {
            if !crate::identifier(&policy.organization)
                || !crate::identifier(&policy.project)
                || !self.runners.contains_key(&policy.runner)
                || policy.secrets.len() > 32
                || !grants.insert((&policy.organization, &policy.project, &policy.runner))
                || policy
                    .audience
                    .as_ref()
                    .is_some_and(|v| v.is_empty() || v.len() > 256)
            {
                return Err("invalid exact workload policy".into());
            }
            if !workload_fleet_valid(policy) {
                return Err("credential-bearing workload requires exact fleet generation".into());
            }
            let mut names = std::collections::BTreeSet::new();
            for secret in &policy.secrets {
                if !crate::identifier(&secret.name)
                    || secret.revision == 0
                    || !environment_name(&secret.environment)
                    || !names.insert(&secret.environment)
                {
                    return Err("invalid secret environment grant".into());
                }
            }
        }
        let root = self
            .work_root
            .canonicalize()
            .map_err(|_| "execution workspace root unavailable")?;
        if root == Path::new("/")
            || root
                .to_str()
                .is_none_or(onix_fleet_wire_core::store_path::is_canonical_store_root_or_subpath)
        {
            return Err("invalid private customer workspace root".into());
        }
        for (label, backend) in &self.runners {
            if !crate::identifier(label) {
                return Err("invalid runner label".into());
            }
            match backend {
                Backend::Unikernel {
                    firecracker,
                    kernel,
                    project,
                    version,
                    vcpus,
                    memory_mib,
                    network,
                } => {
                    if project != "unikraft"
                        || version.is_empty()
                        || version.len() > 128
                        || *vcpus != 1
                        || *memory_mib < 32
                        || u64::from(*memory_mib) * 1_048_576 > self.memory_bytes
                        || network.as_deref().is_some_and(|n| n != "none")
                    {
                        return Err("invalid trusted cold unikernel backend".into());
                    }
                    firecracker.verify()?;
                    kernel.verify()?;
                }
                Backend::Namespaces {
                    unshare,
                    jq,
                    mount,
                    shell,
                    runtime_roots,
                    network: _,
                } => {
                    unshare.verify()?;
                    jq.verify()?;
                    mount.verify()?;
                    shell.verify()?;
                    if runtime_roots.is_empty()
                        || runtime_roots.len() > 6
                        || runtime_roots.iter().any(|p| {
                            !["/nix/store", "/usr", "/bin", "/lib", "/lib64"]
                                .iter()
                                .any(|r| p == Path::new(r))
                        })
                    {
                        return Err(
                            "only read-only runtime roots may enter customer namespace".into()
                        );
                    }
                }
                Backend::Qemu {
                    qemu,
                    kernel,
                    initramfs,
                    root_image,
                    guest_shell,
                    acceleration,
                    qualification_identity,
                    network: _,
                } => {
                    qemu.verify()?;
                    kernel.verify()?;
                    initramfs.verify()?;
                    if let Some(image) = root_image {
                        image.verify()?;
                    }
                    if !["tcg", "kvm"].contains(&acceleration.as_str())
                        || !guest_shell.starts_with('/')
                        || guest_shell.len() > 4096
                        || guest_shell.contains('\0')
                    {
                        return Err("invalid VM backend".into());
                    }
                    qualification_reference(qualification_identity)?;
                }
                Backend::CloudHypervisor {
                    cloud_hypervisor,
                    kernel,
                    initrd,
                    ..
                } => {
                    admit_cloud_hypervisor(self, label, backend)?;
                    cloud_hypervisor.verify()?;
                    kernel.verify()?;
                    initrd.verify()?;
                }
                Backend::Firecracker {
                    firecracker,
                    kernel,
                    initrd,
                    warm_pool,
                    ..
                } => {
                    admit_firecracker(self, label, backend)?;
                    firecracker.verify()?;
                    kernel.verify()?;
                    initrd.verify()?;
                    if let Some(pool) = warm_pool {
                        crate::microvm::verify_pool_directory(&pool.directory)?;
                    }
                }
            }
        }
        Ok(())
    }
}
