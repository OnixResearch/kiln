//! Backend-neutral VMM capability and launch seam.
//!
//! This is deliberately a pure planning surface. Shells perform the returned
//! effects; the trait grants no isolation claim by itself.

use crate::admission::{HostBounds, MachinePolicy, admit_machine};
use crate::plan::{MAX_SOCKET_PATH_BYTES, admit_host_path, host_listener_path};
use crate::{AGENT_PORT, BOOT_ARGS, GUEST_CID};
use serde::Serialize;
use serde_json::{Value, json};

/// The only admissible guest-network capability.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkCapability {
    /// No guest network device, TAP, virtio-net or tunnel.
    NoDevice,
}

/// Host confinement facts a backend can expose to the observation gate.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct ConfinementKinds {
    pub seccomp: bool,
    pub landlock: bool,
    pub no_new_privs: bool,
    pub cap_eff: bool,
}

/// What a backend admits and what its receipts may claim.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Capabilities {
    pub network: NetworkCapability,
    pub snapshot: bool,
    pub arch: &'static [&'static str],
    pub confinement: ConfinementKinds,
    pub per_job: bool,
}

impl Capabilities {
    /// Whether this backend is reviewed on the given host architecture.
    pub fn admits_arch(&self, arch: &str) -> bool {
        self.arch.contains(&arch)
    }
}

/// Inputs that distinguish one VMM identity from another.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct IdentityInputs<'a> {
    pub kind: &'a str,
    pub blake3: &'a str,
    pub version: &'a str,
}

/// Pure backend seam. Implementations return plans, never perform I/O.
pub trait VmmBackend {
    fn kind(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;
    fn boot_args(&self) -> &'static str;
    fn listener_path(&self, vsock: &str) -> String;
    fn identity_inputs(
        &self,
        blake3: &'static str,
        version: &'static str,
    ) -> IdentityInputs<'static>;
}

/// The Firecracker reference backend.
#[derive(Clone, Copy, Debug, Default)]
pub struct Firecracker;

impl VmmBackend for Firecracker {
    fn kind(&self) -> &'static str {
        "firecracker"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            network: NetworkCapability::NoDevice,
            snapshot: true,
            arch: &["x86_64"],
            confinement: ConfinementKinds {
                seccomp: true,
                landlock: false,
                no_new_privs: true,
                cap_eff: true,
            },
            per_job: true,
        }
    }
    fn boot_args(&self) -> &'static str {
        BOOT_ARGS
    }
    fn listener_path(&self, vsock: &str) -> String {
        format!("{vsock}_{AGENT_PORT}")
    }
    fn identity_inputs(
        &self,
        blake3: &'static str,
        version: &'static str,
    ) -> IdentityInputs<'static> {
        IdentityInputs {
            kind: self.kind(),
            blake3,
            version,
        }
    }
}

/// Cloud Hypervisor planning surface used by the hosted shell. Capabilities here
/// declare reviewed planning facts only; they do not qualify a retained or
/// migratable session on a particular host.
#[derive(Clone, Copy, Debug, Default)]
pub struct CloudHypervisor;

impl VmmBackend for CloudHypervisor {
    fn kind(&self) -> &'static str {
        "cloud-hypervisor"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            network: NetworkCapability::NoDevice,
            snapshot: true,
            arch: &["x86_64"],
            confinement: ConfinementKinds {
                seccomp: true,
                landlock: true,
                no_new_privs: true,
                cap_eff: true,
            },
            per_job: true,
        }
    }
    fn boot_args(&self) -> &'static str {
        "console=ttyS0 reboot=k panic=-1 quiet rdinit=/init i8042.nokbd i8042.noaux 8250.nr_uarts=1 tsc=reliable"
    }
    fn listener_path(&self, vsock: &str) -> String {
        format!("{vsock}_{AGENT_PORT}")
    }
    fn identity_inputs(
        &self,
        blake3: &'static str,
        version: &'static str,
    ) -> IdentityInputs<'static> {
        IdentityInputs {
            kind: self.kind(),
            blake3,
            version,
        }
    }
}

/// Paths for one Cloud Hypervisor cold boot.
#[derive(Clone, Copy, Debug)]
pub struct ColdBootPaths<'a> {
    pub kernel: &'a str,
    pub initrd: &'a str,
    pub source_image: &'a str,
    pub vsock: &'a str,
}

