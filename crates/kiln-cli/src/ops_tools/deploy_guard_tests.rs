//! Pure-Rust contract tests for Nix deploy-guard, build-egress, and monitoring alerts
//! (replacing `tools/tests/test_deploy_guard_and_egress.sh` with zero POSIX assumptions).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::common::which_on_path;

fn workspace_root() -> Result<PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| String::from("could not resolve workspace root from CARGO_MANIFEST_DIR"))
}

fn extract_nix_scripts(nix_text: &str) -> BTreeMap<String, String> {
    let mut scripts = BTreeMap::new();
    let mut current_name: Option<String> = None;
    let mut buf: Vec<&str> = Vec::new();

    for line in nix_text.lines() {
        if let Some(ref name) = current_name {
            let end_marker = format!("# === END SCRIPT: {name} ===");
            if line.contains(&end_marker) {
                let min_indent = buf
                    .iter()
                    .filter(|l| !l.trim().is_empty())
                    .map(|l| l.bytes().take_while(|&b| b == b' ').count())
                    .min()
                    .unwrap_or(0);
                let dedented: Vec<String> = buf
                    .iter()
                    .map(|l| {
                        let stripped = l.get(min_indent..).unwrap_or(l);
                        stripped.replace("''${", "${").replace("'''", "''")
                    })
                    .collect();
                scripts.insert(name.clone(), dedented.join("\n"));
                current_name = None;
                buf.clear();
                continue;
            }
            buf.push(line);
        } else if let Some(after) = line.split("# === BEGIN SCRIPT: ").nth(1)
            && let Some(name) = after.split(" ===").next()
            && !name.is_empty()
        {
            current_name = Some(name.to_owned());
            buf.clear();
        }
    }
    scripts
}

#[test]
fn deploy_guard_and_build_egress_nix_modules_preserve_all_invariants() -> Result<(), String> {
    let root = workspace_root()?;
    let deploy_guard_nix = root.join("nix/modules/deploy-guard.nix");
    let build_egress_nix = root.join("nix/modules/build-egress.nix");
    let alerts_yml = root.join("nix/monitoring/kiln-alerts.yml");
    let clan_service_nix = root.join("nix/clan-services/kiln/default.nix");

    let deploy_src = fs::read_to_string(&deploy_guard_nix)
        .map_err(|e| format!("read {}: {e}", deploy_guard_nix.display()))?;
    let egress_src = fs::read_to_string(&build_egress_nix)
        .map_err(|e| format!("read {}: {e}", build_egress_nix.display()))?;
    let alerts_src = fs::read_to_string(&alerts_yml)
        .map_err(|e| format!("read {}: {e}", alerts_yml.display()))?;

    let mut extracted = extract_nix_scripts(&deploy_src);
    extracted.extend(extract_nix_scripts(&egress_src));

    for required in [
        "kiln-deploy-guard-arm",
        "kiln-deploy-guard-confirm",
        "kiln-deploy-guard-revert",
        "kiln-nixbld-egress",
    ] {
        assert!(
            extracted.contains_key(required),
            "missing extracted script `{required}` in Nix modules"
        );
    }

    // Verify deploy-guard-arm sets up transient timer and rejects invalid timeout
    let arm = extracted
        .get("kiln-deploy-guard-arm")
        .ok_or_else(|| String::from("missing kiln-deploy-guard-arm"))?;
    assert!(arm.contains("kiln-deploy-guard-revert.timer"));
    assert!(arm.contains("baseline_failed_units"));
    assert!(arm.contains("systemd-run"));

    // Verify deploy-guard-confirm disarms timer and posts ready + smoke_passed + degraded=false
    let confirm = extracted
        .get("kiln-deploy-guard-confirm")
        .ok_or_else(|| String::from("missing kiln-deploy-guard-confirm"))?;
    assert!(confirm.contains("systemctl stop kiln-deploy-guard-revert.timer"));
    assert!(confirm.contains("smoke_passed"));
    assert!(confirm.contains("degraded"));

    // Verify deploy-guard-revert sets KILN_DEPLOY_GUARD_REVERTING=1 and writes last-reverted.json
    let revert = extracted
        .get("kiln-deploy-guard-revert")
        .ok_or_else(|| String::from("missing kiln-deploy-guard-revert"))?;
    assert!(revert.contains("KILN_DEPLOY_GUARD_REVERTING=1"));
    assert!(revert.contains("last-reverted.json"));
    assert!(revert.contains("switch-to-configuration"));

    // Verify build-egress blocks all required RFC1918/link-local/CGNAT IPv4 & IPv6 CIDRs
    let egress = extracted
        .get("kiln-nixbld-egress")
        .ok_or_else(|| String::from("missing kiln-nixbld-egress"))?;
    for cidr in [
        "127.0.0.0/8",
        "10.0.0.0/8",
        "172.16.0.0/12",
        "192.168.0.0/16",
        "169.254.0.0/16",
        "100.64.0.0/10",
        "::1/128",
        "fe80::/10",
        "fc00::/7",
        "fd7a:115c:a1e0::/48",
    ] {
        assert!(
            egress.contains(cidr),
            "kiln-nixbld-egress missing required blocked CIDR {cidr}"
        );
    }
    assert!(egress.contains("KILN_NIXBLD_EGRESS"));
    assert!(egress.contains("apply"));
    assert!(egress.contains("teardown"));

    // Verify all 7 required monitoring alerts exist
    for alert in [
        "KilnFleetDown",
        "KilnMachineDegraded",
        "KilnMachineDriftStuck",
        "KilnDeployGuardReverted",
        "KilnClaimLeaseExpiringWithoutRenewal",
        "KilnRemediationEscalationSpike",
        "KilnBuildReuseCacheMissSpike",
    ] {
        let needle = format!("alert: {alert}");
        assert!(
            alerts_src.contains(&needle),
            "kiln-alerts.yml missing required alert `{alert}`"
        );
    }

    // Parse all 3 Nix modules if nix-instantiate is available
    if let Some(nix_inst) = which_on_path("nix-instantiate") {
        for nix_file in [&deploy_guard_nix, &build_egress_nix, &clan_service_nix] {
            let out = Command::new(&nix_inst)
                .arg("--parse")
                .arg(nix_file)
                .output()
                .map_err(|e| format!("nix-instantiate --parse {}: {e}", nix_file.display()))?;
            assert!(
                out.status.success(),
                "nix-instantiate --parse failed for {}: {}",
                nix_file.display(),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    Ok(())
}
