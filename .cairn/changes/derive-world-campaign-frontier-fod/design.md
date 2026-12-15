## Content-Addressed Search Frontiers, Rebaseable VMM Schedules & FOD Replay

### 1. Frontier Deduplication (`choregraph` + `campaign` + `lattice`)
```text
Agent Path A: base -> fod_A -> canonicalize(rustfmt + egglog) -> tree_X
Agent Path B: base -> fod_B -> canonicalize(rustfmt + egglog) -> tree_X
                                                                   ^
                           BLAKE3 collision => Campaign merges frontier nodes A & B
                           Downstream Cargo tests + ChaosControl KVM run ONCE
```
- `choregraph` preserves both distinct lineage histories for audit/credit assignment while `campaign`'s budget/frontier scheduler deduplicates downstream evaluation by canonical `tree_id`.

### 2. Rebaseable `chaoscontrol` Fault Schedules
- Single-vCPU deterministic KVM replay (`REQUIRED_VCPUS = 1`, honoring `chaoscontrol`'s strict SMP non-claim) takes `(guest_tree_id, seed, fault_schedule)` and emits a BLAKE3-pinned trace verdict.
- Rebasing a failing fault schedule onto a candidate fix `tree_id` re-executes the exact same virtual-clock/IRQ fault sequence and certifies fix efficacy.

### 3. `data-lab` Curation Chains & `environment-lab` `qualify-drvcs`
- `data-lab`: raw experience append -> deterministic filter/dedup/split-isolation derivations -> early-cutoff skips unaffected splits.
- `environment-lab`: `qualify-drvcs` measures task pass rate, merge conflict rate, and review-surface reduction between raw file-mutation agents and recipe-emitting agents under an independent checker.
- `inference-lab` FODs: `jj rebase --re-infer` re-runs a `fod_inference` prompt envelope against a new `parent_tree_id` or upgraded pinned model weights (`model_weights_blake3`) inside a `lattice` workflow, emitting a brand-new `drv_id` and `expected_tree_id` with full chain provenance (never mutating historical FOD hashes in place).
