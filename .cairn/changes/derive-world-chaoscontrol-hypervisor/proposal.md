# Change: Derive-the-World Wave 10 — ChaosControl Deterministic Hypervisor Continuum Integration (Kiln)

## Why

Kiln's autonomous factory (Wave 8) and Aspen/Molten Silicon-to-World derivation pipeline (Wave 9) need a **hypervisor-grade deterministic execution oracle** before promoting fleet changes, WASM Operation Packs, or storage-shell modifications across physical machines.

Upstream `brittonr/chaoscontrol` (`derive-world-chaoscontrol-hypervisor`, anchored at `origin/main@71201ec8`) provides:
- Direct Static-PVH bare-metal ELF execution with deterministic COM1 serial RX/TX I/O (`chaoscontrol-pvh-run`),
- Host-DMA dirty-bitmap incremental overlay VM snapshots with chunked descriptors (`chaoscontrol-snapshot-descriptor`, `chaoscontrol-replay`, `materialize-snapshot-chunks`),
- Deterministic 3-node OnixOS + Virtual Iroh Relay + GRUB trial-boot + Kiln + Molten fleet cohorts with cached booted setup snapshots and 6 canonical SDK assertions (`workflows/chaoscontrol-onixos-cohort.ncl`, `kiln.failure-trace.v1`),
- Runtime determinism gating (`repeatability_gate.rs`, `probe_drift.rs`, `chaoscontrol-guest-determinism-probe`),
- Differential WASM vs. Native KVM equivalence (`chaoscontrol-wasm-differential`, `chaoscontrol-wasm-exploration-core`),
- Dual-Oracle Vein Lean 4 + mutant-`M` / `fsync`-lie / storage-crash / helical adversarial campaigns (`CampaignSummaryV1`),
- Explicit single-vCPU strict determinism boundary (`REQUIRED_VCPUS = 1`).

## What Changes

Wire Wave 10 into Kiln's Derive-the-World Cairn DAG and typed Lattice orchestrator:

- **Kiln Wave 10 Cairn Node (`derive-world-chaoscontrol-hypervisor`)**: Linked onto `derive-world-campaign-frontier-fod`, `derive-world-lattice-wasm-memo`, `derive-world-mantle-hyperstore`, `derive-world-kiln-autonomous-factory`, and `derive-world-aspen-silicon-to-world`.
- **Wave 10 Lattice Workflow (`workflows/derive-world-wave10-chaoscontrol-hypervisor.ncl`)**: 9-node typed Nickel DAG running 4 parallel verification arms across `brittonr/chaoscontrol`, gated by native Lattice `Condition` on `REPEATABILITY_GATE=PASS` vs `ne:REPEATABILITY_GATE=PASS`, `Merge(collect)`, and `WAVE10_VERDICT`.
- **Master 11-Wave Orchestrator (`workflows/derive-world-master.ncl`)**: Upgraded to a 25-node DAG chaining Waves 0..10 and auditing all 24 Cairn changes across 7 repositories (`17 kiln + 2 mantle + 1 lattice + 1 cairn + 1 vein + 1 aspen + 1 chaoscontrol`).
- **Kiln Merge-Train & Failure-Trace Loop**: Consume `kiln.failure-trace.v1` and `CampaignSummaryV1` receipts from ChaosControl cohort rebases so Kiln automatically blocks regressions and replays minimized counterexamples before any fleet rollout.

## Impact

- Affected files in `OnixResearch/kiln`:
  - `.cairn/changes/derive-world-chaoscontrol-hypervisor/*`
  - `workflows/derive-world-wave10-chaoscontrol-hypervisor.ncl`
  - `workflows/derive-world-master.ncl`
- Upstream peer change: `brittonr/chaoscontrol/.cairn/changes/derive-world-chaoscontrol-hypervisor`.
