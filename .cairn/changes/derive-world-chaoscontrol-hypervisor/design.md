# Design: Wave 10 Kiln Orchestration for ChaosControl Hypervisor Continuum

## DAG & Cross-Repo Topology

`derive-world-chaoscontrol-hypervisor` in `OnixResearch/kiln` converges five prior Derive-the-World pillars:

- **`derive-world-campaign-frontier-fod` (Wave 3)**: Extends frontier campaign exploration with helical/mutant-`M` schedules and `CampaignSummaryV1`.
- **`derive-world-lattice-wasm-memo` (Wave 4)**: Cross-verifies Lattice WASM Operation Packs via `chaoscontrol-wasm-differential` against native KVM schedules.
- **`derive-world-mantle-hyperstore` (Wave 7)**: Pairs Mantle's build-time `perturb-check` with ChaosControl's runtime `repeatability_gate` + `probe_drift`, and stores chunked VM overlay snapshots in Mantle's FastCDC/Bao CAS for VM-level early cutoff.
- **`derive-world-kiln-autonomous-factory` (Wave 8)**: Feeds `kiln.failure-trace.v1` from 3-node OnixOS fleet cohort rebases directly into Kiln's merge train and DST replay gates.
- **`derive-world-aspen-silicon-to-world` (Wave 9)**: Verifies Aspen/Molten cluster state transitions, `spacewasm-molten-abi-bundle`, and GRUB trial-boot recovery inside deterministic KVM cohorts prior to physical rollout.

## Wave 10 Lattice Workflow Architecture (9 Nodes)

`workflows/derive-world-wave10-chaoscontrol-hypervisor.ncl` validates all 4 hypervisor arms in parallel:

1. **Arm 1 — Static-PVH Sandboxes & Chunked Overlay VM Trees**: `chaoscontrol-vmm`, `chaoscontrol-snapshot-descriptor`, `chaoscontrol-replay`, `chaoscontrol-evidence` (host-DMA dirty bitmaps, chunked overlay descriptors, early cutoff, deterministic COM1 PVH execution).
2. **Arm 2 — Runtime Determinism & Probe-Drift Gate**: `chaoscontrol-explore`, `chaoscontrol-guest-determinism-probe`, `chaoscontrol-sim-core` — emits `REPEATABILITY_GATE=PASS|FAIL`, routed through a native Lattice `Condition` node (`contains:REPEATABILITY_GATE=PASS` vs `ne:REPEATABILITY_GATE=PASS`).
3. **Arm 3 — Differential WASM vs. Native KVM Equivalence**: `chaoscontrol-wasm-differential`, `chaoscontrol-wasm-exploration-core`, `chaoscontrol-protocol`.
4. **Arm 4 — 3-Node OnixOS Fleet Cohort & Adversarial Shell-Attack Campaigns**: `chaoscontrol-fault`, `chaoscontrol-property-suite`, `chaoscontrol-vm-cohort-adapter`, `chaoscontrol-replay-evidence-core` (6 canonical SDK assertions, cached setup snapshots, `kiln.failure-trace.v1`, `CampaignSummaryV1`, mutant-`M`/`fsync`-lie/helical campaigns, strict `REQUIRED_VCPUS = 1` boundary).

All 4 arms converge into a native `Merge(collect)` barrier, seal `WAVE10_VERDICT.txt`, and exit through `S.make_verdict_condition` (`WAVE10_VERDICT`).

## Master Orchestrator Extension (25 Nodes, Waves 0..10)

`workflows/derive-world-master.ncl` adds:
- Audit of `brittonr/chaoscontrol/.cairn/changes/derive-world-chaoscontrol-hypervisor` alongside the 23 prior Cairn changes (total **24 Cairn changes across 7 repos**).
- Node 21: `subworkflow` `derive-world-wave10-chaoscontrol-hypervisor`
- Node 22: `condition` `WAVE10_VERDICT`
- Node 23: `merge(collect)` across `dag_audit` + `wave0..wave10`
- Node 24: Master seal emitting `DERIVE_WORLD_VERDICT=PASS`, `waves=11/11`, `cairn_changes=17_kiln+2_mantle+1_lattice+1_cairn+1_vein+1_aspen+1_chaoscontrol`.
