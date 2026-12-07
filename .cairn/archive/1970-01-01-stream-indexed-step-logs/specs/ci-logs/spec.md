# Stream Indexed Step Logs Specification Delta

## Purpose

Buildbot provides live streaming multi-channel step logs (`stdout`, `stderr`, `header`) and fast range history per step. In Kiln, live Herdr terminal panes are ephemeral agent sessions, not durable CI build logs. Storing indexed, redacted step logs separately from control-plane state lets web and Cockpit clients tail and inspect 50k-output runs without blocking builders or forcing full snapshot reloads.

## ADDED Requirements

### Requirement: Redacted multi-channel step logs indexed by (attempt, step, channel, offset)

r[kiln.ci.logs.indexed] CI step logs MUST separate `stdout`, `stderr`, and `header` channels, redact secrets before persistence, and support deterministic range and cursor-tail queries indexed by `(attempt_id, step_id, channel, offset)`.

#### Scenario: Disconnected reader resumes cleanly without blocking builder

r[kiln.ci.logs.indexed.scenario]
- GIVEN an active step emitting multi-channel output while a web reader disconnects and reconnects with its last cursor
- WHEN the reader resumes
- THEN no log bytes are duplicated or lost and the builder suffers zero backpressure
