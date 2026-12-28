//! Aspen World Plane bridge for Kiln:
//!
//! 1. Static systemd unit DAG deadlock verifier (`verify_systemd_unit_dag`):
//!    parses `/etc/systemd/system/*.{service,mount,target,socket}` plus
//!    `*.d/*.conf` drop-ins, unit aliases (`Alias=` and differently-named
//!    symlinks), template units (`foo@.service` instantiated for `foo@<inst>.service`),
//!    `/dev/null` masks, and `/etc/fstab` `/dev/disk/by-*` device edges, then runs
//!    deterministic iterative Tarjan SCC + Kahn topological cycle detection.
//! 2. Generation preflight verifier (`verify_generation_preflight`):
//!    validates `sshd_config` `HostKey` declarations against `artifacts.plan`,
//!    `onixos-converged.service` `--authority-key` / `--authority-keys-file`,
//!    `nix-gc.service` / `nix-gc.timer` `/dev/null` masking, and
//!    `etc/onix/boot-bless-policy.json` watchdog durations (`60s`/`2min`/`2min`),
//!    binding a deterministic content digest (`generation_content_blake3`) of all
//!    parsed generation inputs into a BLAKE3-addressed, Ed25519-signable
//!    [`FleetPromotionProofBundle`] with an explicit adapter
//!    ([`AspenWorldPromotionWireBundle`]) for Aspen's `molten-fleet-world` wire format.
//! 3. 5-node direct-LAN Iroh Vault failover planner (`VaultFailoverPlan`) and
//!    canonical `FleetWorldEpoch` delta request generator rejecting Tailscale
//!    CGNAT (`100.64.0.0/10`), unspecified (`0.0.0.0`), and DNS hostnames
//!    (e.g. `*.ts.net`) across all peer addresses and named endpoints fail-closed.

mod error;
mod preflight;
mod promotion_proof;
mod systemd_dag;
mod systemd_loader;
mod systemd_parse;
#[cfg(test)]
mod tests;
mod vault_failover;

pub use error::AspenBridgeError;
pub use preflight::{
    AspenQemuGateReceiptWire, AspenWorldPromotionWireBundle, FleetPromotionProofBundle,
    GenerationPreflightReport, PreflightCheckResult, PreflightOptions,
    compute_generation_content_blake3, verify_generation_preflight,
    verify_generation_preflight_with_options,
};
pub use promotion_proof::{
    compute_promotion_proof_bundle_blake3, load_and_verify_promotion_proof_bundle,
    load_and_verify_promotion_proof_bundle_integrity_only, load_ed25519_signing_key_file,
    parse_strict_ed25519_public_key_hex, sign_promotion_proof_bundle,
    verify_promotion_proof_bundle, verify_promotion_proof_bundle_against_generation,
    verify_promotion_proof_bundle_integrity_only,
};
pub use systemd_dag::verify_systemd_unit_dag;
pub use systemd_parse::{
    SystemdCycle, SystemdDagEdge, SystemdDagReport, systemd_escape_device_path,
    systemd_escape_mount_path,
};
pub use vault_failover::{
    FleetWorldDeltaRequest, FleetWorldEpoch, VaultEndpointKind, VaultFailoverEndpoint,
    VaultFailoverPlan, VaultQuorumMode, validate_direct_lan_ipv4,
};

