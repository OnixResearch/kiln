# Kiln documentation

Start with the [README](../README.md) for the project overview and quick start.
Architectural invariants, adapter tiers, and crate boundaries are enforced
mechanically in `crates/kiln-conformance/` (`cargo test --locked -p kiln-conformance`).

## Operator runbooks & maintained guides

- [5-minute quickstart](quickstart.md): local clone, interactive console, and `kiln.json` setup.
- [Operator guide](operator.md): index of focused operator runbooks:
  - [Deploy & upgrade](operator/deploy-and-upgrade.md)
  - [CI & providers](operator/ci-and-providers.md)
  - [Recovery & qualification](operator/recovery-and-qualification.md)
- [Hosted CI](hosted-ci.md)
- [Implementation runbook](implementation-runbook.md)
- [Observation dashboard](observation-dashboard.md)
- [Fair admission](fair-admission.md)
- [Hosting and recovery](hosting-and-recovery.md)
- [Reference pins](reference-pins.md)
- [Cairn gate](cairn-gate.md)
- [Nix eval jobs adapter](nix-eval-jobs-adapter.md)
- [Radicle source contract](radicle-source-contract.md)
- [Console port inventory](console-port-inventory.md) and [`console-port-inventory.json`](console-port-inventory.json)

## Spec-referenced design notes

- [Tangled integration](tangled-integration.md)
- [Semantic merge orchestration](semantic-merge-orchestration.md)
- [Atlas view (planned)](atlas-view.md)
- [Plan review](plan-review.md)
- [iMessage receiver feasibility](imessage-receiver-feasibility.md)

## Project files

- [Contributing](../CONTRIBUTING.md)
- [Security policy](../SECURITY.md)
- [License map](../LICENSES.md)
- [Changelog](../CHANGELOG.md)
- [Code of conduct](../CODE_OF_CONDUCT.md)
- [Agent notes](../AGENTS.md)
