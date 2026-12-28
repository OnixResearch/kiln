# Campaign Frontier CAS Dedup, ChaosControl Rebase & FOD Replay Specification Delta

## Purpose

Unify adaptive multi-agent search (`choregraph`/`campaign`/`lattice`), deterministic KVM chaos replay (`chaoscontrol`), corpus curation (`data-lab`), formal agent benchmarking (`environment-lab`), and Fixed-Output Inference Derivations (`inference-lab`) onto content-addressed `mantle-vcs` derivation chains.

## ADDED Requirements

### Requirement: Campaign deduplicates convergent swarm exploration paths by canonical BLAKE3 tree hash

r[derive.frontier.cas_dedup]
- GIVEN two distinct agent lineages in `choregraph` / `campaign` whose post-canonicalization derivations produce the identical BLAKE3 `tree_id`
- WHEN `campaign` schedules downstream test or simulation evaluations
- THEN both lineages MUST retain separate provenance records while sharing one deduplicated evaluation budget entry

### Requirement: ChaosControl single-vCPU fault schedules rebase deterministically onto candidate fixes

r[derive.frontier.chaoscontrol_rebase]
- GIVEN a failing single-vCPU `chaoscontrol` derivation `(guest_tree_id_0, seed, fault_schedule)`
- WHEN rebased onto a candidate fix `guest_tree_id_1`
- THEN deterministic replay MUST execute the identical fault schedule and emit a signed `repro_eliminated` or `repro_persists` receipt without violating single-vCPU SMP bounds

### Requirement: Data-lab curation chains and environment-lab `qualify-drvcs` verify compositional workflows

r[derive.frontier.datalab_curation] `data-lab` curation pipelines MUST execute as derivation chains with deterministic split isolation and early-cutoff reuse for unaffected cohorts.

### Requirement: Environment-lab `qualify-drvcs` benchmarks compositional recipe agents against raw-diff agents

r[derive.frontier.qualify_drvcs] `environment-lab` MUST provide `qualify-drvcs` with an independent checker measuring merge-conflict rate, review-surface compression, and replay correctness for recipe-emitting agents versus raw-diff agents.

### Requirement: Fixed-Output Inference Derivations support explicit `--re-infer` without rewriting history

r[derive.frontier.re_infer_fod] Explicit `jj rebase --re-infer` MUST dispatch the `inference-lab` / `lattice` FOD envelope (`parent_tree_id`, `prompt_digest`, `model_weights_blake3`, `seed`, `expected_tree_id`) to produce a brand-new `drv_id` and `expected_tree_id` with full provenance while leaving historical FOD derivations immutable.

#### Scenario: Explicit `--re-infer` produces new FOD derivation without mutating history

- GIVEN an existing `fod_inference` commit pinning `(parent_tree_0, prompt_digest, model_weights_0, seed) -> expected_tree_0`
- WHEN an operator runs `jj rebase --re-infer` onto `parent_tree_1` or `model_weights_1`
- THEN Lattice dispatches the inference adapter to produce a new `drv_id` and `expected_tree_1` with full provenance while leaving the historical FOD derivation immutable
