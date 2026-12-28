use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use ed25519_dalek::SigningKey;
use onix_fleet_wire_core::IrohFleetConfig;
use onix_fleet_wire_core::hex::{encode_hex_lower, is_canonical_blake3_hex};

use super::preflight::is_non_zero_blake3_hex;

use super::*;
use onix_fleet_wire_core::parse_fleet_manifest_json;

const REAL_5_HOST_MANIFEST_JSON: &str = r#"{
  "schema": "onix.iroh-fleet.v1",
  "host": "britton-mac-pro",
  "transport_underlay": "direct-lan-iroh",
  "tailscale_required": false,
  "lan_subnet": "192.168.1.0/24",
  "alpns": [
    {
      "alpn": "/onix/vault/1",
      "udp_port": 8444,
      "service": "aspen-vault",
      "description": "Aspen Vault Authority QUIC transport"
    }
  ],
  "peers": [
    {
      "host": "britton-desktop",
      "lan_ipv4": "192.168.1.252",
      "kiln_endpoint_id": "2c851f6e3350a8a3d5279d9043795793a67d6919528971110b97fb6529a1e165",
      "mantle_endpoint_id": "2c851f6e3350a8a3d5279d9043795793a67d6919528971110b97fb6529a1e165",
      "role": "voter+workstation",
      "raft_voter": true,
      "verify_kvm": true,
      "store_blobs_port": 9426,
      "vault_alpn": "/onix/vault/1"
    },
    {
      "host": "aspen1",
      "lan_ipv4": "192.168.1.239",
      "kiln_endpoint_id": "71f0f5c4176f7862849059958170948511621652130754980333115551535584",
      "mantle_endpoint_id": "71f0f5c4176f7862849059958170948511621652130754980333115551535584",
      "role": "voter+hub",
      "raft_voter": true,
      "verify_kvm": true,
      "store_blobs_port": 9426,
      "vault_alpn": "/onix/vault/1"
    },
    {
      "host": "aspen3",
      "lan_ipv4": "192.168.1.132",
      "kiln_endpoint_id": "3e0e5afd9d07a21907ebe6e5701727c8258943026ada068d30295916186cf85b",
      "mantle_endpoint_id": "0841dd9524010c7c6a97e997ae2e7c54f56e19d963a4696343c1ab7dc68caf71",
      "role": "voter+builder",
      "raft_voter": true,
      "verify_kvm": true,
      "store_blobs_port": 9426,
      "vault_alpn": "/onix/vault/1"
    },
    {
      "host": "aspen2",
      "lan_ipv4": "192.168.1.130",
      "kiln_endpoint_id": "7599556b6d604900f95517cc868add59230f6abbf2751ade715664cebb5212fa",
      "mantle_endpoint_id": "666610da54a2a0872d81ba91dc213a8b1a2e62b3ef4deb924dfbb8d3fce73d17",
      "role": "onixos+builder",
      "raft_voter": false,
      "verify_kvm": true,
      "store_blobs_port": 9426,
      "vault_alpn": "/onix/vault/1"
    },
    {
      "host": "britton-mac-pro",
      "lan_ipv4": "192.168.1.52",
      "kiln_endpoint_id": "9d8990824c42f3bd230c210d04ecb348d9b8895ee119623a99a84cda0d90c846",
      "mantle_endpoint_id": "3045fa126eced690307e2d86013c8af9315784fb3e7e6d1d0ff9c4cae898ad47",
      "role": "onixos+builder",
      "raft_voter": false,
      "verify_kvm": false,
      "store_blobs_port": 9426,
      "vault_alpn": "/onix/vault/1"
    }
  ]
}"#;

fn write_file(root: &Path, rel: &str, content: &str) -> Result<(), String> {
    let full = root.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&full, content).map_err(|e| e.to_string())
}

fn create_symlink(target: &str, link_path: &Path) -> Result<(), String> {
    if let Some(parent) = link_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let status = std::process::Command::new("ln")
        .args(["-s", target])
        .arg(link_path)
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("ln -s {target} failed for {}", link_path.display()));
    }
    Ok(())
}

fn create_dev_null_mask(root: &Path, unit_name: &str) -> Result<(), String> {
    create_symlink(
        "/dev/null",
        &root.join("etc/systemd/system").join(unit_name),
    )
}

