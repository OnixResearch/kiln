# Agent Notes

- Use `jj` for version control. Do not edit `flake.lock` manually or push without an explicit request.
- Never run Radicle mutation or publication commands without explicit operator authority.
- No Python or POSIX: zero .py/.sh files, python/sh/bash shebangs, POSIX coreutils, or std::os::unix in portable tools. Use Rust, Nushell (.nu), Nickel, or Nix.

## Operational Invariants & Gate Check Playbook

### Kiln Claim Hygiene
- Cap simultaneous open claims to at most **6** per holder.
- Use plain-English `--purpose` strings (avoid long CamelCase tokens that trip the secret screen).
- Pass lease duration with `--lease-minutes N` (never `--ttl`).
- Always scope claims explicitly with `--scope "<target> <path>"` (narrow units preferred over `.`).
- Release claims deterministically on completion or handoff via `kiln-fleet release --claim <ID> --fence <N>`.

### Gate Suite
Run all required gate suites before committing changes to `kiln-fleet` or `kiln-fleet-core`:
- `cargo test -p kiln-fleet-core`
- `cargo test -p kiln-fleet --lib rollout_plan`
- `cargo test -p kiln-fleet --lib verify`
- `cargo test -p kiln-fleet --lib rollout_loop`
- `cargo test -p kiln-fleet --test rpcregistry`
- `cargo test -p kiln-fleet --test authority_coverage`
- `rustfmt --edition 2024 --check` on every touched `.rs` file

### Disk Hygiene
- Always isolate Rust build artifacts to temporary storage with `CARGO_TARGET_DIR=/tmp/... CARGO_INCREMENTAL=0 TMPDIR=/tmp`.
- Delete temporary target directories on exit (`rm -rf /tmp/...`) so root/worktree disks stay clean.
