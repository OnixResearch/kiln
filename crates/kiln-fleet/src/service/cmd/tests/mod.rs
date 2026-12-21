//! Unit tests for the command-line parsers and entry points.

mod alpha;
mod beta;
mod delta;
mod epsilon;
mod gamma;
mod guard;
mod mantle_plan;
mod rollout_plan;

pub(super) fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn usage_documents_all_new_subcommands() {
    for subcommand in [
        "id-token",
        "tokens",
        "token-create",
        "token-revoke",
        "approvals",
        "approve",
        "remediate-plan",
        "remediate-apply",
        "config-reload",
        "scale-plan",
        "scale-apply",
        "placement-plan",
        "mantle-plan",
        "speculative-plan",
        "canary-plan",
        "check-config",
        "forget-machine",
        "report-status",
        "mneme-compile-guards",
        "mneme-record-incident",
        "--mneme-guards",
        "--skip-path-existence",
        "--legacy-sync",
        "--no-wal",
        "hosts.toml",
        "KILN_FLEET_TOKEN",
    ] {
        assert!(
            super::USAGE.contains(subcommand),
            "USAGE missing {subcommand}"
        );
    }
}
