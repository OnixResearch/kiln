## Why

Fleet hosts (`britton-desktop`, `aspen3`, `aspen1`, `britton-air`) currently report live CPU/RAM pressure in `kiln-fleet`, but Kiln does not model each machine's desired revision (`spec.targetRev`) against its live active NixOS generation (`status.observedRev`) or typed health conditions. Operators and agents must manually SSH or inspect git logs to detect host drift after `onix-core` commits.

## What Changes

- Extend `kiln-core::fleet` (pure `no_std + alloc`) with machine `DesiredSpec` (`target_rev`, `spec_generation`), `ObservedStatus` (`observed_rev`, `observed_generation`, `active_system_path`, `conditions`: `Synced`, `Ready`, `SmokePassed`, `Degraded`), and pure drift classification (`InSync`, `Drifted`, `Deploying`, `Degraded`, `Unknown`).
- Add `POST /v1/machines/{host}/spec` and `POST /v1/machines/{host}/status` endpoints to `kiln-fleet` (shell owns SQLite persistence, clocks, and telemetry collection; core owns transition and drift logic).
- Extend `kiln-fleet` host telemetry probes (and `onix-deploy` post-switch reporting) to publish `observed_rev` and `/run/current-system` store path.
- Surface per-machine drift badges and condition summaries in `kiln-web-service` (`/api/fleet/machines`, `/cockpit`), `kiln cockpit` TUI, and `kiln-cockpit-gui`.

## Impact

- **Crates**: `crates/kiln-core/src/fleet/`, `crates/kiln-fleet/src/`, `crates/kiln-web-service/src/cockpit.rs`, `crates/kiln-cli/src/cockpit.rs`, `OnixResearch/kiln-cockpit-gui`.
- **Core/Shell boundary**: Zero I/O, clocks, or provider types in `kiln-core`; all state transitions and drift classification tested in pure `no_std + alloc` unit tests.
- **Vanilla-JS freeze**: Zero edits to frozen `crates/kiln-web-service/src/*.js`.
- **Testing**: Positive and negative core unit tests (matching rev, stale `observed_generation`, unknown/missing status, degraded condition precedence, monotonic `spec_generation` CAS) plus `kiln-fleet` HTTP integration tests.
