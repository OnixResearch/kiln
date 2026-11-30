## Why

Today `kiln-fleet` dispatches agent attempts based on slot availability and live CPU/RAM pressure, but hosts cannot be cordoned before a NixOS switch, hardware-specialized hosts (`tenstorrent`, `amd-npu`, ROCm GPUs) lack scheduling taints/tolerations, and nothing stops concurrent deploys from disrupting multiple fleet hosts at once.

## What Changes

- Add pure scheduling controls in `kiln-core::fleet` (`no_std + alloc`):
  - **Cordon / Drain**: `CordonState { Active, Cordoned { reason, since_ms, drain_deadline_ms } }` blocking new attempt placement (`NoSchedule`) while reporting remaining active attempts until drained.
  - **Taints & Tolerations**: Typed `MachineTaint { key, value, effect: NoSchedule | PreferNoSchedule | NoExecute }` (e.g. `hardware=tenstorrent:NoSchedule`, `hardware=amd-npu:NoSchedule`, `pressure=memory:NoExecute`) matched against work item `tolerations`.
  - **Fleet Disruption Budgets (FDB)**: Named policies (`group`, `min_available` or `max_unavailable`) evaluated before granting `<host> system` claims or cordons so concurrent deploys cannot break quorum.
- Expose `POST /v1/machines/{host}/{cordon,uncordon,taints}` and disruption-budget checks in `kiln-fleet`, and integrate cordon/drain into `onix-deploy`.

## Impact

- **Crates**: `crates/kiln-core/src/fleet/`, `crates/kiln-fleet/src/`, `tools/onix-deploy`, `config/fleet.ncl`.
- **Core/Shell boundary**: All taint matching, drain eligibility, and disruption-budget quorum math live in pure `kiln-core`; `kiln-fleet` owns HTTP, persistence, and Herdr attempt cancellation on `NoExecute`.
- **Testing**: Exhaustive positive/negative tests in `kiln-core` (cordoned host skipped, untolerated taint rejected, tolerated taint admitted, FDB blocks second simultaneous disruption, FDB allows after uncordon) plus `kiln-fleet` dispatch integration tests.
