## Why

Multi-agent search, simulation testing, corpus curation, and LLM evaluation currently burn redundant compute across isolated worktrees and throw away structural equivalence across exploration branches:
- `choregraph` + `campaign` explore branching frontiers over immutable event DAGs, but two agents taking different prompt trajectories that reach the same normalized AST/formatted tree still run duplicate test suites and KVM simulations.
- `chaoscontrol` runs deterministic single-vCPU KVM fault schedules, yet re-checking a bug-repro schedule against candidate fix commits is not modeled as a rebaseable derivation.
- `data-lab` curates learning cohorts and split-isolation benchmarks, `environment-lab` qualifies agent contracts (already hosting `qualify-formal-git`), and `inference-lab` qualifies model execution—none yet share a unified **Fixed-Output Inference Derivation (FOD)** + `qualify-drvcs` harness.

## What Changes

- **Swarm Frontier CAS Deduplication (`choregraph` + `campaign` + `lattice`)**: Represent every exploratory candidate node in `campaign`'s frontier as a lazy `mantle-vcs` derivation followed by a floating canonicalizer (`rustfmt` / Egglog normalizer). Distinct agent paths producing identical canonical BLAKE3 `tree_id`s collapse automatically into one CAS node, avoiding duplicate test/VMM execution.
- **Rebaseable Deterministic VMM Fault Schedules (`chaoscontrol`)**: Model `(guest_tree_id, kvm_seed, fault_schedule)` as a Mantle derivation over `chaoscontrol` so rebasing a failing race-condition repro onto a candidate fix deterministically proves whether the failure vanished (`repro_eliminated`) or persists.
- **Purely Functional Corpus Curation (`data-lab`)**: Model cohort curation, split isolation, deduplication, and exclusion accounting as a derivation chain over raw experience logs with early-cutoff recomputation.
- **Formal `drvcs` Agent Benchmark & `--re-infer` (`environment-lab` + `inference-lab`)**: Add `qualify-drvcs` alongside `qualify-formal-git` in `environment-lab` to compare raw-edit agents vs compositional recipe-emitting agents, and wire `jj rebase --re-infer` to `inference-lab` / `lattice` FOD envelopes (`parent_tree_hash`, `prompt_digest`, `model_weights_blake3`, `sampler_params`, `seed`, `expected_tree_id`).

## Impact

- **Repos**: `OnixResearch/choregraph`, `OnixResearch/campaign`, `OnixResearch/lattice`, `chaoscontrol`, `OnixResearch/data-lab`, `OnixResearch/environment-lab`, `OnixResearch/inference-lab`, `OnixResearch/kiln`.
- **Dependencies**: Depends on `derive-world-kiln-replay-train`, `derive-world-mneme-functional-vaults`, `derive-world-egglog-commutative-commits`, `derive-world-aspen-policy-rebase`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave3-frontier.ncl` and `workflows/derive-world-master.ncl`.
