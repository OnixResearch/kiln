# Qualify Distributed Nix Realization Specification Delta

## Purpose

Mic92/nixbot scales across architectures by pairing one local Nix daemon store with transparent Nix remote builders and binary caches. Kiln must qualify distributed Nix realization across `x86_64-linux`, `aarch64-linux`, and Darwin without conflating Fleet admission budgets with Nix's internal remote-builder scheduling or relying on shared writable filesystems.

## ADDED Requirements

### Requirement: Logical store endpoint and separated cache read/write trust

r[kiln.ci.realize.store_boundary] Each build profile MUST target one authorized logical store endpoint using daemon closure transfer and MUST separate binary cache read trust from signing/upload authority.

#### Scenario: Read-only build profile cannot sign or upload to binary cache

r[kiln.ci.realize.store_boundary.scenario]
- GIVEN a build profile without signing authority
- WHEN a realization completes
- THEN outputs are verified locally and cache publication is rejected before any external upload

### Requirement: Fail-closed multi-architecture realization

r[kiln.ci.realize.multiarch] Required `x86_64-linux`, `aarch64-linux`, and Darwin derivations MUST either realize/substitute with verified outputs or fail closed when required capacity is unavailable.

#### Scenario: Unavailable required architecture never silently skips

r[kiln.ci.realize.multiarch.scenario]
- GIVEN a required `aarch64-linux` attribute when no `aarch64-linux` builder is available
- WHEN realization is attempted
- THEN the row records an explicit failure/unavailable terminal state and the candidate gate does not turn green
