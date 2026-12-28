# Tasks: Derive-the-World Wave 10 — ChaosControl Integration in Kiln

## 1. Cairn DAG Registration & Dependencies
- [x] [serial] 1.1 Create `OnixResearch/kiln/.cairn/changes/derive-world-chaoscontrol-hypervisor/` linked in group `derive-world` and `wave-10`. r[derive.w10.master_orchestrator_completeness]
- [x] [serial] 1.2 Wire DAG dependency edges onto `derive-world-campaign-frontier-fod`, `derive-world-lattice-wasm-memo`, `derive-world-mantle-hyperstore`, `derive-world-kiln-autonomous-factory`, and `derive-world-aspen-silicon-to-world` via `cairn change depend add --execute`. r[derive.w10.master_orchestrator_completeness]

## 2. Typed Lattice Workflows
- [x] [parallel] 2.1 Author `workflows/derive-world-wave10-chaoscontrol-hypervisor.ncl` (9-node typed Nickel DAG with 4 parallel arms, `REPEATABILITY_GATE=PASS` Condition gate, `Merge(collect)`, and `WAVE10_VERDICT`). r[derive.w10.repeatability_condition_gate]
- [x] [serial] 2.2 Extend `workflows/derive-world-master.ncl` to 25 nodes covering Waves 0..10 and auditing all 24 Cairn changes across 7 repos. r[derive.w10.master_orchestrator_completeness]
- [x] [serial] 2.3 Verify all 12 `workflows/derive-world-*.ncl` files with `nickel typecheck` and `nickel export >/dev/null`. r[derive.w10.repeatability_condition_gate] r[derive.w10.master_orchestrator_completeness]

## 3. Runtime Merge-Train & Failure-Trace Integration
- [x] [parallel] 3.1 Consume `kiln.failure-trace.v1` and `CampaignSummaryV1` from ChaosControl cohort rebases in Kiln merge-train promotion gates. r[derive.w10.repeatability_condition_gate]
- [x] [serial] 3.2 Propagate `REPEATABILITY_GATE=PASS` and `REQUIRED_VCPUS = 1` attestations into Kiln fleet release receipts. r[derive.w10.repeatability_condition_gate] r[derive.w10.single_vcpu_boundary]
