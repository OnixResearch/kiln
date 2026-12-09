## Why

During a live NixOS deploy run from inside a Rex session on `britton-desktop`, `switch-to-configuration` stopped `rex.service`, which killed the caller SSH session, causing Rust `switch-to-configuration-ng` to abort with exit status `101` (`EPIPE`) between the stop and start phases and leaving core system/user units stopped and 4 Kiln claims orphaned until TTL expiry.

## What Changes

- **Detached switch execution (`onix-deploy`)**: Run `switch-to-configuration switch` inside an independent transient systemd unit (`systemd-run --unit=onix-deploy-switch-<id>` with `StandardOutput=journal` and receipt file `/run/onix-deploy/<id>.rc`) so caller death cannot abort activation mid-switch.
- **Host-side dead-man's-switch rollback timer**: Arm `systemd-run --on-active=<secs>s --unit=onix-deploy-rollback-<id>` before switching to activate `$PREV_GEN` unless disarmed after post-switch smoke checks pass.
- **Pre-switch session-unit suicide lint**: Fail closed before switching if `rex.service`, `sshd.service`, or `tailscaled.service` changed without `X-RestartIfChanged=false` (overrideable via `--allow-session-restart`).
- **Single-command host forensics (`kiln doctor host <host>`)**: Correlate recent NixOS generations/switches, enabled-but-inactive system & user units, crash-loops/coredump burn, Rex + OSC 7577 coverage, and orphaned Kiln claims in one `--json`/human report.
- **Liveness-aware orphan claim reaping (`kiln-fleet-core`, `kiln-fleet`)**: Add backwards-compatible holder liveness fields (`holder_pid`, `rex_block_id`, `last_heartbeat_ms`, `orphaned_since_ms`), grace-window orphan detection + reaping via authority state, and surface `orphaned` on `GET /v1/claims` and `409 Conflict`.

## Impact

- **Files**: `crates/kiln-cli/src/ops_tools/deploy*.rs`, `crates/kiln-cli/src/doctor/{mod,host}.rs`, `crates/kiln-cli/src/main.rs`, `crates/kiln-fleet-core/`, `crates/kiln-fleet/`, `crates/kiln-impl-core/`, `crates/kiln-implementer/`, `crates/kiln-web-service/`, `crates/kiln-sim/`.
- **Testing**: Focused unit, script-execution, and authority-state tests across `onix-kiln-cli`, `kiln-impl-core`, `kiln-fleet-core`, and `kiln-fleet`.