fn build_healthy_mac_pro_generation(root: &Path) -> Result<(), String> {
    write_file(
        root,
        "etc/fstab",
        "/dev/disk/by-uuid/1111-2222 / ext4 defaults 0 1\n\
             /dev/disk/by-uuid/ABCD-1234 /boot vfat defaults,umask=0077 0 2\n",
    )?;
    write_file(
        root,
        "etc/systemd/system/apple-silicon-vendorfw.service",
        "[Unit]\n\
             Description=Extract Apple Silicon vendor firmware\n\
             DefaultDependencies=no\n\
             RequiresMountsFor=/boot\n\
             After=local-fs.target systemd-udevd.service systemd-udev-trigger.service\n\
             Before=sysinit.target network-pre.target\n\
             \n\
             [Service]\n\
             Type=oneshot\n\
             ExecStart=/nix/store/0000-nu/bin/nu /etc/apple-silicon-vendorfw/extract.nu\n",
    )?;
    write_file(
        root,
        "etc/systemd/system/onixos-converged.service",
        "[Unit]\n\
             Description=OnixOS zero-SSH convergence daemon\n\
             After=network-online.target local-fs.target\n\
             \n\
             [Service]\n\
             ExecStart=/nix/store/0000-kiln/bin/kiln iroh-converge daemon --fleet /etc/kiln/iroh-fleet.json --authority-keys-file /etc/kiln/authority-keys.json\n",
    )?;
    write_file(
        root,
        "etc/ssh/sshd_config",
        "HostKey /etc/ssh/ssh_host_ed25519_key\nPasswordAuthentication no\n",
    )?;
    write_file(root, "artifacts.plan", "")?;
    write_file(
        root,
        "etc/onix/boot-bless-policy.json",
        r#"{
  "schema": "onix.boot-bless-policy.v1",
  "host": "britton-mac-pro",
  "watchdog": {
    "runtime_watchdog_sec": "60s",
    "reboot_watchdog_sec": "2min",
    "kexec_watchdog_sec": "2min"
  }
}"#,
    )?;
    create_dev_null_mask(root, "nix-gc.service")?;
    create_dev_null_mask(root, "nix-gc.timer")?;
    Ok(())
}

fn valid_key_hex(seed: u8) -> String {
    let key = SigningKey::from_bytes(&[seed; 32]);
    encode_hex_lower(&key.verifying_key().to_bytes())
}

fn trusted_set_for(key: &SigningKey) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    let _ = set.insert(encode_hex_lower(&key.verifying_key().to_bytes()));
    set
}

fn sample_5_host_manifest() -> Result<IrohFleetConfig, String> {
    let json = REAL_5_HOST_MANIFEST_JSON
        .replace(
            "2c851f6e3350a8a3d5279d9043795793a67d6919528971110b97fb6529a1e165",
            &valid_key_hex(1),
        )
        .replace(
            "71f0f5c4176f7862849059958170948511621652130754980333115551535584",
            &valid_key_hex(2),
        )
        .replace(
            "3e0e5afd9d07a21907ebe6e5701727c8258943026ada068d30295916186cf85b",
            &valid_key_hex(3),
        )
        .replace(
            "0841dd9524010c7c6a97e997ae2e7c54f56e19d963a4696343c1ab7dc68caf71",
            &valid_key_hex(13),
        )
        .replace(
            "7599556b6d604900f95517cc868add59230f6abbf2751ade715664cebb5212fa",
            &valid_key_hex(4),
        )
        .replace(
            "666610da54a2a0872d81ba91dc213a8b1a2e62b3ef4deb924dfbb8d3fce73d17",
            &valid_key_hex(14),
        )
        .replace(
            "9d8990824c42f3bd230c210d04ecb348d9b8895ee119623a99a84cda0d90c846",
            &valid_key_hex(5),
        )
        .replace(
            "3045fa126eced690307e2d86013c8af9315784fb3e7e6d1d0ff9c4cae898ad47",
            &valid_key_hex(15),
        );
    parse_fleet_manifest_json(&json).map_err(|e| e.to_string())
}

