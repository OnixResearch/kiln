# Design: Wave 12 Kiln Orchestration — Kernel-Agnostic Multi-OS & Fleet Generation Continuum

## Wave 12 Lattice Workflow (9 Nodes, 4 Parallel Arms)

`workflows/derive-world-wave12-multi-kernel-os.ncl` executes 4 arms in parallel:
1. **Arm 1 — Basalt Policy Projection Admission & Execution Brakes**: `basalt` test suite (`content-identity-core`, mandatory policy projection admission, bound-action approval matrix).
2. **Arm 2 — OnixOS Zero-Exclusion Sealing & Multi-Kernel Lowering**: evaluates `ServiceIR`, `SubstrateCapabilityMatrix`, `NetworkPolicyIR` (`nftables` + `pf`), `BootGenerationIR`, and `composefs` projection contracts — emits `GENERATION_SEAL=ZERO_EXCLUSION|FAIL`, routed through native Lattice `Condition`.
3. **Arm 3 — Multi-Arch Fleet Manifest (`onix-core` + `dots-onixos`)**: verifies `x86_64` + `aarch64` (`britton-mac-pro`) `mantle-fleet` and declarative `mneme` agent-client module invariants.
4. **Arm 4 — Cohort-Before-Metal Readiness**: validates ChaosControl Wave 10 3-node OnixOS cohort gate binding prior to `onix-deploy`.

All 4 arms converge into `Merge(collect)` -> `Seal WAVE12_VERDICT` -> `S.make_verdict_condition`.
