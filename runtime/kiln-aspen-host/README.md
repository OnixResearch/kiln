# Kiln Aspen Host

Deployable composition shell for private Kiln-on-Aspen cohorts (`kiln-aspen-extension` + `kiln-adapter-aspen` + `kiln-adapter-lattice` + `kiln-adapter-radicle`). Kiln crates come from this repository by path; the Molten runtime is pinned by git revision in `Cargo.toml`, and exact resolved revisions live in `Cargo.lock`. Kiln retains CI policy, trigger admission, effect meaning, and reconciliation authority.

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

To join a static Raft peer cluster (3 or 5 voters), add the optional cluster flags; `--cluster-peer` repeats once per other voter:

```console
kiln-aspen-host \
  … \
  --cluster-node-id n1 \
  --cluster-listen 10.0.0.1:7101 \
  --cluster-peer n2=10.0.0.2:7101 \
  --cluster-peer n3=10.0.0.3:7101 \
  --cluster-key-file /etc/kiln-aspen/cluster.key
```

## Runtime invariants

- All non-cluster arguments are required, paths must be explicit, and bounds must be positive.
- Cluster flags are all-or-none: any `--cluster-*` flag requires `--cluster-node-id`, `--cluster-listen`, and `--cluster-key-file`; at most four `--cluster-peer` values are accepted.
- The shared cluster secret is read only from `--cluster-key-file`, never argv. The key file must be a regular, non-symlink file with no group/other permissions (`0600`), at most 4096 bytes, and at least 32 bytes after trailing newlines are trimmed.
- The cluster node starts before host admission, lives for the host's lifetime, and is shut down (threads joined, sockets closed) when the host exits.
- `--state-root` must exist before start; corrupt, missing, or symlinked state fails closed.
- The `--socket` parent must be a non-symlink directory owned by the effective user with no group/other permissions (`0700`); the bound socket uses mode `0600`.
- Startup admits exact Aspen/Radicle profiles and binds the extension executable + profile BLAKE3 identity before accepting requests.
