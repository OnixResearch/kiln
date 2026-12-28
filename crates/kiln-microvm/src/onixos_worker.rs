//! Pure FCIS boot plan and boot audit gate for Nix-free OnixOS worker microVMs.
//!
//! This module performs no I/O, process spawning, or clock reads. It validates
//! [`OnixosWorkerVmSpec`], produces a deterministic Firecracker/ChaosControl
//! KVM [`OnixosWorkerVmPlan`] with a BLAKE3 `plan_digest`, and evaluates
//! host-observed [`OnixosWorkerBootAudit`] facts into an exhaustive
//! [`OnixosWorkerBootVerdict`].

use std::fmt;
use std::net::Ipv4Addr;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

/// Canonical schema identifier for Nix-free OnixOS worker microVM specs.
pub const ONIXOS_WORKER_VM_SCHEMA: &str = "kiln.onixos-worker-vm.v1";

/// Canonical schema identifier for compiled Nix-free OnixOS worker microVM plans.
pub const ONIXOS_WORKER_VM_PLAN_SCHEMA: &str = "kiln.onixos-worker-vm-plan.v1";

/// Minimum permitted vCPU count for an OnixOS worker microVM.
pub const MIN_VCPUS: u16 = 1;

/// Maximum permitted vCPU count for an OnixOS worker microVM.
pub const MAX_VCPUS: u16 = 64;

/// Minimum permitted guest memory in MiB for an OnixOS worker microVM.
pub const MIN_MEMORY_MIB: u32 = 256;

/// Maximum permitted hostname length (RFC 1123 label bound).
pub const MAX_HOSTNAME_BYTES: usize = 63;

/// Maximum permitted path length for kernel, initrd, image, and peer config paths.
pub const MAX_PATH_BYTES: usize = 4_096;

/// Legacy Nix store path fragment forbidden anywhere in a Nix-free worker spec.
const NIX_STORE_FRAGMENT: &str = "/nix/store";

/// Domain separator for deterministic BLAKE3 plan digests.
const PLAN_DIGEST_DOMAIN: &str = "kiln.onixos-worker-vm-plan.v1";

/// Pure FCIS specification for booting a Nix-free OnixOS worker microVM.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnixosWorkerVmSpec {
    pub schema: String,
    pub hostname: String,
    pub kernel_path: String,
    pub initrd_path: String,
    pub mantle_store_image: String,
    pub claim_fence_epoch: u64,
    pub tailscale_address: String,
    pub cas_peers_file: String,
    pub nix_required: bool,
    pub vcpus: u16,
    pub memory_mib: u32,
}

impl OnixosWorkerVmSpec {
    /// Validate this spec against all Nix-free, path, network, and resource invariants.
    pub fn validate(&self) -> Result<(), OnixosWorkerVmError> {
        validate_vm_spec(self)
    }

    /// Compile this spec into a deterministic Firecracker/ChaosControl KVM boot plan.
    pub fn plan(&self) -> Result<OnixosWorkerVmPlan, OnixosWorkerVmError> {
        plan_onixos_worker_vm(self)
    }
}

/// Exhaustive validation error taxonomy for [`OnixosWorkerVmSpec`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OnixosWorkerVmError {
    InvalidSchema {
        expected: &'static str,
        actual: String,
    },
    InvalidHostname {
        hostname: String,
    },
    NixRequiredForbidden,
    NixStorePathRejected {
        field: &'static str,
        path: String,
    },
    PathTraversalRejected {
        field: &'static str,
        path: String,
    },
    InvalidPath {
        field: &'static str,
        path: String,
    },
    NonPositiveClaimFenceEpoch,
    InvalidTailscaleAddress {
        address: String,
    },
    InvalidVcpus {
        vcpus: u16,
        min: u16,
        max: u16,
    },
    InsufficientMemoryMib {
        memory_mib: u32,
        min: u32,
    },
}

