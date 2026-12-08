#[test]
fn usage_groups_every_command_and_flag() {
    for section in [
        "Web Server:",
        "Local CI & Runbooks:",
        "Inventory & Campaigns:",
        "Verification & Diagnostics:",
    ] {
        assert!(super::USAGE.contains(section), "missing section {section}");
    }
    assert!(super::USAGE.contains("kiln-web-service check --config DIR/kiln.json"));
    assert!(super::USAGE.contains("kiln-web-service serve --config DIR/kiln.json"));
    assert!(super::USAGE.contains("kiln-web-service check --profile DIR/service.json"));
    assert!(super::USAGE.contains("kiln-web-service serve --profile DIR/service.json"));
    for command in [
        "serve",
        "check",
        "proxy-auth",
        "extend-projects",
        "feed-token",
        "ci",
        "reviewed-request",
        "job",
        "heartbeat",
        "automation-migrate",
        "worker-daemon",
        "worker-target",
        "inventory",
        "inventory-collect",
        "campaign-projection",
        "drive-implementation-campaign",
        "continue-implementation-campaign",
        "wake-implementation-campaign",
        "verify-implementation",
        "implementation-verification-graph",
    ] {
        assert!(super::USAGE.contains(command), "missing command {command}");
    }
    for flag in [
        "--config",
        "--profile",
        "--access",
        "--automation",
        "--cobs",
        "--sources",
        "--reviews",
        "--cache",
        "--workers",
        "--confirm",
        "--max-jobs",
        "--publish-shadow-repo",
        "--work",
        "--code-review",
        "--fleet",
        "--runbooks",
        "--runbooks-dir",
        "--inventory",
        "--implementation-work",
        "--campaign-controls",
        "--dispatch-recovery",
        "--native-runtime-evidence",
        "--execution-artifacts",
        "--delivery-observations",
        "--artifact-previews",
        "--preview-observations",
        "--repository-root",
        "--lattice-authoring",
        "--lattice-drafts",
        "--cairn-authoring",
    ] {
        assert!(super::USAGE.contains(flag), "missing flag {flag}");
    }
}
