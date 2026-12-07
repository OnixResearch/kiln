## Implementation Tasks

- [x] [serial] Extend `kiln-fleet-core` claims with named exclusive locks and bounded counting permits (atomic multi-resource acquisition) plus unit tests. r[kiln.ci.effects.witness]
- [x] [serial] Implement sealed `AuthorizedEffect` and `authorize_effect(...)` in `crates/kiln-core`, guaranteeing secrets never enter eval/properties/logs. r[kiln.ci.effects.witness]
- [x] [parallel] Wire durable reserve-before-send, destination fence checking, and read-back reconciliation into `crates/kiln-fleet` / `crates/kiln-implementer`. r[kiln.ci.effects.fenced_reconcile]
- [x] [serial] Run nonproduction end-to-end tests proving fork denial, stale-fence rejection, exhausted counting permits, and crash-after-send read-back reconciliation. r[kiln.ci.effects.witness] r[kiln.ci.effects.fenced_reconcile]