/// Exact per-job Cloud Hypervisor argv. No `--net`, no API socket, and the
/// source disk is read-only. The caller supplies the reviewed binary path.
pub fn cloud_hypervisor_cold_boot(
    binary: &str,
    paths: &ColdBootPaths<'_>,
    policy: &MachinePolicy<'_>,
) -> Vec<String> {
    vec![
        binary.to_owned(),
        "--kernel".into(),
        paths.kernel.into(),
        "--initramfs".into(),
        paths.initrd.into(),
        "--cmdline".into(),
        CloudHypervisor.boot_args().into(),
        "--cpus".into(),
        format!("boot={}", policy.vcpus),
        "--memory".into(),
        format!("size={}M", policy.memory_mib),
        "--disk".into(),
        format!("path={},readonly=on,image_type=raw", paths.source_image),
        "--vsock".into(),
        format!("cid={GUEST_CID},socket={}", paths.vsock),
        "--serial".into(),
        "file=/dev/null".into(),
        "--console".into(),
        "off".into(),
        "--seccomp".into(),
        "true".into(),
    ]
}

/// One Cloud Hypervisor API request.
#[derive(Clone, Debug, PartialEq)]
pub struct ApiRequest {
    pub method: &'static str,
    pub path: &'static str,
    pub body: Value,
}

/// Pause and snapshot requests for a Cloud Hypervisor warm slot.
pub fn cloud_hypervisor_snapshot_requests(state: &str) -> Vec<ApiRequest> {
    vec![
        ApiRequest {
            method: "PUT",
            path: "/api/v1/vm.pause",
            body: Value::Null,
        },
        ApiRequest {
            method: "PUT",
            path: "/api/v1/vm.snapshot",
            body: json!({"destination_url": format!("file://{state}")}),
        },
    ]
}

/// Fail-closed preflight admission for Cloud Hypervisor cold-boot arguments.
///
/// Prevents comma option injection (e.g. `,readonly=off`), path traversal,
/// relative paths, control characters, and oversized Unix socket paths.
pub fn admit_cloud_hypervisor_cold_boot(
    binary: &str,
    paths: &ColdBootPaths<'_>,
) -> Result<(), String> {
    admit_host_path(binary, "cloud-hypervisor binary")?;
    admit_host_path(paths.kernel, "kernel")?;
    admit_host_path(paths.initrd, "initrd")?;
    admit_host_path(paths.source_image, "source_image")?;
    admit_host_path(paths.vsock, "vsock")?;
    if host_listener_path(paths.vsock).len() > MAX_SOCKET_PATH_BYTES {
        return Err("cloud-hypervisor vsock listener path exceeds Linux sun_path limit".into());
    }
    if paths.vsock == paths.source_image {
        return Err("cloud-hypervisor vsock path must not alias source_image".into());
    }
    Ok(())
}

/// Validated Cloud Hypervisor cold-boot argv enforcing bounded machine policy and
/// fail-closed host path admission before launching the VMM.
pub fn validated_cloud_hypervisor_cold_boot(
    binary: &str,
    paths: &ColdBootPaths<'_>,
    policy: &MachinePolicy<'_>,
    host: &HostBounds,
) -> Result<Vec<String>, String> {
    admit_machine(policy, host)?;
    admit_cloud_hypervisor_cold_boot(binary, paths)?;
    Ok(cloud_hypervisor_cold_boot(binary, paths, policy))
}

/// Validated Cloud Hypervisor restore argv rejecting comma option injection
/// (such as `,resume=true`), traversal, control chars, or oversized socket paths.
pub fn validated_cloud_hypervisor_restore(
    binary: &str,
    state: &str,
    api_socket: &str,
) -> Result<Vec<String>, String> {
    admit_host_path(binary, "cloud-hypervisor binary")?;
    admit_host_path(state, "snapshot state")?;
    admit_host_path(api_socket, "api_socket")?;
    if api_socket.len() > MAX_SOCKET_PATH_BYTES {
        return Err("cloud-hypervisor api_socket path exceeds Linux sun_path limit".into());
    }
    if state == api_socket {
        return Err("cloud-hypervisor api_socket must not alias snapshot state".into());
    }
    Ok(cloud_hypervisor_restore(binary, state, api_socket))
}

