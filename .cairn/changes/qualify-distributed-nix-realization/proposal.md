## Why

Mic92/nixbot scales across architectures by pairing one local Nix daemon store with transparent Nix remote builders and binary caches. Kiln must qualify distributed Nix realization across `x86_64-linux`, `aarch64-linux`, and Darwin without conflating Fleet admission budgets with Nix's internal remote-builder scheduling or relying on shared writable filesystems.

## What Changes

- Bind each build profile to one authorized logical Nix store endpoint in `kiln-adapter-nix`, using daemon closure transfer and trusted substituters rather than shared writable filesystems.
- Keep `kiln-fleet` responsible for fair tenant/capacity admission budgets while delegating transitive derivation realization and remote builder selection to the Nix daemon.
- Separate binary cache read trust (substituter verification) from cache signing/upload authority.
- Qualify cold remote builds and warm cache substitutions on `x86_64-linux`, `aarch64-linux`, and declared Darwin targets, failing closed when required architecture capacity is unavailable.

## Impact

Crates: `crates/kiln-core`, `crates/kiln-adapter-nix`, `crates/kiln-fleet`. Preserves core/adapter boundary; adds multi-arch realization conformance tests.
