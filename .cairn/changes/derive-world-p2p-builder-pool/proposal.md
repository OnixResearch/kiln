# Wave 15: Zero-Trust P2P Nix/Mantle Builder Pool (Potluck Adaptation)

## Why

Eliminate brittle static `ssh-ng://` remote builder entries across sleeping or NAT-bound hosts by adapting `fzakaria/potluck`'s Iroh `build-hook` + stateless credit/affinity scheduler + systemd cgroup lending caps, hardened by Mantle/Kiln zero-trust quorum admission and equivocation quarantine.

## What Changes

1. `kiln-adapter-iroh::nat_dialer`: relay-first `EndpointAddr` construction (stripping direct IPs for worker-first UDP hole punching), 2s active-liveness pooled connection eviction (`ResilientPeerDialer`), and single-use 10-minute BLAKE3 device enrollment link codes (`DeviceEnrollmentRegistry`).
2. `kiln-fleet-core::p2p_builder_pool`: `#![no_std]` systemd cgroup `LendingCapSpec` validation, `EquivocationQuarantine` (`VerifiedBitForBit` pair check), and fixed-point milli-credit ledger with weekly half-life decay.
3. `workflows/derive-world-wave15-p2p-builder-pool.ncl`: typed Lattice 9-node verification DAG spanning `mantle`, `kiln`, and `onix-core`.

## Impact

- **Repos**: `OnixResearch/kiln` (`kiln-adapter-iroh`, `kiln-fleet-core`, `kiln-cli`), `OnixResearch/mantle`, `OnixResearch/onix-core`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave15-p2p-builder-pool.ncl`.