impl fmt::Display for OnixosWorkerVmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema { expected, actual } => {
                write!(
                    f,
                    "invalid OnixOS worker VM schema: expected {expected}, got {actual}"
                )
            }
            Self::InvalidHostname { hostname } => {
                write!(f, "invalid worker hostname: {hostname:?}")
            }
            Self::NixRequiredForbidden => {
                write!(
                    f,
                    "nix_required must be false for Nix-free OnixOS worker microVMs"
                )
            }
            Self::NixStorePathRejected { field, path } => {
                write!(f, "legacy /nix/store path rejected in {field}: {path}")
            }
            Self::PathTraversalRejected { field, path } => {
                write!(f, "path traversal rejected in {field}: {path}")
            }
            Self::InvalidPath { field, path } => {
                write!(f, "invalid absolute path in {field}: {path}")
            }
            Self::NonPositiveClaimFenceEpoch => {
                write!(f, "claim_fence_epoch must be greater than zero")
            }
            Self::InvalidTailscaleAddress { address } => {
                write!(
                    f,
                    "tailscale_address must be in 100.64.0.0/10 or 127.0.0.1: {address}"
                )
            }
            Self::InvalidVcpus { vcpus, min, max } => {
                write!(f, "vcpus {vcpus} out of admitted range {min}..={max}")
            }
            Self::InsufficientMemoryMib { memory_mib, min } => {
                write!(
                    f,
                    "memory_mib {memory_mib} is below minimum required {min} MiB"
                )
            }
        }
    }
}

impl std::error::Error for OnixosWorkerVmError {}

/// Deterministic Firecracker / ChaosControl KVM boot plan for an OnixOS worker microVM.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnixosWorkerVmPlan {
    pub schema: String,
    pub hostname: String,
    pub kernel_path: String,
    pub initrd_path: String,
    pub mantle_store_image: String,
    pub claim_fence_epoch: u64,
    pub tailscale_address: String,
    pub cas_peers_file: String,
    pub vcpus: u16,
    pub memory_mib: u32,
    pub kernel_cmdline: String,
    pub plan_digest: String,
}

/// Observed boot-time facts from a booted Nix-free OnixOS worker microVM.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnixosWorkerBootAudit {
    pub mantle_store_mounted: bool,
    pub rust_cache_socket_ready: bool,
    pub herdr_active: bool,
    pub branchfs_fuse_ready: bool,
    pub nix_daemon_absent: bool,
    #[serde(default)]
    pub failed_services: Vec<String>,
}

/// Exhaustive boot-audit gate verdict for a Nix-free OnixOS worker microVM.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum OnixosWorkerBootVerdict {
    Ready,
    NixContaminationDetected,
    MantleStoreUnmounted,
    ServiceNotReady(Vec<String>),
    InvalidSpec(String),
}

impl OnixosWorkerBootVerdict {
    /// Returns `true` only when the microVM passed every Nix-free boot gate.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        match self {
            Self::Ready => true,
            Self::NixContaminationDetected
            | Self::MantleStoreUnmounted
            | Self::ServiceNotReady(_)
            | Self::InvalidSpec(_) => false,
        }
    }
}

/// Validate [`OnixosWorkerVmSpec`] without side effects.
pub fn validate_vm_spec(spec: &OnixosWorkerVmSpec) -> Result<(), OnixosWorkerVmError> {
    if spec.schema != ONIXOS_WORKER_VM_SCHEMA {
        return Err(OnixosWorkerVmError::InvalidSchema {
            expected: ONIXOS_WORKER_VM_SCHEMA,
            actual: spec.schema.clone(),
        });
    }
    validate_hostname(&spec.hostname)?;
    if spec.nix_required {
        return Err(OnixosWorkerVmError::NixRequiredForbidden);
    }
    validate_path("kernel_path", &spec.kernel_path)?;
    validate_path("initrd_path", &spec.initrd_path)?;
    validate_path("mantle_store_image", &spec.mantle_store_image)?;
    validate_path("cas_peers_file", &spec.cas_peers_file)?;
    if spec.claim_fence_epoch == 0 {
        return Err(OnixosWorkerVmError::NonPositiveClaimFenceEpoch);
    }
    validate_tailscale_address(&spec.tailscale_address)?;
    if spec.vcpus < MIN_VCPUS || spec.vcpus > MAX_VCPUS {
        return Err(OnixosWorkerVmError::InvalidVcpus {
            vcpus: spec.vcpus,
            min: MIN_VCPUS,
            max: MAX_VCPUS,
        });
    }
    if spec.memory_mib < MIN_MEMORY_MIB {
        return Err(OnixosWorkerVmError::InsufficientMemoryMib {
            memory_mib: spec.memory_mib,
            min: MIN_MEMORY_MIB,
        });
    }
    Ok(())
}

