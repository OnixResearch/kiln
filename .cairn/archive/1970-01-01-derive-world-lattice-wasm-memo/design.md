## WASM Operation-Pack Commits, Iroh-CAS Memoizer & Barrier-Free Frontier

1. **Zero-Syscall Recipe Execution**: `kiln-adapter-mantle` + `kiln-adapter-lattice` invoke locked `b3:<64 hex>` WASM Operation Packs (`lattice:operation-pack/operation@1.0.0`) directly without spawning a Linux namespace or shell, eliminating shell injection and guaranteeing `x86_64`/`aarch64` parity.
2. **Fleet-Wide Incremental DAGs**: `kiln-adapter-iroh` serves Lattice `Memoizer` entries across all 5 CAS peers; output-hash convergence short-circuits downstream DAG nodes across machines.
3. **Barrier-Free Ready-Frontier Scheduling**: Read/verify nodes operating on immutable `tree_id`s declare `ImmutableTreeSnapshot(tree_id)` aliases so Choregraph/Lattice schedules downstream wave work the instant its exact parent completes instead of blocking on unrelated parallel arms.
