# Design: Wave 15 Zero-Trust P2P Builder Pool

## Cross-Repo Contract

- `OnixResearch/mantle`: `crunch-nix-gateway-core::build_hook` (wire framing, `builders-use-substitutes = true`, `ZeroTrustAdmissionPolicy`) + `crunch-remote-core::p2p_pool` (`place_p2p_build`, `SpeedBenchmark`, weekly half-life decay).
- `OnixResearch/kiln`: `kiln-adapter-iroh::nat_dialer` (relay-first NAT rendezvous, 2s liveness eviction, single-use 10-minute link codes) + `kiln-fleet-core::p2p_builder_pool` (`#![no_std]` lending caps, `EquivocationQuarantine`, credit ledger).
- `onixcomputer/onix-core`: `modules/p2p-builder-pool` Clan/NixOS service (`schema.ncl` + `default.nix`) wiring `nix.settings.build-hook`, `builders-use-substitutes = true`, `CPUQuota`, `MemoryMax`, and fail-closed `admissionMode` (`quorum` | `trusted-fleet` | `replay-verified`).
