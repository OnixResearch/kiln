## Context

A local lease expiring does not stop an already-sent remote deploy. Safe impure effects require compile-time authorization witnesses paired with durable reserve-before-send and target-side fencing.

## Decisions

- **Sealed Witness (`AuthorizedEffect`)**: Imperative effect shells accept only `AuthorizedEffect`, never a boolean flag, and witnesses cannot be deserialized directly from wire payloads.
- **Atomic Multi-Resource Claims**: Extend `kiln-fleet-core` claim admission with `Exclusive` and `Counting { limit }` modes acquired atomically in one transaction.
- **Uncertain-Outcome Reconciliation**: Reuse `transactional-reconciliation-core` reserve-before-effect (`FirstDispatch` vs `ReconcileOnly`) so crash-after-send reconciles by target read-back instead of blind double-deploy.
