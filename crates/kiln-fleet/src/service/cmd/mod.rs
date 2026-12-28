//! Command line. Exit 0 with JSON on stdout; 1 for refusals, conflicts and
//! HTTP errors with JSON on stderr; 2 for usage errors.

mod actions;
mod args;
pub(crate) mod decode;
mod dispatch;
mod guard;

/// Parse a `.cairn/claim-units.ncl` source document into a core manifest.
pub(crate) fn parse_claim_unit_manifest(source: &str) -> kiln_fleet_core::ClaimUnitManifest {
    let parsed = self::guard::units::parse_nickel_manifest(source);
    kiln_fleet_core::ClaimUnitManifest {
        schema_version: kiln_fleet_core::CLAIM_UNIT_SCHEMA_VERSION,
        units: parsed.units,
        generated: parsed.generated,
        shared_append: parsed.shared_append,
    }
}
mod host;
pub mod install_shift_left_hooks;
mod live;
pub mod mneme_guards;
pub mod pre_commit_vein_gate;
mod swarm;
mod transport;

#[cfg(test)]
mod tests;

pub const EXIT_OK: i32 = 0;
pub const EXIT_REFUSED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;

pub const USAGE: &str = "usage:
  kiln-fleet run --config FILE [--console-url URL] [--unified | --legacy-sync] [--no-wal] [--cluster-node-id ID --cluster-listen HOST:PORT --cluster-peer ID=HOST:PORT... --cluster-key-file FILE [--cluster-peer-api ID=URL]... [--cluster-state-dir PATH] [--cluster-bootstrap] [--cluster-tick-ms MS] [--cluster-preferred-leader ID]]
  kiln-fleet check-config --config FILE [--inventory FILE] [--enrollment FILE] [--skip-path-existence]
  kiln-fleet render-verification-profile --repository OWNER/REPO
  kiln-fleet mcp [--server URL] [--tool NAME]
  kiln-fleet acp [--server URL] [--mode fleet-ops|cairn-dag|swarm|read-only] [--require-permission]
  kiln-fleet claim [--scope '<target> <path>']... [--file PATH]... [--files CSV] [--repo OWNER/REPO] [--from-diff] [--from-cairn CHANGE] [--pin UNIT]... [--force-whole] [--reason TEXT] [--wait-secs 1..300] --tool T --session S --purpose TEXT [--lease-minutes N]
  kiln-fleet guard FILE [--session S] [--tool T] [--repo OWNER/REPO] [--purpose TEXT] [--server URL]
  kiln-fleet touched [--session S] [--claim ID] [--fence N] [--repo OWNER/REPO] [--files CSV] [--pin UNIT]... [--debounce-secs N] [--server URL]
  kiln-fleet hold --scope '<target> <path>' --tool T --session S --purpose TEXT [--lease-minutes N] [--server URL] -- <command> [args...]
  kiln-fleet renew --claim ID --fence N [--lease-minutes N]
  kiln-fleet renew-session --session S [--tool T] [--lease-minutes N] [--server URL]
  kiln-fleet release --claim ID --fence N [--note TEXT] [--server URL]
  kiln-fleet release --session S [--tool T] [--note TEXT] [--server URL]
  kiln-fleet claims | work | attempts | decisions | snapshot | drift | budgets | finalizers | reconcile-plan | tokens | approvals
  kiln-fleet id-token --audience AUD --repo OWNER/REPO --rev REV --branch BRANCH --candidate ID [--format oidc_jwt|ucan] [--ttl SECS] [--actor NAME] [--fence N] [--attempt ID] [--pr] [--cap WITH=CAN]... [--server URL]
  kiln-fleet token-create --label LABEL --owner OWNER [--role admin|repo_writer|pr_author|read_only] [--repo PATTERN]... [--ttl-secs SECS] [--server URL]
  kiln-fleet token-revoke TOKEN_ID [--server URL]
  kiln-fleet approve APPROVAL_ID --candidate ID [--reject] [--reason TEXT] [--repo OWNER/REPO] [--pr NUM] [--rev REV] [--author NAME] [--association ASSOC] [--server URL]
  kiln-fleet remediate-plan --repo OWNER/REPO --branch BRANCH --rev REV --candidate ID --summary TEXT [--attr NIX_ATTR] [--drv DRV_PATH] [--host HOST --failed-check NAME] [--gate NAME] [--log-tail TEXT] [--server URL]
  kiln-fleet remediate-apply --repo OWNER/REPO --branch BRANCH --rev REV --candidate ID --summary TEXT [--attr NIX_ATTR] [--drv DRV_PATH] [--host HOST --failed-check NAME] [--gate NAME] [--log-tail TEXT] [--server URL]
  kiln-fleet config-reload [--from-disk] [--slot MACHINE=MAX_SLOTS]... [--autonomous-reconcile true|false] [--auto-remediate true|false] [--autonomous-rollout true|false] [--autonomous-rollout-checkout PATH] [--speculative-admission-mode dry_run_plan_only|admit_to_fleet_work] [--tick-ms MS] [--audience AUD]... [--server URL]
  kiln-fleet scale-plan [--local] --pool ID --provider micro_vm_pool|cloud_api|bare_metal_wake|slurm|dry_run --min N --max N --queue N --active N --idle N [--draining N] [--pressure 0..1000] [--target-queue N] [--max-step N] [--up-cooldown-ms MS] [--down-cooldown-ms MS] [--unit-cost-cents N] [--budget-cents N] [--last-scale-ms MS] [--now-ms MS] [--server URL]
  kiln-fleet scale-apply --pool ID --provider micro_vm_pool|cloud_api|bare_metal_wake|slurm|dry_run --min N --max N --queue N --active N --idle N [--draining N] [--pressure 0..1000] [--target-queue N] [--max-step N] [--up-cooldown-ms MS] [--down-cooldown-ms MS] [--unit-cost-cents N] [--budget-cents N] [--last-scale-ms MS] [--server URL]
  kiln-fleet placement-plan --local --input PATH
  kiln-fleet mantle-plan --local --input PATH
  kiln-fleet pre-commit-vein-gate [--repo PATH] [--diff-base REV] [--changed-files PATH...] [--vein-report PATH] [--octet-report PATH] [--kamacite-receipt PATH]... [--vein-bin PATH] [--fleet-index PATH] [--octet-bin PATH] [--octet-cache-dir PATH] [--mneme-guards PATH] [--emit-playbook PATH] [--ingest-mneme PATH] [--mneme-bin PATH] [--json]
  kiln-fleet mneme-compile-guards --store PLAYBOOK_JSON --out COMPILED_JSON [--no-promote-legacy] [--json]
  kiln-fleet mneme-record-incident --store PLAYBOOK_JSON (--from-chaoscontrol REPORT_JSON | --rule-id ID --pattern STR --rationale TEXT [--scope GLOB] [--replacement HINT] [--seed N] [--severity error|warning]) [--compile-out COMPILED_JSON] [--json]
  kiln-fleet install-shift-left-hooks [--repo PATH | --workspace-root DIR | --install-git-template [--template-dir DIR] [--set-global-config]] [--only-clean] [--fleet-index PATH] [--playbook-store PATH] [--vein-bin PATH] [--octet-bin PATH] [--octet-cache-dir PATH] [--kiln-bin PATH] [--dry-run] [--json]
  kiln-fleet speculative-plan (--local --input PATH | --live (--rev REV [--arch ARCHES] [--repo OWNER/REPO] [--change-id ID] | --input PATH) [--server URL])
  kiln-fleet canary-plan (--local | --live [--server URL]) --input PATH
  kiln-fleet report-watchdog-probe (--input PATH|-|--stdin) [--server URL]
  kiln-fleet watchdog-probes [--server URL]
  kiln-fleet rollout-status [--since-seq N] [--follow [--interval-ms MS] [--max-polls N] [--host HOST]... [--until-settled]] [--server URL]
  kiln-fleet status [--format json|waybar|tmux] [--server URL]
  kiln-fleet watch [--interval SECONDS] [--iterations N] [--server URL]
  kiln-fleet events [--since RV] [--wait-ms MS] [--server URL]
  kiln-fleet pause --machine HOST --reason TEXT [--force true|false] [--server URL]
  kiln-fleet resume --machine HOST [--force true|false] [--server URL]
  kiln-fleet machine drain <HOST> [--evacuate] [--dry-run] [--json] [--allow-pinned-stop] [--reason TEXT] [--input PATH] [--request-id ID] [--server URL]
  kiln-fleet machine resume <HOST> [--force] [--json] [--server URL]
  kiln-fleet forget-machine --machine HOST [--server URL]
  kiln-fleet report-status --machine HOST [--body-file PATH] [--server URL]
  kiln-fleet force-clear --attempt ID --key KEY --reason TEXT [--server URL]
  kiln-fleet handoff --attempt ID --fence N --commit SHA
  kiln-fleet answer --decision ID --text TEXT
  kiln-fleet cancel --attempt ID --reason TEXT
  kiln-fleet swarm list | status | create | spawn | member-state | post | read | verdict | watchdog | failover | graph ...
client commands take --server URL (default $KILN_FLEET_SERVER, git config kiln.url, or hosts.toml; Bearer token from $KILN_FLEET_TOKEN or hosts.toml)";

pub use dispatch::main_with;
pub use host::serve;
