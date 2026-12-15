# Purely Functional Mantle VCS Core Specification Delta

## Purpose

Establish a content-addressed, purely functional version control foundation uniting Mantle derivations, Jujutsu graph operations, Pijul residual patches, Fixed-Output Inference Derivations, and Iroh CAS replication so every commit is a verifiable chain-hashed transformation.

## ADDED Requirements

### Requirement: Commits carry canonical BLAKE3 derivation and tree identities

r[derive.vcs.schema] Every commit recorded by `mantle-vcs` MUST separate `drv_id = BLAKE3(parent_tree_ids, recipe_digest, tool_closure_digest, mode)` from `tree_id = BLAKE3(canonical_output_tree)` under the typed `mantle.vcs.commit-derivation.v1` Nickel contract.

#### Scenario: Identical parent and recipe yield identical derivation and tree hashes

r[derive.vcs.sandbox]
- GIVEN a parent tree `T_0` and a hermetic recipe derivation `R` with pinned Mantle tool closure `C`
- WHEN `R` executes inside a network-isolated Mantle Linux sandbox on two distinct hosts
- THEN both hosts produce byte-identical `drv_id`, `tree_id`, and `crunch-attestation` receipts, and any undeclared ambient file or network access fails closed

### Requirement: Rebasing replays recipe intent and applies early cutoff

r[derive.vcs.rebase_replay] Rebasing a `hermetic_recipe` commit onto a new parent `T_1` MUST re-execute the recipe against `T_1` so newly introduced matching files are transformed automatically.

#### Scenario: Early cutoff avoids re-running downstream commits when tree hash converges

r[derive.vcs.early_cutoff]
- GIVEN a derivation stack `D_0 -> D_1 -> ... -> D_k` rebased onto a modified base `B'`
- WHEN replaying `D_0` on `B'` produces a `tree_id` identical to its prior `tree_id`
- THEN `D_1 .. D_k` MUST be satisfied directly from the BLAKE3 store without re-execution

### Requirement: Hand edits encode as Pijul residuals and stochastic steps as FODs

r[derive.vcs.pijul_residual] Working-copy hand edits MUST be lowered into compact `pijul_residual` derivations via `kiln-adapter-pijul` rather than duplicating unchanged bytes as opaque full-file blobs.

#### Scenario: Fixed-Output Inference Derivations pin stochastic outputs explicitly

r[derive.vcs.fod]
- GIVEN an agent-generated patch produced by an LLM call with `(prompt_digest, model_weights_blake3, sampler_config, seed)`
- WHEN committed as a `fod_inference` derivation
- THEN verification checks the pinned `expected_tree_id` without re-invoking inference, and missing or mismatched output hashes fail closed unless explicit `--re-infer` creates a new derivation

### Requirement: Verification replays derivations and Iroh serves materialized trees as cache

r[derive.vcs.verify] Running `verify` on a `hermetic_recipe` commit MUST rebuild the derivation in a clean Mantle sandbox and fail closed if the materialized `tree_id` differs from the attested digest.

#### Scenario: Iroh peer fetches derivations first and materializes trees lazily

r[derive.vcs.iroh_cache]
- GIVEN a peer holding only the commit derivation graph replicated over `kiln-adapter-iroh`
- WHEN checking out a revision whose `tree_id` is absent locally
- THEN the peer fetches the verified BLAKE3 tree from the Iroh/Casita cache or deterministically rebuilds it locally via Mantle
