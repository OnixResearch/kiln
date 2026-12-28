## Why

A Mneme knowledge workspace (`mneme-core`, `mneme`) and cross-vault reconciliation engine (`research-lab`, `memory-ir`) combine human-authored Markdown/AsciiDoc notes with derived structured assertions, `mneme-datalog` fixed-point projections, Egglog contradiction/hypothesis graphs, and bounded summaries. When a source note is edited or a historical claim is retracted (as benchmarked in `memory-lab`'s `rsi-parity-erratum-v1` and `bitemporal-valid-time-revision-v1`), downstream derived state either becomes stale or forces expensive full-vault recomputation.

Applying `mantle-vcs` thinking turns a Mneme vault into a **purely functional derivation chain (`drv-mneme`)**: human notes are base commits, deterministic extractions and Datalog/Egglog projections are floating tip derivations, BLAKE3 early cutoff powers `memory-ir-planner-core` invalidation, and counterfactual retraction questions become literal `jj rebase` operations.

## What Changes

- Model Mneme vault snapshots as `mantle-vcs` derivations over canonical Preserves/BLAKE3 blobs (`mneme-store`, `mneme-doc`, `mneme-datalog`, `mneme-sync`).
- Declare deterministic extraction (`mneme-doc` includes), `mneme-datalog` relational projections, and `research-lab` contradiction/Egglog reconciliation as **floating tip derivations** over human-authored notes; record model-assisted `mneme-consolidation` passes as explicit `fod_inference` derivations.
- Wire BLAKE3 early-cutoff fact-set digests into `memory-ir-planner-core` so non-semantic source edits (typos, formatting, comments) that produce an identical canonical Preserves assertion set skip all downstream Datalog, Egglog, summary, and recall index rebuilds.
- Add **counterfactual vault rebasing** (`mneme rebase-retraction`) allowing `research-lab` to rebase its synthesis/hypothesis derivation chain onto an alternate parent vault where a specified claim or wave is retracted and diff the surviving hypotheses deterministically.

## Impact

- **Repos**: `OnixResearch/mneme-core` (`mneme-store`, `mneme-memory`, `mneme-datalog`, `mneme-consolidation`, `mneme-sync`), `memory-ir` (`memory-ir-planner-core`, `memory-ir-store-core`), `OnixResearch/memory-lab`, `OnixResearch/research-lab`.
- **Dependencies**: Depends on `derive-world-mantle-vcs-core`, `derive-world-cairn-recipe-verify`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave2-semantics.ncl`.
