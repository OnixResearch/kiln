# Change: Derive-the-World Wave 14 — Hardware-Qualified AI, Weight-Space & Non-Replayable RSI Commits (Kiln)

## Why

Completes the full 15-wave Derive-the-World stack by bringing recursive self-improvement (RSI), weight-space delta composition, blind single-use lockboxes, and silicon-qualified CUDA kernels into Kiln's typed Lattice DAG across `OnixResearch/compiler-lab` (`sm_121a` MXFP8 CUDA-graph, 65,536-pair bit-exact FP8→BF16 Engram, `vein_equiv`/`vein_mir`), `OnixResearch/inference-lab` (`PhysicalHardware` RoCEv2 Pareto, `theta_lineage_screen --verify-lineage`, `--verify-live-serve`), `OnixResearch/environment-lab` (native K=4 Tier-4 `python-algo-t4` blind single-use lockbox emitting `E_LOCKBOX_REPLAY_REFUSED`), and `OnixResearch/rsi-lab` (`rwkv-clm` Qwen4-RoutedSkill-RSI-v11, `rsi-governance`, OOD shrinkage).

## What Changes

- Register `derive-world-silicon-rsi-continuum` in Kiln's `derive-world` Cairn DAG linked onto `derive-world-proof-cutoff-continuum`, `derive-world-multi-kernel-os-fleet`, and `derive-world-epistemic-agent-shell`.
- Add 9-node typed Lattice workflow `workflows/derive-world-wave14-silicon-rsi.ncl` gated on `LOCKBOX_SINGLE_USE=UNCONSUMED_VERIFIED`.
- Extend `workflows/derive-world-master.ncl` to the **33-node, 15-Wave (`0..14`) End-to-End Silicon-to-RSI Master Orchestrator** auditing all **32 Cairn changes across 11 repos**.
- Upstream peer change: `OnixResearch/compiler-lab/.cairn/changes/derive-world-silicon-rsi-continuum`.

## Impact

- **Repos**: `OnixResearch/kiln`, `OnixResearch/compiler-lab`, `OnixResearch/inference-lab`, `OnixResearch/environment-lab`, `OnixResearch/rsi-lab`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave14-silicon-rsi.ncl` and `workflows/derive-world-master.ncl`.
