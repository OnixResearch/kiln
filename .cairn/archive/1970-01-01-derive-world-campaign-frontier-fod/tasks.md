## Phase 1: Campaign Frontier CAS Dedup & ChaosControl Schedule Rebase

- [x] [serial] Bind `campaign` frontier candidate nodes (`choregraph` immutable lineages + `lattice` DAG runners) to canonical BLAKE3 `tree_id`s after floating canonicalization so convergent swarm branches deduplicate downstream test/VMM budgets. r[derive.frontier.cas_dedup]
- [x] [parallel] Encode `chaoscontrol` single-vCPU KVM `(guest_tree_id, seed, fault_schedule)` runs as rebaseable Mantle derivations verifying bug-repro elimination across candidate fixes. r[derive.frontier.chaoscontrol_rebase]

## Phase 2: Data-Lab Curation Derivations, `qualify-drvcs` & `--re-infer`

- [x] [parallel] Express `data-lab` corpus curation, split-isolation, and exclusion accounting as purely functional derivation chains with early cutoff. r[derive.frontier.datalab_curation]
- [x] [parallel] Add `qualify-drvcs` contract benchmark in `environment-lab` comparing raw-patch vs compositional recipe agents under independent verification. r[derive.frontier.qualify_drvcs]
- [x] [serial] Wire `jj rebase --re-infer` to `inference-lab` / `lattice` FOD envelopes (`parent_tree_id`, `prompt_digest`, `model_weights_blake3`, `seed`, `expected_tree_id`) and pass `workflows/derive-world-wave3-frontier.ncl` + `workflows/derive-world-master.ncl`. r[derive.frontier.re_infer_fod] (Verified: `FodInferenceEnvelope`, `FodReInferRequest`, `parse_rebase_fod_flags`, `plan_fod_re_infer`, `execute_fod_re_infer` + positive/negative fail-closed tests in `crates/kiln-adapter-jj/src/derivation.rs`, `jj_adapter_is_source_only_no_forge_or_collab` PASS, `nickel typecheck` PASS on `workflows/derive-world-wave3-frontier.ncl` & `workflows/derive-world-master.ncl`.)
