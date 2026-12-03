## Context

Retirement is only safe once the cutover rollback window has elapsed with zero regressions and every repository's latest green/failed roots are verified under Kiln's retention namespace.

## Decisions

- **Verify-Before-Delete Roots**: Confirm Kiln retention pointers resolve in each owning store before unlinking legacy Buildbot/nixbot GC roots.
- **Preserve Nix Infrastructure**: Retire legacy CI orchestration only; keep `nix-daemon`, SSH remote builder config, and `kiln-adapter-nix` intact.