#[test]
fn systemd_escape_handles_mount_and_device_paths() {
    assert_eq!(systemd_escape_mount_path("/"), "-.mount");
    assert_eq!(systemd_escape_mount_path("/boot"), "boot.mount");
    assert_eq!(systemd_escape_mount_path("/boot/efi/"), "boot-efi.mount");
    assert_eq!(
        systemd_escape_mount_path("/var/lib/aspen-vault"),
        "var-lib-aspen\\x2dvault.mount"
    );
    assert_eq!(
        systemd_escape_device_path("/dev/disk/by-uuid/ABCD-1234"),
        "dev-disk-by\\x2duuid-ABCD\\x2d1234.device"
    );
    assert_eq!(
        systemd_escape_device_path("/dev/disk/by-partuuid/0011-2233"),
        "dev-disk-by\\x2dpartuuid-0011\\x2d2233.device"
    );
}

#[test]
fn catches_real_mac_pro_apple_silicon_vendorfw_udevd_boot_deadlock() -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    write_file(
        tmp.path(),
        "etc/fstab",
        "/dev/disk/by-uuid/ABCD-1234 /boot vfat defaults,umask=0077 0 2\n",
    )?;
    write_file(
        tmp.path(),
        "etc/systemd/system/apple-silicon-vendorfw.service",
        "[Unit]\n\
             Description=Broken early-boot vendorfw ordering\n\
             DefaultDependencies=no\n\
             Before=systemd-udevd.service\n\
             RequiresMountsFor=/boot\n\
             \n\
             [Service]\n\
             Type=oneshot\n\
             ExecStart=/nix/store/0000-nu/bin/nu /etc/apple-silicon-vendorfw/extract.nu\n",
    )?;

    let report = verify_systemd_unit_dag(tmp.path());
    assert!(!report.passed, "expected cycle deadlock to fail DAG check");
    assert_eq!(report.cycles.len(), 1);
    let Some(cycle) = report.cycles.first() else {
        return Err("expected one detected cycle".to_owned());
    };
    assert_eq!(
        cycle.units,
        vec![
            "apple-silicon-vendorfw.service".to_owned(),
            "systemd-udevd.service".to_owned(),
            "dev-disk-by\\x2duuid-ABCD\\x2d1234.device".to_owned(),
            "boot.mount".to_owned(),
            "apple-silicon-vendorfw.service".to_owned(),
        ]
    );
    assert_eq!(cycle.edges.len(), 4);
    assert!(is_canonical_blake3_hex(&report.proof_digest_blake3));
    Ok(())
}

#[test]
fn catches_partuuid_and_dropin_induced_udevd_deadlock() -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    write_file(
        tmp.path(),
        "etc/fstab",
        "PARTUUID=9988-7766 /boot vfat defaults 0 2\n",
    )?;
    write_file(
        tmp.path(),
        "etc/systemd/system/early-fw.service",
        "[Unit]\n\
             DefaultDependencies=no\n\
             RequiresMountsFor=/boot/vendorfw\n",
    )?;
    write_file(
        tmp.path(),
        "etc/systemd/system/early-fw.service.d/10-deadlock.conf",
        "[Unit]\n\
             Before=systemd-udevd.service\n",
    )?;

    let report = verify_systemd_unit_dag(tmp.path());
    assert!(!report.passed);
    assert_eq!(report.cycles.len(), 1);
    let Some(cycle) = report.cycles.first() else {
        return Err("expected cycle from PARTUUID + drop-in".to_owned());
    };
    assert!(cycle.units.contains(&"early-fw.service".to_owned()));
    assert!(cycle.units.contains(&"boot.mount".to_owned()));
    assert!(
        cycle
            .units
            .contains(&"dev-disk-by\\x2dpartuuid-9988\\x2d7766.device".to_owned())
    );
    assert!(cycle.units.contains(&"systemd-udevd.service".to_owned()));
    Ok(())
}

