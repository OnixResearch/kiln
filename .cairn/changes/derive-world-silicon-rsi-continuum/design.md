# Design: Wave 14 Kiln Orchestration — Silicon-to-RSI Continuum & 15-Wave Master DAG

## Wave 14 Lattice Workflow (9 Nodes, 4 Parallel Arms)

`workflows/derive-world-wave14-silicon-rsi.ncl` executes 4 arms in parallel:
1. **Arm 1 — Compiler-Lab Silicon Qualification & MIR-to-Lean Verification**: `compiler-lab` (`vein_equiv`, `vein_mir`, `sm_121a` MXFP8 small-M CUDA-graph & 65,536-pair FP8+UE8M0→BF16 Engram contracts).
2. **Arm 2 — Environment-Lab Single-Use Blind Lockbox Gate**: `environment-lab` (`python-algo-t4` blind lockbox & `E_LOCKBOX_REPLAY_REFUSED` enforcement) — emits `LOCKBOX_SINGLE_USE=UNCONSUMED_VERIFIED|REPLAY_REFUSED`, routed through native Lattice `Condition`.
3. **Arm 3 — Inference-Lab Weight-Space Lineage & RoCEv2 Pareto**: `inference-lab` (`theta_lineage_screen --verify-lineage`, `spark-rdma-tp` `PhysicalHardware` RoCEv2 Pareto, `--verify-live-serve`).
4. **Arm 4 — RSI-Lab Preregistered Governance & OOD Shrinkage**: `rwkv-clm` (`rsi-governance`, `rsi-compiler`, `rsi-sim`, Qwen4-RoutedSkill-RSI-v11 preregistration freeze).

All 4 arms converge into `Merge(collect)` -> `Seal WAVE14_VERDICT` -> `S.make_verdict_condition`.

## Master Orchestrator Extension (33 Nodes, Waves 0..14)

`workflows/derive-world-master.ncl` audits all **32 Derive-the-World Cairn changes across 11 repositories** (`21 kiln + 2 mantle + 1 lattice + 1 cairn + 1 vein + 1 aspen + 1 chaoscontrol + 1 kamacite + 1 basalt + 1 mneme + 1 compiler-lab`) and chains Waves 0..14 into the final master seal (`waves=15/15`).
