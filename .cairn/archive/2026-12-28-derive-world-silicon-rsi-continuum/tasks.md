# Tasks: Derive-the-World Wave 14 — Silicon-to-RSI Continuum (Kiln)

- [x] [serial] 1.1 Create `OnixResearch/kiln/.cairn/changes/derive-world-silicon-rsi-continuum/` and wire DAG edges. r[derive.w14.master_orchestrator_completeness]
- [x] [serial] 1.2 Author and typecheck `workflows/derive-world-wave14-silicon-rsi.ncl` and extend `workflows/derive-world-master.ncl` to 33 nodes (Waves 0..14, 32 Cairn changes across 11 repos). r[derive.w14.lockbox_single_use_gate] r[derive.w14.master_orchestrator_completeness]
- [x] [parallel] 1.3 Bind `LOCKBOX_SINGLE_USE=UNCONSUMED_VERIFIED`, `theta_lineage_screen`, and `sm_121a` kernel receipts into Kiln model-promotion gates. r[derive.w14.lockbox_single_use_gate]