#[test]
fn catches_cycles_across_alias_symlinks_install_alias_and_template_units() -> Result<(), String> {
    // 1. Symlink alias: `b-alias.service -> b.service` with `a -> b-alias` and `b -> a`.
    let tmp1 = tempfile::tempdir().map_err(|e| e.to_string())?;
    write_file(
        tmp1.path(),
        "etc/systemd/system/a.service",
        "[Unit]\nBefore=b-alias.service\n",
    )?;
    write_file(
        tmp1.path(),
        "etc/systemd/system/b.service",
        "[Unit]\nBefore=a.service\n",
    )?;
    create_symlink(
        "b.service",
        &tmp1.path().join("etc/systemd/system/b-alias.service"),
    )?;
    let r1 = verify_systemd_unit_dag(tmp1.path());
    assert!(
        !r1.passed,
        "expected symlink alias cycle to be caught: {r1:?}"
    );
    assert_eq!(r1.cycles.len(), 1);

    // 2. `[Install] Alias=` directive unifying `c-alias.service` with `c.service`.
    let tmp2 = tempfile::tempdir().map_err(|e| e.to_string())?;
    write_file(
        tmp2.path(),
        "etc/systemd/system/c.service",
        "[Unit]\nBefore=d.service\n[Install]\nAlias=c-alias.service\n",
    )?;
    write_file(
        tmp2.path(),
        "etc/systemd/system/d.service",
        "[Unit]\nBefore=c-alias.service\n",
    )?;
    let r2 = verify_systemd_unit_dag(tmp2.path());
    assert!(
        !r2.passed,
        "expected [Install] Alias= cycle to be caught: {r2:?}"
    );
    assert_eq!(r2.cycles.len(), 1);

    // 3. Template unit `vendorfw@.service` instantiated as `vendorfw@boot.service` via symlink.
    let tmp3 = tempfile::tempdir().map_err(|e| e.to_string())?;
    write_file(
        tmp3.path(),
        "etc/fstab",
        "/dev/disk/by-uuid/ABCD-1234 /boot vfat defaults 0 2\n",
    )?;
    write_file(
        tmp3.path(),
        "etc/systemd/system/vendorfw@.service",
        "[Unit]\nDefaultDependencies=no\nBefore=systemd-udevd.service\nRequiresMountsFor=/%i\n",
    )?;
    create_symlink(
        "vendorfw@.service",
        &tmp3.path().join("etc/systemd/system/vendorfw@boot.service"),
    )?;
    let r3 = verify_systemd_unit_dag(tmp3.path());
    assert!(
        !r3.passed,
        "expected template instance cycle to be caught: {r3:?}"
    );
    assert_eq!(r3.cycles.len(), 1);
    let Some(cycle) = r3.cycles.first() else {
        return Err("missing template cycle".to_owned());
    };
    assert!(cycle.units.contains(&"vendorfw@boot.service".to_owned()));
    assert!(cycle.units.contains(&"boot.mount".to_owned()));
    assert!(cycle.units.contains(&"systemd-udevd.service".to_owned()));
    Ok(())
}

#[test]
fn dropin_reset_clears_broken_before_edge_and_passes() -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    write_file(
        tmp.path(),
        "etc/fstab",
        "/dev/disk/by-uuid/ABCD-1234 /boot vfat defaults 0 2\n",
    )?;
    write_file(
        tmp.path(),
        "etc/systemd/system/apple-silicon-vendorfw.service",
        "[Unit]\n\
             DefaultDependencies=no\n\
             Before=systemd-udevd.service\n\
             RequiresMountsFor=/boot\n",
    )?;
    write_file(
        tmp.path(),
        "etc/systemd/system/apple-silicon-vendorfw.service.d/99-fix.conf",
        "[Unit]\n\
             Before=\n\
             After=local-fs.target systemd-udevd.service\n\
             Before=sysinit.target\n",
    )?;

    let report = verify_systemd_unit_dag(tmp.path());
    assert!(
        report.passed,
        "expected reset drop-in to break cycle: {report:?}"
    );
    assert!(report.cycles.is_empty());
    Ok(())
}

