## Why

Buildbot provides live streaming multi-channel step logs (`stdout`, `stderr`, `header`) and fast range history per step. In Kiln, live Herdr terminal panes are ephemeral agent sessions, not durable CI build logs. Storing indexed, redacted step logs separately from control-plane state lets web and Cockpit clients tail and inspect 50k-output runs without blocking builders or forcing full snapshot reloads.

## What Changes

- Store redacted `stdout`, `stderr`, and `header` log chunks separately from coordinator state, indexed by `(attempt_id, step_id, channel, byte_offset)` with monotonic ordering metadata.
- Expose cursor-based live tail streaming and bounded byte/line range reads via `kiln-web-service` and `kiln-fleet`.
- Guarantee slow or disconnected log readers never backpressure builders or cause full snapshot reloads.
- Serve the indexed step-log range and tail endpoints headlessly (HTTP + SSE) for any client; the former Cockpit GUI log viewer was retired with the UI nuke.

## Impact

Crates: `crates/kiln-core`, `crates/kiln-observe-core`, `crates/kiln-fleet`, `crates/kiln-web-service`.
