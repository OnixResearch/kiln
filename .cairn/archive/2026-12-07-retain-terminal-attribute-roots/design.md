## Context

Out-of-order build finishes must not overwrite newer green/failed roots with older runs, and `nix-collect-garbage` running mid-swap must never leave a dangling pointer.

## Decisions

- **Generation-Ordered CAS Pointers**: `RetentionKey = (repo, ref_scope, attr, system, profile)` with independent `LastGreen(RunGen)` and `LastFailed(RunGen)` slots; older generations cannot overwrite newer ones.
- **Install-Verify-Commit-Release Protocol**: Create root symlinks in the owning store first, verify existence, atomically commit pointer CAS, then unlink superseded roots.
- **Failure Artifacts**: Explicitly report `RetainedArtifactSet` (outputs, `.drv`, inputs, or eval diagnostics only).