#[test]
fn healthy_generation_requires_trusted_signature_and_binds_content_against_symlink_replay()
-> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let gen_a = tmp.path().join("gen-a");
    build_healthy_mac_pro_generation(&gen_a)?;

    let report = verify_generation_preflight_with_options(
        &gen_a,
        &PreflightOptions {
            host_override: None,
            epoch: 7,
            qemu_gate_receipt_digest: Some(
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
            ),
        },
    );
    assert!(
        report.passed,
        "expected healthy generation to pass: {report:?}"
    );
    assert_eq!(report.host, "britton-mac-pro");
    assert!(is_non_zero_blake3_hex(
        &report.proof_bundle.generation_content_blake3
    ));

    let trusted_key = SigningKey::from_bytes(&[42u8; 32]);
    let trusted_signers = trusted_set_for(&trusted_key);
    let untrusted_key = SigningKey::from_bytes(&[77u8; 32]);

    // Unsigned bundle MUST fail closed under authenticated verify_promotion_proof_bundle.
    assert!(matches!(
        verify_promotion_proof_bundle(&report.proof_bundle, &trusted_signers),
        Err(AspenBridgeError::SignatureVerificationFailed { .. })
    ));
    // Integrity-only helper explicitly accepts unsigned well-formed passing bundle.
    verify_promotion_proof_bundle_integrity_only(&report.proof_bundle)
        .map_err(|e| e.to_string())?;

    // Self-signed bundle with an UNTRUSTED key MUST fail closed.
    let self_signed = sign_promotion_proof_bundle(&report.proof_bundle, &untrusted_key)
        .map_err(|e| e.to_string())?;
    assert!(matches!(
        verify_promotion_proof_bundle(&self_signed, &trusted_signers),
        Err(AspenBridgeError::UntrustedSigner { .. })
    ));

    // Signed by trusted authority passes AND matches live generation content.
    let signed = sign_promotion_proof_bundle(&report.proof_bundle, &trusted_key)
        .map_err(|e| e.to_string())?;
    verify_promotion_proof_bundle_against_generation(&signed, &gen_a, &trusted_signers)
        .map_err(|e| e.to_string())?;

    // Explicit Aspen WorldPromotion wire adapter produces `blake3:` prefixed fields.
    let aspen_wire = signed
        .to_aspen_world_promotion_wire(&trusted_signers, 6, 1)
        .map_err(|e| e.to_string())?;
    assert_eq!(aspen_wire.target_host, "britton-mac-pro");
    assert_eq!(aspen_wire.expected_current_epoch, 6);
    assert_eq!(aspen_wire.target_epoch, 7);
    assert!(
        aspen_wire
            .candidate_generation_digest
            .starts_with("blake3:")
    );
    assert_eq!(
        aspen_wire.qemu_gate_receipt.gates_passed_mask,
        ASPEN_QEMU_ALL_11_GATES_MASK
    );

    // Mutating a unit in the directory (or swapping a symlink target) breaks content binding!
    let gen_b = tmp.path().join("gen-b");
    build_healthy_mac_pro_generation(&gen_b)?;
    write_file(
        &gen_b,
        "etc/systemd/system/extra.service",
        "[Unit]\nDescription=Mutated generation\n",
    )?;
    assert!(matches!(
        verify_promotion_proof_bundle_against_generation(&signed, &gen_b, &trusted_signers),
        Err(AspenBridgeError::GenerationContentMismatch { .. })
    ));

    // Tampering with epoch must fail closed on bundle_blake3.
    let mut tampered = signed;
    tampered.epoch = 8;
    assert!(matches!(
        verify_promotion_proof_bundle(&tampered, &trusted_signers),
        Err(AspenBridgeError::ProofDigestMismatch { .. })
    ));
    Ok(())
}

#[test]
fn preflight_catches_empty_artifacts_plan_with_openssh_hostkey_trap() -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    build_healthy_mac_pro_generation(tmp.path())?;
    write_file(
        tmp.path(),
        "etc/ssh/sshd_config",
        "HostKey /run/artifacts/openssh/ssh_host_ed25519_key\n",
    )?;
    write_file(tmp.path(), "artifacts.plan", "\n")?;

    let report = verify_generation_preflight(tmp.path());
    assert!(!report.passed);
    let sshd_check = report
        .checks
        .iter()
        .find(|c| c.check_id == "sshd_host_keys")
        .ok_or_else(|| "missing sshd_host_keys check".to_owned())?;
    assert!(!sshd_check.passed);
    assert!(
        sshd_check
            .detail
            .contains("/run/artifacts/openssh/ssh_host_ed25519_key")
    );
    assert!(matches!(
        verify_promotion_proof_bundle_integrity_only(&report.proof_bundle),
        Err(AspenBridgeError::ProofVerificationFailed { .. })
    ));

    // Declaring the openssh artifact in artifacts.plan resolves the failure.
    write_file(
        tmp.path(),
        "artifacts.plan",
        "openssh/ssh_host_ed25519_key 1 /run/artifacts/openssh/ssh_host_ed25519_key root root 0400\n",
    )?;
    let fixed = verify_generation_preflight(tmp.path());
    assert!(
        fixed.passed,
        "expected declared openssh artifact to pass: {fixed:?}"
    );
    Ok(())
}

