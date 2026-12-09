## Context

Fleet operators run `onix-deploy` from interactive Rex sessions and coordinate concurrent agents through Kiln claims. Activation safety must not depend on the caller SSH pipe staying alive, host health must be inspectable in one shot, and crashed holders must not squat on claims for hours.

## Decisions

### Decision: Detached systemd-run switch unit + journal streaming
Run target activation in a detached transient unit with `StandardInput=null`, `StandardOutput=journal`, `StandardError=journal`, writing its exit status atomically to `/run/onix-deploy/<id>.rc`. Stream logs via `journalctl -f` without binding activation lifetime to the SSH PTY/pipe.

### Decision: Host-local dead-man rollback timer
Arm a transient rollback timer (`--rollback-timer-secs`, default 180s) on the target host before switching so rollback still executes even if the caller disappears mid-switch. Disarm explicitly only after activation and smoke checks pass.

### Decision: Backwards-compatible liveness-aware claims
Keep all liveness fields optional (`#[serde(default)]`) so legacy clients and persisted claims never break; claims without `holder_pid`/`rex_block_id` are never falsely marked orphaned.

## Risks / Trade-offs

- Hosts without systemd (containers/chroots) fall back to direct switch execution without detached units.
- Grace window (default 60s) balances avoiding false-positive reaping on transient probe glitches against timely swarm unblock.