/// Canonical schema version for [`SystemdDagReport`].
pub const SYSTEMD_DAG_REPORT_SCHEMA: &str = "kiln.systemd-dag-report.v1";
/// Domain separation tag for systemd DAG BLAKE3 proof digests.
pub const SYSTEMD_DAG_PROOF_DOMAIN: &str = "kiln.systemd-dag-proof.v1";
/// Domain separation tag for canonical generation input content digests.
pub const GENERATION_CONTENT_DIGEST_DOMAIN: &str = "kiln.generation-content.v1";
/// Canonical schema version for [`GenerationPreflightReport`].
pub const GENERATION_PREFLIGHT_REPORT_SCHEMA: &str = "kiln.generation-preflight-report.v1";
/// Domain separation tag for generation config preflight BLAKE3 proof digests.
pub const GENERATION_PREFLIGHT_PROOF_DOMAIN: &str = "kiln.config-preflight-proof.v1";
/// Canonical schema version for Kiln's [`FleetPromotionProofBundle`].
pub const FLEET_PROMOTION_PROOF_BUNDLE_SCHEMA: &str = "kiln.fleet-promotion-proof-bundle.v1";
/// Domain separation tag for [`FleetPromotionProofBundle`] integrity digests and Ed25519 signatures.
pub const FLEET_PROMOTION_PROOF_DOMAIN: &str = "kiln.world-promotion.proof-bundle.v1";
/// Canonical schema version for [`VaultFailoverPlan`].
pub const VAULT_FAILOVER_PLAN_SCHEMA: &str = "kiln.aspen-vault-failover-plan.v1";
/// Domain separation tag for [`VaultFailoverPlan`] digests.
pub const VAULT_FAILOVER_PLAN_DOMAIN: &str = "kiln.aspen-vault-failover-plan.v1";
/// Canonical schema version for [`FleetWorldDeltaRequest`].
pub const FLEET_WORLD_DELTA_REQUEST_SCHEMA: &str = "aspen.fleet-world-delta-request.v1";
/// Domain separation tag for [`FleetWorldDeltaRequest`] digests.
pub const FLEET_WORLD_DELTA_REQUEST_DOMAIN: &str = "aspen.fleet-world-delta-request.v1";
/// Expected schema inside `etc/onix/boot-bless-policy.json`.
pub const BOOT_BLESS_POLICY_SCHEMA: &str = "onix.boot-bless-policy.v1";
/// Canonical Iroh ALPN for Aspen Vault peer replication and failover.
pub const VAULT_ALPN: &str = "/onix/vault/1";
/// Default UDP port for Aspen Vault Iroh `/onix/vault/1` transport.
pub const DEFAULT_VAULT_IROH_PORT: u16 = 8444;
/// Primary local loopback HTTP endpoint for the host-local Aspen Vault replica.
pub const LOCAL_VAULT_HTTP_ENDPOINT: &str = "http://127.0.0.1:8443";
/// Required `RuntimeWatchdogSec` value in `boot-bless-policy.json`.
pub const EXPECTED_RUNTIME_WATCHDOG_SEC: &str = "60s";
/// Required `RebootWatchdogSec` value in `boot-bless-policy.json`.
pub const EXPECTED_REBOOT_WATCHDOG_SEC: &str = "2min";
/// Required `KExecWatchdogSec` value in `boot-bless-policy.json`.
pub const EXPECTED_KEXEC_WATCHDOG_SEC: &str = "2min";
/// Bitmask requiring all 11 QEMU verification gates (`Gates 1..=11`) in Aspen's `WorldPromotion`.
pub const ASPEN_QEMU_ALL_11_GATES_MASK: u16 = 0x07FF;
/// All-zero genesis `WorldHead` BLAKE3 digest for initial epoch-0 sync requests.
pub const GENESIS_WORLD_HEAD_BLAKE3: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";
/// Canonical Aspen fleet Prolly-Tree namespace prefixes requested on delta sync.
pub const CANONICAL_FLEET_NAMESPACES: [&str; 5] = [
    "fleet/hosts/",
    "fleet/claims/",
    "fleet/vault/catalog-root",
    "fleet/peers/",
    "fleet/cas-roots/",
];

/// Maximum number of systemd unit or drop-in files read per generation.
pub const MAX_SYSTEMD_UNIT_FILES: u64 = 4096;
/// Maximum byte length of a single systemd unit or drop-in file (1 MiB).
pub const MAX_SYSTEMD_UNIT_BYTES: u64 = 1024 * 1024;
/// Maximum byte length of config files (`fstab`, `sshd_config`, `artifacts.plan`, JSON).
pub const MAX_CONFIG_FILE_BYTES: u64 = 256 * 1024;
/// Maximum byte length of a serialized [`FleetPromotionProofBundle`] JSON file.
pub const MAX_PROOF_BUNDLE_BYTES: u64 = 256 * 1024;
/// Maximum byte length of a raw/hex Ed25519 signing seed file.
pub const MAX_SIGNING_KEY_FILE_BYTES: u64 = 256;

pub(super) const MAX_SYSTEMD_UNIT_FILES_USIZE: usize = 4096;
pub(super) const MAX_HOST_NAME_BYTES: usize = 128;
pub(super) const MAX_ALIAS_HOPS: usize = 16;