#[test]
fn preflight_catches_missing_onixos_converged_authority_key_trap() -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    build_healthy_mac_pro_generation(tmp.path())?;
    write_file(
        tmp.path(),
        "etc/systemd/system/onixos-converged.service",
        "[Unit]\n\
             Description=Converged missing authority key\n\
             After=local-fs.target\n\
             \n\
             [Service]\n\
             ExecStart=/nix/store/0000-kiln/bin/kiln iroh-converge daemon --fleet /etc/kiln/iroh-fleet.json\n",
    )?;

    let report = verify_generation_preflight(tmp.path());
    assert!(!report.passed);
    let converged_check = report
        .checks
        .iter()
        .find(|c| c.check_id == "onixos_converged_authority")
        .ok_or_else(|| "missing onixos_converged_authority check".to_owned())?;
    assert!(!converged_check.passed);
    assert!(converged_check.detail.contains("--authority-key"));
    Ok(())
}

#[test]
fn preflight_catches_unmasked_nix_gc_and_wrong_watchdog_values() -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    build_healthy_mac_pro_generation(tmp.path())?;
    fs::remove_file(tmp.path().join("etc/systemd/system/nix-gc.timer"))
        .map_err(|e| e.to_string())?;
    write_file(
        tmp.path(),
        "etc/onix/boot-bless-policy.json",
        r#"{
  "schema": "onix.boot-bless-policy.v1",
  "host": "britton-mac-pro",
  "watchdog": {
    "runtime_watchdog_sec": "30s",
    "reboot_watchdog_sec": "2min",
    "kexec_watchdog_sec": "5min"
  }
}"#,
    )?;

    let report = verify_generation_preflight(tmp.path());
    assert!(!report.passed);
    let gc_check = report
        .checks
        .iter()
        .find(|c| c.check_id == "nix_gc_masked")
        .ok_or_else(|| "missing nix_gc_masked check".to_owned())?;
    assert!(!gc_check.passed);
    let wd_check = report
        .checks
        .iter()
        .find(|c| c.check_id == "boot_bless_watchdog")
        .ok_or_else(|| "missing boot_bless_watchdog check".to_owned())?;
    assert!(!wd_check.passed);
    assert!(wd_check.detail.contains("runtime_watchdog_sec"));
    assert!(wd_check.detail.contains("kexec_watchdog_sec"));
    Ok(())
}

#[test]
fn vault_failover_plan_orders_local_loopback_then_direct_lan_iroh_peers() -> Result<(), String> {
    let manifest = sample_5_host_manifest()?;
    let plan = VaultFailoverPlan::from_fleet_manifest(&manifest, "britton-mac-pro")
        .map_err(|e| e.to_string())?;
    assert_eq!(plan.local_host, "britton-mac-pro");
    assert_eq!(plan.vault_alpn, VAULT_ALPN);
    assert_eq!(plan.vault_iroh_port, 8444);
    assert_eq!(
        plan.quorum,
        VaultQuorumMode::OddRaftVoterQuorum {
            voters: 3,
            quorum_threshold: 2,
            total_replicas: 5,
        }
    );
    assert_eq!(plan.endpoints.len(), 5);

    let Some(first) = plan.endpoints.first() else {
        return Err("missing primary endpoint".to_owned());
    };
    assert_eq!(first.kind, VaultEndpointKind::LocalHttpLoopback);
    assert_eq!(first.uri, LOCAL_VAULT_HTTP_ENDPOINT);

    let remote_hosts: Vec<&str> = plan
        .endpoints
        .iter()
        .skip(1)
        .map(|ep| ep.host.as_str())
        .collect();
    assert_eq!(
        remote_hosts,
        vec!["aspen1", "aspen3", "britton-desktop", "aspen2"]
    );
    for ep in plan.endpoints.iter().skip(1) {
        assert_eq!(ep.kind, VaultEndpointKind::DirectLanIrohVault);
        assert!(ep.uri.starts_with("iroh://"));
        assert!(ep.uri.ends_with(":8444"));
        assert!(ep.uri.contains("@192.168.1."));
    }

    let epoch = FleetWorldEpoch::genesis();
    let deltas = plan
        .build_world_delta_requests(&epoch)
        .map_err(|e| e.to_string())?;
    assert_eq!(deltas.len(), 4);
    for req in &deltas {
        assert_eq!(req.schema, FLEET_WORLD_DELTA_REQUEST_SCHEMA);
        assert_eq!(req.requester_host, "britton-mac-pro");
        assert_eq!(req.from_epoch, epoch);
        assert_eq!(req.target_namespaces.len(), 5);
        assert!(is_canonical_blake3_hex(&req.request_blake3));
    }
    Ok(())
}