/// Compile a validated [`OnixosWorkerVmSpec`] into a deterministic [`OnixosWorkerVmPlan`].
pub fn plan_onixos_worker_vm(
    spec: &OnixosWorkerVmSpec,
) -> Result<OnixosWorkerVmPlan, OnixosWorkerVmError> {
    validate_vm_spec(spec)?;

    let kernel_cmdline = format!(
        "{} onixos.nix_free=1 onixos.hostname={} onixos.mantle_store={} onixos.claim_fence_epoch={} onixos.tailscale_addr={} onixos.cas_peers={}",
        crate::BOOT_ARGS,
        spec.hostname,
        spec.mantle_store_image,
        spec.claim_fence_epoch,
        spec.tailscale_address,
        spec.cas_peers_file,
    );

    let plan_digest = compute_plan_digest(spec, &kernel_cmdline);

    Ok(OnixosWorkerVmPlan {
        schema: ONIXOS_WORKER_VM_PLAN_SCHEMA.to_string(),
        hostname: spec.hostname.clone(),
        kernel_path: spec.kernel_path.clone(),
        initrd_path: spec.initrd_path.clone(),
        mantle_store_image: spec.mantle_store_image.clone(),
        claim_fence_epoch: spec.claim_fence_epoch,
        tailscale_address: spec.tailscale_address.clone(),
        cas_peers_file: spec.cas_peers_file.clone(),
        vcpus: spec.vcpus,
        memory_mib: spec.memory_mib,
        kernel_cmdline,
        plan_digest,
    })
}

/// Evaluate observed worker microVM boot facts against its [`OnixosWorkerVmSpec`].
#[must_use]
pub fn evaluate_boot_audit(
    spec: &OnixosWorkerVmSpec,
    audit: &OnixosWorkerBootAudit,
) -> OnixosWorkerBootVerdict {
    if let Err(error) = validate_vm_spec(spec) {
        return OnixosWorkerBootVerdict::InvalidSpec(error.to_string());
    }
    if !audit.nix_daemon_absent {
        return OnixosWorkerBootVerdict::NixContaminationDetected;
    }
    if !audit.mantle_store_mounted {
        return OnixosWorkerBootVerdict::MantleStoreUnmounted;
    }

    let mut not_ready = Vec::new();
    if !audit.rust_cache_socket_ready {
        not_ready.push("mantle-rust-cache".to_string());
    }
    if !audit.herdr_active {
        not_ready.push("herdr".to_string());
    }
    if !audit.branchfs_fuse_ready {
        not_ready.push("kiln-branchfs-fuse".to_string());
    }
    for service in &audit.failed_services {
        let trimmed = service.trim();
        if !trimmed.is_empty() && !not_ready.iter().any(|existing| existing == trimmed) {
            not_ready.push(trimmed.to_string());
        }
    }
    if !not_ready.is_empty() {
        return OnixosWorkerBootVerdict::ServiceNotReady(not_ready);
    }

    OnixosWorkerBootVerdict::Ready
}

fn validate_hostname(hostname: &str) -> Result<(), OnixosWorkerVmError> {
    let valid = !hostname.is_empty()
        && hostname.len() <= MAX_HOSTNAME_BYTES
        && !hostname.starts_with('-')
        && !hostname.ends_with('-')
        && hostname
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if !valid {
        return Err(OnixosWorkerVmError::InvalidHostname {
            hostname: hostname.to_string(),
        });
    }
    Ok(())
}

