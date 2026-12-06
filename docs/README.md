# Kiln documentation

Start with the [README](../README.md) for overview and quick start. Architectural invariants and crate boundaries are enforced mechanically by `cargo test --locked -p kiln-conformance`.

## Maintained operator runbooks

- [Operator guide](operator.md)
  - [Deploy & upgrade](operator/deploy-and-upgrade.md)
  - [CI & providers](operator/ci-and-providers.md)
  - [Recovery & qualification](operator/recovery-and-qualification.md)
- [Implementation runbook](implementation-runbook.md)
- [Observation dashboard](observation-dashboard.md)
- [Hosting and recovery](hosting-and-recovery.md)
- [iMessage receiver feasibility](imessage-receiver-feasibility.md)
- [`console-port-inventory.json`](console-port-inventory.json) (checked by `tests/console-inventory.test.mjs`)

## Project files

- [Contributing](../CONTRIBUTING.md) · [Security](../SECURITY.md) · [Licenses](../LICENSES.md) · [Changelog](../CHANGELOG.md) · [Code of conduct](../CODE_OF_CONDUCT.md) · [Agent notes](../AGENTS.md)