#[test]
fn vault_failover_plan_rejects_cgnat_unspecified_and_ts_net_hostnames_across_all_endpoints()
-> Result<(), String> {
    let mut cgnat_manifest = sample_5_host_manifest()?;
    if let Some(peer) = cgnat_manifest.peers.first_mut() {
        peer.lan_ipv4 = Some("100.100.103.95".to_owned());
    }
    assert!(matches!(
        VaultFailoverPlan::from_fleet_manifest(&cgnat_manifest, "britton-mac-pro"),
        Err(AspenBridgeError::TailscaleCgnatDisallowed { .. })
    ));

    let mut unspec_manifest = sample_5_host_manifest()?;
    if let Some(peer) = unspec_manifest.peers.first_mut() {
        peer.lan_ipv4 = Some("0.0.0.0".to_owned());
    }
    assert!(matches!(
        VaultFailoverPlan::from_fleet_manifest(&unspec_manifest, "britton-mac-pro"),
        Err(AspenBridgeError::UnspecifiedIpDisallowed { .. })
    ));

    // Hostname (`*.ts.net`) in `endpoints["vault"]` must fail closed.
    let mut ts_hostname = sample_5_host_manifest()?;
    if let Some(peer) = ts_hostname.peers.first_mut() {
        let mut map = BTreeMap::new();
        let _ = map.insert(
            "vault".to_owned(),
            "https://aspen1.tailnet.ts.net:8443".to_owned(),
        );
        peer.endpoints = Some(map);
    }
    assert!(matches!(
        VaultFailoverPlan::from_fleet_manifest(&ts_hostname, "britton-mac-pro"),
        Err(AspenBridgeError::DisallowedEndpointHostname { .. })
    ));

    // CGNAT smuggled in a non-vault endpoint key (`endpoints["kiln_rpc"]`) must fail closed.
    let mut other_key_cgnat = sample_5_host_manifest()?;
    if let Some(peer) = other_key_cgnat.peers.first_mut() {
        let mut map = BTreeMap::new();
        let _ = map.insert(
            "kiln_rpc".to_owned(),
            format!("iroh://{}@100.100.103.95:9421", valid_key_hex(1)),
        );
        peer.endpoints = Some(map);
    }
    assert!(matches!(
        VaultFailoverPlan::from_fleet_manifest(&other_key_cgnat, "britton-mac-pro"),
        Err(AspenBridgeError::TailscaleCgnatDisallowed { .. })
    ));
    Ok(())
}

#[test]
fn vault_failover_plan_enforces_quorum_rules() -> Result<(), String> {
    let mut even_voters = sample_5_host_manifest()?;
    if let Some(peer) = even_voters.peers.get_mut(2) {
        peer.raft_voter = false;
    }
    assert!(matches!(
        VaultFailoverPlan::from_fleet_manifest(&even_voters, "britton-mac-pro"),
        Err(AspenBridgeError::InvalidVoterQuorum { voters: 2 })
    ));

    let mut replica_only = sample_5_host_manifest()?;
    for peer in &mut replica_only.peers {
        peer.raft_voter = false;
    }
    let plan = VaultFailoverPlan::from_fleet_manifest(&replica_only, "britton-mac-pro")
        .map_err(|e| e.to_string())?;
    assert_eq!(
        plan.quorum,
        VaultQuorumMode::LocalPlusPeerReplicas {
            total_replicas: 5,
            remote_peers: 4,
        }
    );

    replica_only.peers.retain(|p| p.host == "britton-mac-pro");
    assert!(matches!(
        VaultFailoverPlan::from_fleet_manifest(&replica_only, "britton-mac-pro"),
        Err(AspenBridgeError::InsufficientQuorum { .. })
    ));
    Ok(())
}

