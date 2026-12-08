# Kiln Aspen Host

Deployable composition shell for private Kiln-on-Aspen cohorts (`kiln-aspen-extension` + `kiln-adapter-aspen` + `kiln-adapter-lattice` + `kiln-adapter-radicle`). Exact pinned revisions live in `Cargo.lock`; Kiln retains CI policy, trigger admission, effect meaning, and reconciliation authority.

## Invocation

```console
kiln-aspen-host \
  --aspen-profile /etc/kiln-aspen/aspen-profile.json \
  --radicle-profile /etc/kiln-aspen/radicle-profile.json \
  --socket /run/kiln-aspen/aspen.sock \
  --extension /nix/store/EXACT-kiln-aspen-extension \
  --state-root /var/lib/kiln-aspen \
  --max-requests 64 \
  --timeout-ms 30000 \
  --poll-interval-ms 100
```

## Runtime invariants

- All arguments are required, paths must be explicit, and bounds must be positive.
- `--state-root` must exist before start; corrupt, missing, or symlinked state fails closed.
- The `--socket` parent must be a non-symlink directory owned by the effective user with no group/other permissions (`0700`); the bound socket uses mode `0600`.
- Startup admits exact Aspen/Radicle profiles and binds the extension executable + profile BLAKE3 identity before accepting requests.