fn validate_path(field: &'static str, path: &str) -> Result<(), OnixosWorkerVmError> {
    if path.contains(NIX_STORE_FRAGMENT) {
        return Err(OnixosWorkerVmError::NixStorePathRejected {
            field,
            path: path.to_string(),
        });
    }
    if path.contains('\0')
        || path.contains("//")
        || Path::new(path)
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(OnixosWorkerVmError::PathTraversalRejected {
            field,
            path: path.to_string(),
        });
    }
    if path.is_empty()
        || path.len() > MAX_PATH_BYTES
        || !Path::new(path).is_absolute()
        || path
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return Err(OnixosWorkerVmError::InvalidPath {
            field,
            path: path.to_string(),
        });
    }
    Ok(())
}

fn validate_tailscale_address(address: &str) -> Result<Ipv4Addr, OnixosWorkerVmError> {
    let parsed: Ipv4Addr =
        address
            .parse()
            .map_err(|_| OnixosWorkerVmError::InvalidTailscaleAddress {
                address: address.to_string(),
            })?;
    let [first, second, _, _] = parsed.octets();
    let is_cgnat_tailscale = first == 100 && (64..=127).contains(&second);
    if parsed == Ipv4Addr::LOCALHOST || is_cgnat_tailscale {
        Ok(parsed)
    } else {
        Err(OnixosWorkerVmError::InvalidTailscaleAddress {
            address: address.to_string(),
        })
    }
}

fn compute_plan_digest(spec: &OnixosWorkerVmSpec, kernel_cmdline: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    update_str(&mut hasher, PLAN_DIGEST_DOMAIN);
    update_str(&mut hasher, &spec.schema);
    update_str(&mut hasher, &spec.hostname);
    update_str(&mut hasher, &spec.kernel_path);
    update_str(&mut hasher, &spec.initrd_path);
    update_str(&mut hasher, &spec.mantle_store_image);
    hasher.update(&spec.claim_fence_epoch.to_le_bytes());
    update_str(&mut hasher, &spec.tailscale_address);
    update_str(&mut hasher, &spec.cas_peers_file);
    hasher.update(&[u8::from(spec.nix_required)]);
    hasher.update(&spec.vcpus.to_le_bytes());
    hasher.update(&spec.memory_mib.to_le_bytes());
    update_str(&mut hasher, kernel_cmdline);
    hasher.finalize().to_hex().to_string()
}

