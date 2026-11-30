## Phase 1: Workspace Dependency & Feature-Gate Wiring

- [x] [serial] Bump `tokio` lock resolution to `>= 1.54.0` (`1.54.1`) and add `patchbay = "=0.8.0"` (Linux dev/feature dep in `kiln-sim`), `iroh-gossip = { version = "=0.103.0", features = ["net", "metrics"] }`, `iroh-smol-kv = { version = "=0.5.0", default-features = false }`, `rcan = "=0.4.1"`, and optional `hcloud = { version = "=0.27.0", default-features = false, features = ["rustls-tls"], optional = true }` to `Cargo.toml` / shell crates. r[kiln.n0.chaos_p2p.core_isolation]

## Phase 2: `patchbay` Linux Netns Tier (`kiln-sim`)

- [x] [parallel] Implement the Linux-gated `patchbay 0.8` netns/NAT/qdisc impairment test harness in `crates/kiln-sim` exercising real `iroh 1.5` hole-punching, relay fallback, and partition recovery without altering deterministic pure `SimWorld` invariants. r[kiln.n0.chaos_p2p.patchbay] r[kiln.n0.chaos_p2p.patchbay.fallback]

## Phase 3: Ephemeral P2P Presence (`kiln-adapter-swarm`) & `rcan` Delegation (`kiln-fleet`)

- [x] [parallel] Add bounded `iroh-gossip` + `iroh-smol-kv` ephemeral signed worker liveness/cache presence in `crates/kiln-adapter-swarm`, enforcing signature + TTL expiry and verifying zero mutation of SQLite authoritative fenced claims. r[kiln.n0.chaos_p2p.gossip_presence] r[kiln.n0.chaos_p2p.gossip_presence.no_fenced_authority]
- [x] [parallel] Add `rcan 0.4.1` short-lived Ed25519 capability delegation + strict attenuation/expiry checks in `crates/kiln-fleet/src/workload_identity.rs` with zeroized `[u8; 32]` key bridging between `ed25519-dalek` `2.2.0` and `3.0.0`. r[kiln.n0.chaos_p2p.rcan_delegation] r[kiln.n0.chaos_p2p.rcan_delegation.attenuation]

## Phase 4: Opt-In `hcloud` `ComputeProvisioner` (`kiln-fleet`) & Verification

- [x] [serial] Implement feature-gated `HetznerCloudProvisioner` (`hcloud-provisioner`) in `crates/kiln-fleet/src/autoscaler.rs` gated by `plan_compute_scale` and preserving `FailClosedProvisioner` when unconfigured. r[kiln.n0.chaos_p2p.hcloud_provisioner] r[kiln.n0.chaos_p2p.hcloud_provisioner.fail_closed]
- [x] [serial] Verify `cargo check -p onix-kiln-core --no-default-features` and run positive/negative tests across `kiln-sim`, `kiln-adapter-swarm`, and `kiln-fleet` (both default and `--features hcloud-provisioner`). r[kiln.n0.chaos_p2p.core_isolation]
