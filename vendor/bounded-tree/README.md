# bounded-tree

`bounded-tree` provides product-neutral, bounded filesystem-tree mechanics for the OnixResearch stack.

The workspace contains two crates:

- `bounded-tree-core` is a `no_std + alloc` functional core.
- `bounded-tree-cap` is a Unix capability shell for caller-opened directories.

## Mechanism boundary

The core validates caller-supplied tree observations and produces deterministic plans. The capability shell observes and copies trees through caller-opened directory capabilities.

The repository owns these mechanics:

- explicit entry, depth, path, file-byte, total-byte, and symlink-target limits
- deterministic path ordering and tree-shape validation
- explicit symlink rejection or internal-link preservation
- phase-ordered copy plans
- bounded, no-follow observation and source revalidation
- BLAKE3 member-content facts

Consumers retain these functions:

- root opening, authorization, and capability lifetime
- product manifests and root-digest profiles
- archive formats and mode normalization
- atomic publication, durability, rollback, and recovery
- evidence meaning, lifecycle decisions, deployment, and release policy

A successful tree observation does not prove an atomic filesystem snapshot. A successful copy does not prove root authorization, publication durability, or product correctness.

See [`docs/mechanism-boundary.md`](docs/mechanism-boundary.md) and [`docs/source-provenance.md`](docs/source-provenance.md) for scope and provenance.

## Development environment

This repository uses [Devenv](https://devenv.sh/). It does not use a repository-owned development flake.

```sh
devenv shell
devenv test
octet-deny-all
```

The Octet command must promote every lint from the pinned Octet deny-all catalog to an error. Warning-level and workspace-wide disabled lint settings are forbidden.

## Upstream

Radicle is the canonical upstream:

```text
rad:zqhtZvsteJhxCJE96dMAZSZ9y1PX
```

The native Git transport is `rad://zqhtZvsteJhxCJE96dMAZSZ9y1PX`.

GitHub is not an admitted `bounded-tree` source or fallback.

## License

This repository uses `AGPL-3.0-or-later`. The initial mechanism design adapts reviewed AGPL-licensed Mantle source.

## References

- [Mantle](../mantle), release tree planning and capability-based tree operations.
- [OnixOS](../onixos), artifact ingress and logical tree identity consumers.
- [Cairn](../cairn), bounded archive scanning consumer.
- [ChaosControl](../chaoscontrol), deterministic initrd tree consumer.
- [Cap Root](../cap-root), lexical capability-relative path admission.
- [Octet](../octet), strict Tiger Style and source-policy checks.
- [Universal Weave](https://github.com/transkatgirl/universal-weave/tree/4e793545dca359f4f1806c74efe395eefa5affbe), iterative tree and DAG validation reference. `bounded-tree` adopts no dependency or mutable document model from it.