/// Exact per-job Cloud Hypervisor restore argv. Restores paused; the caller
/// resumes only after the confinement observation.
pub fn cloud_hypervisor_restore(binary: &str, state: &str, api_socket: &str) -> Vec<String> {
    vec![
        binary.to_owned(),
        "--restore".into(),
        format!("source_url=file://{state},resume=false"),
        "--api-socket".into(),
        format!("path={api_socket}"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_backends_declare_no_guest_network_and_shared_vsock() {
        for backend in [&Firecracker as &dyn VmmBackend, &CloudHypervisor] {
            assert_eq!(backend.capabilities().network, NetworkCapability::NoDevice);
            assert_eq!(backend.capabilities().arch, &["x86_64"]);
            assert_eq!(backend.listener_path("/tmp/v.sock"), "/tmp/v.sock_10240");
        }
        assert!(Firecracker.capabilities().snapshot);
        assert!(CloudHypervisor.capabilities().confinement.landlock);
        assert!(Firecracker.capabilities().admits_arch("x86_64"));
        assert!(!Firecracker.capabilities().admits_arch("riscv64"));
        let policy = MachinePolicy {
            vcpus: 1,
            memory_mib: 256,
            boot_timeout_ms: 5_000,
            source_image_mib: 16,
            warm_slots: None,
            guest_shell: "/bin/sh",
        };
        let argv = cloud_hypervisor_cold_boot(
            "/nix/store/ch/bin/cloud-hypervisor",
            &ColdBootPaths {
                kernel: "/nix/store/kernel",
                initrd: "/nix/store/initrd",
                source_image: "/run/ci/source.raw",
                vsock: "/run/ci/vsock.sock",
            },
            &policy,
        );
        assert!(
            argv.iter()
                .any(|arg| arg == "path=/run/ci/source.raw,readonly=on,image_type=raw")
        );
        assert!(!argv.iter().any(|arg| arg == "--net"));
    }

    #[test]
    fn validated_cloud_hypervisor_launch_and_restore_block_comma_injection_and_traversal() {
        let host = HostBounds {
            unit_memory_bytes: 512 * crate::MIB,
            unit_tasks: 16,
            maximum_concurrent: 2,
            maximum_timeout_ms: 60_000,
        };
        let policy = MachinePolicy {
            vcpus: 1,
            memory_mib: 256,
            boot_timeout_ms: 5_000,
            source_image_mib: 16,
            warm_slots: None,
            guest_shell: "/bin/sh",
        };
        let good = ColdBootPaths {
            kernel: "/nix/store/kernel",
            initrd: "/nix/store/initrd",
            source_image: "/run/ci/source.raw",
            vsock: "/run/ci/vsock.sock",
        };
        assert!(
            validated_cloud_hypervisor_cold_boot(
                "/nix/store/ch/bin/cloud-hypervisor",
                &good,
                &policy,
                &host,
            )
            .is_ok()
        );
        assert!(
            validated_cloud_hypervisor_restore(
                "/nix/store/ch/bin/cloud-hypervisor",
                "/run/pool/slot-0/state",
                "/run/pool/slot-0/api.sock",
            )
            .is_ok()
        );

        // Comma injection attempting to override `readonly=on` or `resume=false` must fail closed.
        let injected_disk = ColdBootPaths {
            source_image: "/run/ci/source.raw,readonly=off",
            ..good
        };
        assert!(
            validated_cloud_hypervisor_cold_boot(
                "/nix/store/ch/bin/cloud-hypervisor",
                &injected_disk,
                &policy,
                &host,
            )
            .is_err()
        );
        assert!(
            validated_cloud_hypervisor_restore(
                "/nix/store/ch/bin/cloud-hypervisor",
                "/run/pool/slot-0/state,resume=true",
                "/run/pool/slot-0/api.sock",
            )
            .is_err()
        );
        assert!(
            validated_cloud_hypervisor_restore(
                "/nix/store/ch/bin/cloud-hypervisor",
                "/run/pool/../escape",
                "/run/pool/slot-0/api.sock",
            )
            .is_err()
        );
        let long_sock = format!("/{}", "a".repeat(MAX_SOCKET_PATH_BYTES + 1));
        assert!(
            validated_cloud_hypervisor_restore(
                "/nix/store/ch/bin/cloud-hypervisor",
                "/run/pool/slot-0/state",
                &long_sock,
            )
            .is_err()
        );
    }
}