pub(crate) fn update_str(hasher: &mut blake3::Hasher, value: &str) {
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_spec() -> OnixosWorkerVmSpec {
        OnixosWorkerVmSpec {
            schema: ONIXOS_WORKER_VM_SCHEMA.to_string(),
            hostname: "onixos-worker-01".to_string(),
            kernel_path: "/var/lib/kiln/onixos/vmlinux".to_string(),
            initrd_path: "/var/lib/kiln/onixos/initrd.img".to_string(),
            mantle_store_image: "/var/lib/kiln/onixos/mantle-store.ext4".to_string(),
            claim_fence_epoch: 4135,
            tailscale_address: "100.101.42.7".to_string(),
            cas_peers_file: "/etc/kiln/mantle-cas-peers.json".to_string(),
            nix_required: false,
            vcpus: 8,
            memory_mib: 4096,
        }
    }

    fn healthy_audit() -> OnixosWorkerBootAudit {
        OnixosWorkerBootAudit {
            mantle_store_mounted: true,
            rust_cache_socket_ready: true,
            herdr_active: true,
            branchfs_fuse_ready: true,
            nix_daemon_absent: true,
            failed_services: Vec::new(),
        }
    }

    #[test]
    fn valid_spec_builds_deterministic_plan_and_digest() -> Result<(), Box<dyn std::error::Error>> {
        let spec = valid_spec();
        let plan_a = spec.plan()?;
        let plan_b = plan_onixos_worker_vm(&spec)?;
        assert_eq!(plan_a, plan_b);
        assert_eq!(plan_a.schema, ONIXOS_WORKER_VM_PLAN_SCHEMA);
        assert!(crate::is_identity(&plan_a.plan_digest));
        assert!(plan_a.kernel_cmdline.contains("onixos.nix_free=1"));
        assert!(
            plan_a
                .kernel_cmdline
                .contains("onixos.hostname=onixos-worker-01")
        );
        assert!(
            plan_a
                .kernel_cmdline
                .contains("onixos.claim_fence_epoch=4135")
        );
        assert!(
            plan_a
                .kernel_cmdline
                .contains("onixos.tailscale_addr=100.101.42.7")
        );

        let mut modified = spec;
        modified.claim_fence_epoch = 4136;
        let plan_c = modified.plan()?;
        assert_ne!(plan_a.plan_digest, plan_c.plan_digest);
        Ok(())
    }

    #[test]
    fn loopback_and_tailscale_boundaries_are_admitted() {
        for addr in ["127.0.0.1", "100.64.0.1", "100.127.255.254"] {
            let mut spec = valid_spec();
            spec.tailscale_address = addr.to_string();
            assert!(spec.validate().is_ok(), "address {addr} should be admitted");
        }
        for bad_addr in [
            "10.0.0.1",
            "192.168.1.5",
            "100.63.255.255",
            "100.128.0.0",
            "::1",
            "not-an-ip",
        ] {
            let mut spec = valid_spec();
            spec.tailscale_address = bad_addr.to_string();
            assert_eq!(
                spec.validate(),
                Err(OnixosWorkerVmError::InvalidTailscaleAddress {
                    address: bad_addr.to_string(),
                })
            );
        }
    }

    #[test]
    fn validation_rejects_nix_and_path_and_resource_violations() {
        let mut bad_schema = valid_spec();
        bad_schema.schema = "kiln.onixos-worker-vm.v0".to_string();
        assert_eq!(
            bad_schema.validate(),
            Err(OnixosWorkerVmError::InvalidSchema {
                expected: ONIXOS_WORKER_VM_SCHEMA,
                actual: "kiln.onixos-worker-vm.v0".to_string(),
            })
        );

        let mut bad_host = valid_spec();
        bad_host.hostname = "-bad host".to_string();
        assert_eq!(
            bad_host.validate(),
            Err(OnixosWorkerVmError::InvalidHostname {
                hostname: "-bad host".to_string(),
            })
        );

        let mut nix_req = valid_spec();
        nix_req.nix_required = true;
        assert_eq!(
            nix_req.validate(),
            Err(OnixosWorkerVmError::NixRequiredForbidden)
        );

        let mut nix_kernel = valid_spec();
        nix_kernel.kernel_path = "/nix/store/abc-linux/bzImage".to_string();
        assert_eq!(
            nix_kernel.validate(),
            Err(OnixosWorkerVmError::NixStorePathRejected {
                field: "kernel_path",
                path: "/nix/store/abc-linux/bzImage".to_string(),
            })
        );

        let mut nix_initrd = valid_spec();
        nix_initrd.initrd_path = "/var/lib/nix/store/initrd.img".to_string();
        assert_eq!(
            nix_initrd.validate(),
            Err(OnixosWorkerVmError::NixStorePathRejected {
                field: "initrd_path",
                path: "/var/lib/nix/store/initrd.img".to_string(),
            })
        );

        let mut traversal = valid_spec();
        traversal.mantle_store_image = "/var/lib/kiln/../etc/passwd".to_string();
        assert_eq!(
            traversal.validate(),
            Err(OnixosWorkerVmError::PathTraversalRejected {
                field: "mantle_store_image",
                path: "/var/lib/kiln/../etc/passwd".to_string(),
            })
        );

        let mut relative_peers = valid_spec();
        relative_peers.cas_peers_file = "etc/kiln/peers.json".to_string();
        assert_eq!(
            relative_peers.validate(),
            Err(OnixosWorkerVmError::InvalidPath {
                field: "cas_peers_file",
                path: "etc/kiln/peers.json".to_string(),
            })
        );

        let mut zero_epoch = valid_spec();
        zero_epoch.claim_fence_epoch = 0;
        assert_eq!(
            zero_epoch.validate(),
            Err(OnixosWorkerVmError::NonPositiveClaimFenceEpoch)
        );

        let mut zero_vcpus = valid_spec();
        zero_vcpus.vcpus = 0;
        assert_eq!(
            zero_vcpus.validate(),
            Err(OnixosWorkerVmError::InvalidVcpus {
                vcpus: 0,
                min: MIN_VCPUS,
                max: MAX_VCPUS,
            })
        );

        let mut too_many_vcpus = valid_spec();
        too_many_vcpus.vcpus = 65;
        assert_eq!(
            too_many_vcpus.validate(),
            Err(OnixosWorkerVmError::InvalidVcpus {
                vcpus: 65,
                min: MIN_VCPUS,
                max: MAX_VCPUS,
            })
        );

        let mut low_mem = valid_spec();
        low_mem.memory_mib = 255;
        assert_eq!(
            low_mem.validate(),
            Err(OnixosWorkerVmError::InsufficientMemoryMib {
                memory_mib: 255,
                min: MIN_MEMORY_MIB,
            })
        );
    }

    #[test]
    fn boot_audit_covers_every_verdict_variant() {
        let spec = valid_spec();
        let ready = evaluate_boot_audit(&spec, &healthy_audit());
        assert_eq!(ready, OnixosWorkerBootVerdict::Ready);
        assert!(ready.is_ready());

        let mut nix_present = healthy_audit();
        nix_present.nix_daemon_absent = false;
        let nix_verdict = evaluate_boot_audit(&spec, &nix_present);
        assert_eq!(
            nix_verdict,
            OnixosWorkerBootVerdict::NixContaminationDetected
        );
        assert!(!nix_verdict.is_ready());

        let mut unmounted = healthy_audit();
        unmounted.mantle_store_mounted = false;
        let unmounted_verdict = evaluate_boot_audit(&spec, &unmounted);
        assert_eq!(
            unmounted_verdict,
            OnixosWorkerBootVerdict::MantleStoreUnmounted
        );
        assert!(!unmounted_verdict.is_ready());

        let mut degraded = healthy_audit();
        degraded.rust_cache_socket_ready = false;
        degraded.herdr_active = false;
        degraded.branchfs_fuse_ready = false;
        degraded.failed_services = vec!["systemd-networkd".to_string(), "herdr".to_string()];
        let service_verdict = evaluate_boot_audit(&spec, &degraded);
        assert_eq!(
            service_verdict,
            OnixosWorkerBootVerdict::ServiceNotReady(vec![
                "mantle-rust-cache".to_string(),
                "herdr".to_string(),
                "kiln-branchfs-fuse".to_string(),
                "systemd-networkd".to_string(),
            ])
        );
        assert!(!service_verdict.is_ready());

        let mut invalid_spec = valid_spec();
        invalid_spec.nix_required = true;
        let invalid_verdict = evaluate_boot_audit(&invalid_spec, &healthy_audit());
        assert!(matches!(
            invalid_verdict,
            OnixosWorkerBootVerdict::InvalidSpec(_)
        ));
        assert!(!invalid_verdict.is_ready());
    }

    #[test]
    fn spec_plan_audit_and_verdict_json_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        let spec = valid_spec();
        let spec_json = serde_json::to_string(&spec)?;
        let spec_back: OnixosWorkerVmSpec = serde_json::from_str(&spec_json)?;
        assert_eq!(spec, spec_back);

        let plan = spec.plan()?;
        let plan_json = serde_json::to_string(&plan)?;
        let plan_back: OnixosWorkerVmPlan = serde_json::from_str(&plan_json)?;
        assert_eq!(plan, plan_back);

        let audit = healthy_audit();
        let audit_json = serde_json::to_string(&audit)?;
        let audit_back: OnixosWorkerBootAudit = serde_json::from_str(&audit_json)?;
        assert_eq!(audit, audit_back);

        let verdict = evaluate_boot_audit(&spec, &audit);
        let verdict_json = serde_json::to_string(&verdict)?;
        let verdict_back: OnixosWorkerBootVerdict = serde_json::from_str(&verdict_json)?;
        assert_eq!(verdict, verdict_back);
        Ok(())
    }
}
