## Core Data Model (`kiln-core::fleet`)

- `MachineSpec`: `{ target_rev: RevisionDigest, target_flake_ref: String, spec_generation: u64 }`
- `MachineConditionKind`: `Synced | Ready | SmokePassed | Degraded`
- `ConditionStatus`: `True | False | Unknown`
- `MachineCondition`: `{ kind: MachineConditionKind, status: ConditionStatus, observed_generation: u64, reason: String, updated_ms: u64 }`
- `MachineObservedStatus`: `{ observed_rev: Option<RevisionDigest>, observed_generation: u64, system_path: Option<String>, conditions: Vec<MachineCondition> }`
- Pure function `classify_machine_drift(spec: Option<&MachineSpec>, status: Option<&MachineObservedStatus>, stale_after_ms: u64, now_ms: u64) -> MachineDriftState`:
  - `Degraded` if `Degraded=True` or `SmokePassed=False`
  - `InSync` if `spec.target_rev == status.observed_rev` AND `status.observed_generation >= spec.spec_generation` AND `Ready=True`
  - `Drifted` if `spec.target_rev != status.observed_rev` or `status.observed_generation < spec.spec_generation`
  - `Unknown` if status is absent or older than `stale_after_ms`

## Shell Integration (`kiln-fleet`)

- SQLite tables `machine_specs` and `machine_status` store canonical JSON + monotonic `spec_generation` (`If-Match` / expected generation check rejects stale writers with HTTP 409).
- `GET /v1/machines` (and `/api/fleet/machines`) enriches every host record with `spec`, `status`, and computed `drift_state`.
- Telemetry collector reads `/run/current-system` symlink basename + `/etc/onix-rev` (when present) via the existing fish-safe POSIX `sh -s` probe without opening new SSH permissions.
