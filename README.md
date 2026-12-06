# Kiln

Kiln is the **OnixResearch AI Software Factory control plane**: multi-machine agent fleet coordination (`kiln-fleet` + Herdr + swarms), deterministic exact-revision CI gating (`onix-kiln-core` + Nix/Lattice/Aspen/Mantle), and `jj`/Cairn/Code-Review delivery backed by pure `#![no_std]` + `alloc` cores.

| Item | State |
| --- | --- |
| Version | `0.1.0`; no tagged release yet |
| Status | Self-hosted, active development; no production or hostile-isolation qualification claimed |
| License | Dual-licensed `MIT OR Apache-2.0` ([LICENSE-MIT](LICENSE-MIT) / [LICENSE-APACHE](LICENSE-APACHE)); third-party notices in [LICENSES.md](LICENSES.md) |
| Canonical source | Radicle `rad:z2wsvXm5S2sJGvuV1k5JHiwi1PbKE`; GitHub projection at `https://github.com/OnixResearch/kiln` |

## Quick start

```console
nix develop path:$PWD
cargo test --locked -p kiln-conformance
cargo test --locked --workspace
cargo run --locked -p onix-kiln-cli -- demo
```

Initialize and run a local single-config workspace (`kiln.json`, schema `kiln.factory-workspace.v1`):

```console
cargo run --locked -p onix-kiln-cli -- init --repo /path/to/repo --out /tmp/my-kiln
cargo run --locked -p onix-kiln-cli -- doctor --config /tmp/my-kiln/kiln.json
cargo run --locked -p onix-kiln-cli -- check --config /tmp/my-kiln/kiln.json
cargo run --locked -p onix-kiln-cli -- serve --config /tmp/my-kiln/kiln.json
```

Primary binaries: `kiln` (`onix-kiln-cli`), `kiln-web-service`, `kiln-fleet`, `kiln-implementer` (`kiln-adapter-github`), and `kiln-dashboard`.

`Cargo.toml` `default-members` selects the live Factory tier and keeps experimental adapters (`kiln-adapter-slurm`, `kiln-adapter-tangled`, `kiln-adapter-gitea`) in `workspace.members` for explicit `-p` / `--workspace` runs. All crate DAG boundaries, `#![no_std]` purity, adapter tiers, and lint invariants are enforced mechanically by `crates/kiln-conformance/`.

## Documentation & policies

- [Operator runbooks & docs index](docs/README.md)
- [Contributing](CONTRIBUTING.md)
- [Security policy](SECURITY.md)
- [License map](LICENSES.md)
- [Code of conduct](CODE_OF_CONDUCT.md)
- [Changelog](CHANGELOG.md)