#[test]
fn catches_default_dependencies_sysinit_deadlock_self_loop_and_explicit_mount_cycle()
-> Result<(), String> {
    let tmp1 = tempfile::tempdir().map_err(|e| e.to_string())?;
    write_file(
        tmp1.path(),
        "etc/systemd/system/early-missing-nodefaults.service",
        "[Unit]\nBefore=sysinit.target\n",
    )?;
    let r1 = verify_systemd_unit_dag(tmp1.path());
    assert!(!r1.passed);
    assert_eq!(r1.cycles.len(), 1);

    let tmp2 = tempfile::tempdir().map_err(|e| e.to_string())?;
    write_file(
        tmp2.path(),
        "etc/systemd/system/selfloop.service",
        "[Unit]\nAfter=selfloop.service\n",
    )?;
    write_file(
        tmp2.path(),
        "etc/systemd/system/alpha.service",
        "[Unit]\nAfter=beta.service\n",
    )?;
    write_file(
        tmp2.path(),
        "etc/systemd/system/beta.service",
        "[Unit]\nAfter=alpha.service\n",
    )?;
    let r2 = verify_systemd_unit_dag(tmp2.path());
    assert!(!r2.passed);
    assert_eq!(r2.cycles.len(), 2);

    let tmp3 = tempfile::tempdir().map_err(|e| e.to_string())?;
    write_file(
        tmp3.path(),
        "etc/systemd/system/boot.mount",
        "[Mount]\nWhat=/dev/disk/by-uuid/DEAD-BEEF\nWhere=/boot\nType=vfat\n",
    )?;
    write_file(
        tmp3.path(),
        "etc/systemd/system/vendorfw.service",
        "[Unit]\nDefaultDependencies=no\nBefore=systemd-udevd.service\nRequiresMountsFor=/boot\n",
    )?;
    let r3 = verify_systemd_unit_dag(tmp3.path());
    assert!(!r3.passed);
    assert_eq!(r3.cycles.len(), 1);
    Ok(())
}

#[test]
fn ed25519_strict_verification_rejects_weak_keys_tamper_and_partial_signatures()
-> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    build_healthy_mac_pro_generation(tmp.path())?;
    let report = verify_generation_preflight(tmp.path());
    assert!(report.passed);

    let key = SigningKey::from_bytes(&[99u8; 32]);
    let trusted = trusted_set_for(&key);
    let signed =
        sign_promotion_proof_bundle(&report.proof_bundle, &key).map_err(|e| e.to_string())?;
    verify_promotion_proof_bundle(&signed, &trusted).map_err(|e| e.to_string())?;

    // Weak / identity point Ed25519 key (0x01 followed by 31 zero bytes) must fail closed.
    let mut weak_set = BTreeSet::new();
    let _ = weak_set
        .insert("0100000000000000000000000000000000000000000000000000000000000000".to_owned());
    assert!(matches!(
        verify_promotion_proof_bundle(&signed, &weak_set),
        Err(AspenBridgeError::WeakSigningKey { .. })
    ));

    // Empty trusted signer set fails closed.
    assert!(matches!(
        verify_promotion_proof_bundle(&signed, &BTreeSet::new()),
        Err(AspenBridgeError::NoTrustedSigners)
    ));

    // Flip a nibble in signature_ed25519.
    let mut bad_sig = signed.clone();
    if let Some(sig) = bad_sig.signature_ed25519.as_mut() {
        let flipped = if sig.starts_with('0') { '1' } else { '0' };
        sig.replace_range(0..1, &flipped.to_string());
    }
    assert!(matches!(
        verify_promotion_proof_bundle(&bad_sig, &trusted),
        Err(AspenBridgeError::SignatureVerificationFailed { .. })
    ));

    // Partial signature (public key without signature).
    let mut partial = signed;
    partial.signature_ed25519 = None;
    assert!(matches!(
        verify_promotion_proof_bundle(&partial, &trusted),
        Err(AspenBridgeError::SignatureVerificationFailed { .. })
    ));
    Ok(())
}
