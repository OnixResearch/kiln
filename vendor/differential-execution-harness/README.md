# differential-execution-harness

`differential-execution-harness` owns product-neutral execution cases, backend adapters, normalized observations, pairwise comparison, and identity-bound replay artifacts.

Agreement establishes parity only. It does not prove correctness or identify the faulty backend after divergence.

## Status

This repository is experimental.

The first implementation provides:

- a `no_std` functional core for identity, admission, comparison, replay, property generation, source selection, and accelerator launch policy;
- a standard-library shell with an application-owned backend adapter port and bounded observation sink;
- positive and negative semantic test-class admission;
- an optional ChaosControl-bound recorded observation adapter;
- one typed Rust/LLVM `gfx1036` intake compared with an independent CPU set-value adapter.

The checked GPU intake is recorded. The opt-in operator can execute its exact AMD artifact again, but the default test suite does not require a GPU.

## Source

The canonical public Radicle repository is `rad:z2pbwQ4Zd52M4oC1W9bLT3nQem9ay`.

The first reviewed implementation object is `0055d580b73b49eb3c8e360db6ee676d914cd0a4`.

Publication establishes source identity and bounded network availability. It does not prove implementation correctness, consumer compatibility, or release eligibility.

## Architecture

`crates/differential-execution-core` owns deterministic domain meaning. It performs no file, process, network, clock, VM, backend, or fault effect.

`crates/differential-execution-harness` owns adapter execution and orchestration. Concrete adapters enter through `BackendAdapter`.

The core reports agreement or unattributed divergence. Only an exact external oracle fixture can classify correctness for its bound case.

## GPU intake

The source of truth is:

`evidence/rust-gpu-offload-intake/receipt.ncl`

The checked JSON export is:

`evidence/rust-gpu-offload-intake/generated/receipt.json`

The intake binds Rust, LLVM, runtime, target, source, intermediate artifact, executable, profile, case, and backend identities.

One local `gfx1036` run does not establish universal GPU safety, correctness, portability, performance, or production readiness.

## Live AMD pilot

`live-amd-pilot` verifies the admitted executable, `libomptarget`, device probe, and HSA runtime identities. It then runs a bounded device probe, a mandatory-offload positive case, and an invalid-device case.

The probe must report one complete HSA GPU agent. Matching AMD diagnostics bind OpenMP device `0` to that observed execution path. This evidence does not authenticate hardware or classify correctness.

The operator requires explicit receipt, executable, working-directory, `libomptarget`, device-probe, HSA-runtime, profile-output, and runtime-library inputs. See `evidence/rust-gpu-offload-live/README.md` for the checked invocation and receipt.

The default test suite uses pure diagnostic fixtures and negative shell tests. It does not execute GPU hardware.

## Vulkan compute pilot

`live-vulkan-pilot` runs a dedicated Vulkan worker through Bounded Exec. The shell binds the worker, C source, GLSL source, SPIR-V, compiler, headers, loader, ICD manifest, ICD library, physical-device UUID, driver UUID, queue, memory, dispatch, and process identities.

The checked live profile uses Mesa RADV on the local AMD device. It rejects implicit layers, software devices, translated implementations, device ambiguity, queue mismatch, missing barriers, artifact drift, timeout, truncation, and malformed output.

The checked integer case produced CPU/Vulkan `Agreement` with `Unattributed` correctness. See `evidence/vulkan-compute/README.md` for the exact invocation and non-claims.

The default test suite validates stored evidence and pure worker fixtures. It does not require a Vulkan device.

## Tenstorrent Blackhole pilot

`live-tenstorrent-pilot` uses a dedicated TT-Metal worker and TT-SMI probe through Bounded Exec. The Rust shell owns source, runtime, device, firmware, sysfs, cache, generated ELF, watcher, process, completion, close, and receipt admission.

The first profile selects device `0`, PCI BDF `0000:01:00.0`, one Blackhole `p150a`, slow dispatch, one core, and one exact `uint32_t` value.

The live integer case produced CPU/Blackhole `Agreement` with `Unattributed` correctness. The worker confirmed completion and device close without claiming reset.

See `evidence/tenstorrent-blackhole/README.md` for the exact command, cache rules, receipt, recovery boundary, and non-claims.

## Deterministic accelerator corpus

The pure core defines three bounded wrapping-`u32` workloads: a five-point stencil, tiled matrix multiplication, and ordered reduction.

The corpus binds exact rules, dimensions, inputs, output shapes, and values. The shell provides CPU and submitted-backend adapters over the existing comparison boundary.

The typed source is `evidence/deterministic-corpus/corpus.ncl`. Its checked JSON export is `evidence/deterministic-corpus/generated/corpus.json`.

`live-vulkan-corpus` executes each workload in a separate bounded process with a separate SPIR-V module. The checked RADV run produced three `Agreement` results with `Unattributed` correctness.

`live-amd-corpus` executes each workload in a separate mandatory-offload process with a fresh runtime profile. The checked `gfx1036` run also produced three `Agreement` results with `Unattributed` correctness.

See `evidence/vulkan-corpus/README.md` and `evidence/amd-corpus/README.md` for exact artifacts, inputs, outputs, execution paths, receipt fields, and non-claims. Tenstorrent corpus execution remains separate.

## Verification

```text
cargo test --workspace --all-targets --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo check -p differential-execution-core --target wasm32-unknown-unknown
nix run .#octet-deny-all -- --workspace -- --all-targets --all-features
nix build .#vulkan-worker --no-link -L
nix build .#vulkan-corpus-worker --no-link -L
nix build .#checks.x86_64-linux.vulkan-corpus-receipt --no-link -L
nix build .#tenstorrent-worker --no-link -L
nix build .#checks.x86_64-linux.tenstorrent-blackhole-request --no-link -L
nix build .#checks.x86_64-linux.tenstorrent-blackhole-receipt --no-link -L
nix flake check -L
```

## License

MIT. See `LICENSE`.

## References

- [Qip](https://github.com/royalicing/qip) — portable independent oracle and parity-before-performance reference for `.cairn/changes/add-portable-content-oracles/`. No dependency or source is adopted. An immutable reference pin remains a prerequisite.

- [Bounded Exec](https://git.onix.computer/z2CpqLFpdP36fZXYUK5ZNWxMibpCo.git) — bounded child-process mechanics at revision `29dac88ecded94457572db3fdfaaaab95fa91525`.
- [ChaosControl](https://github.com/OnixResearch/chaoscontrol) — deterministic fault and replay adapter reference.
- [Aspen](https://github.com/OnixResearch/aspen) — Wasmtime execution and normalized runtime outcome reference.
- [Ambient](https://github.com/OnixResearch/ambient) — interpreter and compiled-backend pilot.
- [tenstorrent.nix](https://github.com/OnixResearch/tenstorrent.nix) — pinned TT-Metal, TT-SMI, driver, compiler, runtime, and license package authority at revision `b2baf4daf8a033feeb8ef1aa64aa72ce91f1e7c0`.
