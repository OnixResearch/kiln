# Isolated Native Radicle Reducer (`kiln-radicle-patch`)

Separate Cargo workspace pinning `radicle = 0.25.1` to isolate its native `sqlite` linkage from Kiln's root `rusqlite` workspace. No Radicle provider crate enters Kiln core.

## Toolchain & Verification

Pinned helper compiler cohort: **Rust 1.97.1** (`8bab26f4f`; upstream `radicle 0.25.1` fails under Rust 1.88 at `cob/identity.rs:506`).

```console
cargo +1.97.1 test --locked --offline --manifest-path tools/radicle-patch/Cargo.toml -- --nocapture
cargo +1.97.1 build --locked --offline --manifest-path tools/radicle-patch/Cargo.toml
nix build path:.#checks.x86_64-linux.radicle-mutation-native-fixtures --no-link -L --builders '' --option build-hook ''
```

Set `TMPDIR=/tmp KILN_RETAIN_RADICLE_FIXTURE=1` on the test command only to retain a disposable native fixture for local smoke checks; remove it afterward.

## Runtime CLI

```text
kiln-radicle-patch read STORAGE_ROOT REPOSITORY_ID PATCH_ID
kiln-radicle-patch read-issue STORAGE_ROOT REPOSITORY_ID ISSUE_ID
kiln-radicle-patch review STORAGE_ROOT REPOSITORY_ID PATCH_ID REVISION_ID accept|reject SUMMARY EXPECTED_HEADS_JSON
```

- `STORAGE_ROOT` uses the native layout (`STORAGE_ROOT/z...`, not `STORAGE_ROOT/rad:z...`).
- `review` reads `RADICLE_SIGNER_SEED` from the child environment (never argv) and requires explicit operator authority; never run against real identities in tests.
- Emits observation only: confers no Kiln review, CI, merge, or release authority.
