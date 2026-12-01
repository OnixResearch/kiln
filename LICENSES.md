# License map and third-party notices

Kiln is a mixed-license source tree. The workspace's `MIT OR Apache-2.0`
declaration is a default for Kiln-owned package source, **not** a license for
every dependency, imported file, integration, or compiled artifact. This notice
records scope; it does not replace the license texts, upstream notices, or
package-specific declarations.

## Kiln-owned source

- The Kiln packages under `crates/` that inherit `workspace.package.license`
  declare `MIT OR Apache-2.0`. Recipients may choose either license for that
  package's own source. See [LICENSE-MIT](LICENSE-MIT) and
  [LICENSE-APACHE](LICENSE-APACHE). Existing copyright notices remain unchanged.
- **Exception:** [`kiln-adapter-pijul`](crates/kiln-adapter-pijul/Cargo.toml)
  declares `GPL-2.0-only`. See [LICENSES/GPL-2.0.txt](LICENSES/GPL-2.0.txt).
- The permissive declaration on an adapter's own source does not relicense a
  linked dependency or establish the license of a combined executable. In
  particular, the Cairn, Patchgate, Mantle, Nix build, Nix-eval, Radicle, and GitHub adapters link Bounded Exec;
  the Valence adapter links `valence-core`; the Pijul adapter links Pijul
  libraries. Their dependency obligations must also be considered.

## Integration and imported-source map

| Component and scope | Public terms and retained notices |
| --- | --- |
| `kiln-adapter-pijul` and its linked Pijul cohort | Adapter: `GPL-2.0-only`. `libpijul` and the Pijul fixture-producing executable at `1.0.0-beta.11` declare `GPL-2.0-or-later`; `pijul-repository` at `1.0.0-beta.10` declares the legacy identifier `GPL-2.0`. That legacy spelling is not a grant of later-version rights. Other cohort members retain their individual upstream terms. See [the Pijul adapter documentation](docs/pijul-source-adapter.md) and [GPL version 2](LICENSES/GPL-2.0.txt). |
| Bounded Exec process libraries, revision `29dac88ecded94457572db3fdfaaaab95fa91525` | `bounded-exec` and `bounded-exec-core`: `AGPL-3.0-or-later`. Retained source and license: [`vendor/bounded-exec/`](vendor/bounded-exec/) and its [`LICENSE`](vendor/bounded-exec/LICENSE). These are linked Rust libraries, not merely an external executable. |
| UCAN observation-auth and implementation-authority cohort, revision `fca62a6ed6895689ff18112b497bc7a986516c20` | Vendored root `ucan` shell and `ucan-nostr`: `AGPL-3.0-or-later`; `ucan-core` and the immutable `verified-logic` snapshot: `MPL-2.0`. Retained license texts are in [`vendor/ucan/LICENSES/`](vendor/ucan/LICENSES/). The HTTP observation adapter and the Basalt authority adapter link this one cohort. |
| Basalt authority adapter and packaged policy, revision `fac0d7f1fd7ac936ca4d3f251f3287666e93d4bb` | `AGPL-3.0-or-later`. Retained source and license: [`vendor/basalt/`](vendor/basalt/) and its [`LICENSE`](vendor/basalt/LICENSE). The nested UCAN snapshot is omitted and its three path dependencies resolve to Kiln's single UCAN cohort. `kiln-adapter-basalt` links this source for implementation authority; combined artifacts are not permissive-only. |
| `detect-coding-agent` registry `0.1.1` (transitive through SecretSpec) | `EUPL-1.2 OR MIT OR Apache-2.0`; the MIT and Apache-2.0 options and all three upstream license texts are retained under [`vendor/detect-coding-agent/`](vendor/detect-coding-agent/). Kiln applies one metadata-only `rust-version` declaration change (1.91.0 to 1.88.0) and no source-code change; this patch grants no upstream support claim. |
| Cairn gate contract and authoritative evaluator, revision `317d3ff648f01a5ea1572e6126f4dd71bc7afa99`; gate executable, revision `15f00875562025e7ea7e0d1f4af24d1a2e2ac06f` | Linked `cairn-gate-contract` and `cairn-core`: `MIT OR Apache-2.0`. The gate-contract [package notices](vendor/cairn/crates/cairn-gate-contract/) and separate authoritative-evaluator [source and notices](vendor/cairn-verifier/) retain their exact producer provenance. The separately executed `cairn-cli` is `AGPL-3.0-or-later`. See [the Cairn adapter documentation](docs/cairn-gate.md) for the separate Bounded Exec linkage. |
| Lattice workflow contract and transport, revision `70496e67c7fd4a8b05914161a8e09de2759bebc8` | These imported packages declare `MIT`; their individual `LICENSE` files are retained under [`vendor/lattice/crates/lattice-workflow-contract/`](vendor/lattice/crates/lattice-workflow-contract/), including `transport/`. This describes the imported packages, not every component of Lattice. |
| Optional native unikernel guest | Separate artifact, not a library linked into Kiln core. Unikraft `a4c494e80141bd402961c7d96150dd218c79db37` has a BSD-3-Clause default with file-level exceptions and separately licensed build tools; ELF loader `0cd7a2b2c4d5ece85647c0c9903b50426e849420` carries BSD-3-Clause notices; libelf `c03d4ceb22a2b9e9799238f9c277a14284d313ad` retains its authors' per-file BSD grants, including two-clause grants. The guest output retains all three immutable source trees, including their license notices, under `share/unikernel-sources/`. Rust/musl and Go/static-glibc fixture binaries retain their own component terms; neither a successful build nor the kernel's package metadata establishes a blanket license for a combined fixture image. See [the native guest cohort](docs/hosted-ci.md#unikernel-tests-static-pie-no-shell-and-no-network). |
| Valence core, revision `220307a371e7bc4e3309447b09447d0fe6c4db5f` | Linked `valence-core`: `MPL-2.0`. Its [package license](vendor/valence/crates/valence-core/LICENSE) and upstream license material are retained in [`vendor/valence/`](vendor/valence/). The Kiln adapter's permissive declaration does not remove MPL obligations for covered files. |
| Artifact authentication core, imported transitively through Valence | `artifact-auth-core`: `MIT OR Apache-2.0`. Retained upstream license texts, [`NOTICE`](vendor/artifact/NOTICE), and [`provenance/SOURCE_GRANT.md`](vendor/artifact/provenance/SOURCE_GRANT.md) are in [`vendor/artifact/`](vendor/artifact/). Any source-grant scope remains exactly as recorded upstream; it is not a new grant for other imported material. |
| Mantle contract/fixture source, revision `d75158b00b080535f2ffea12430665ca3d57ea82` | The imported build-contract schema and fixtures retain Mantle's upstream AGPL license in [`vendor/mantle/LICENSE`](vendor/mantle/LICENSE); no Mantle Rust producer code is imported. This is distinct from the license of Kiln's own Mantle adapter source and its linked Bounded Exec dependency. |
| `kiln-nix-store` and its Nix format crates | Kiln-owned source inherits `MIT OR Apache-2.0`. It links Apache-2.0 `nix-derivation` 0.6.1, `nix-archive` 0.6.0 and `nix-narinfo` 0.4.0. No Snix GPL-3.0 crate is linked into Kiln; Mantle retains its vendored Snix data layer under AGPL-3.0-or-later. The format crates preserve Nix-native NAR/SHA-256/signature spellings and do not relicense Kiln's BLAKE3 identities. |
| `kiln-adapter-nix` and the separately executed Nix CLI | Kiln adapter source: `MIT OR Apache-2.0`; its linked Bounded Exec dependency is `AGPL-3.0-or-later`. The pinned Nix `2.34.8` executable is a separately executed program with its own `LGPL-2.1-or-later` terms. No Nix source or library is imported into Kiln. See [the Nix build adapter documentation](docs/nix-build-adapter.md). |
| `kiln-adapter-slurm` and separately executed Slurm CLI tools | Kiln adapter source: `MIT OR Apache-2.0`; its linked Bounded Exec dependency is `AGPL-3.0-or-later`, so combined artifacts are not permissive-only. Any operator-pinned `sbatch`, `squeue`, `scancel`, and optional `sacct` executables are separately executed programs retaining their own upstream Slurm terms (`GPL-2.0-or-later` with OpenSSL exception where applicable); no Slurm source or library is imported into Kiln. |
| `kiln-adapter-nix-eval` and stock `nix-eval-jobs` | Kiln adapter source: `MIT OR Apache-2.0`; linked Bounded Exec: `AGPL-3.0-or-later`. The separately executed stock evaluator at `NixOS/nix-eval-jobs@a0cd02231c58974a6b5aaa3712069b071047162e` declares `GPL-3.0`; retain that exact declaration rather than infer later-version rights. Its Nix libraries retain their own terms. The adapter does not link Nix libraries into Kiln core. See [the discovery adapter](docs/nix-eval-jobs-adapter.md). |
| Optional Onix discovery fixture and runtime cohort | Imported fixture: `AGPL-3.0-or-later` SPDX declaration. Separately executed evaluator: recorded `GPL-3.0`; fork: `LGPL-2.1-or-later`; vendored Nickel: `MIT`. Plugin and onixpkgs wrapper license status remains `NOASSERTION`, not an inferred permissive grant. See the exact provenance below. |
| Shared Git COB store, `onix-radicle-cob-git-store` version `0.2.0` | `MIT OR Apache-2.0`. Original [MIT](vendor/radicle-cob-git-store/LICENSE-MIT) and [Apache-2.0](vendor/radicle-cob-git-store/LICENSE-APACHE) texts are retained in the separate [`vendor/radicle-cob-git-store/`](vendor/radicle-cob-git-store/) import. |
| Vendored Radicle canonical computation, `heartwood-canonical` 0.1.0 from revision `71a91042d96bb994c4cd4311d85f5cd1a6311b4e` (crate `radicle` 0.25.1) | `MIT OR Apache-2.0`. The canonical algorithm files and the DID wrapper are upstream bytes with two fixture-dependent test modules removed; hand-written shims reproduce the upstream module paths without the sqlite-dependent node crate. [MIT](vendor/heartwood-canonical/LICENSE-MIT) and [Apache-2.0](vendor/heartwood-canonical/LICENSE-APACHE) texts are retained, and every derived file digest is recorded in [`vendor/heartwood-canonical.source.json`](vendor/heartwood-canonical.source.json). |
| GitHub service and exact-source job (`kiln-adapter-github`, `kiln-github-job`) | Kiln-owned source inherits `MIT OR Apache-2.0`; both mechanisms use linked Bounded Exec (`AGPL-3.0-or-later`), not just a separately executed tool. SecretSpec is separately executed under its own upstream terms. The adapter's permissive metadata is not a permissive-only license claim for the combined binaries. |
| Optional Iroh-hosted composition (`kiln-hosted`) | Kiln-owned source inherits `MIT OR Apache-2.0`. The binary links Bounded Exec (`AGPL-3.0-or-later`) directly and reuses `kiln-web-service` cache mechanisms, whose selected dependency graph includes the UCAN observation cohort (`AGPL-3.0-or-later` / `MPL-2.0`). Its combined artifact is not permissive-only. Iroh, cryptography and native dependencies retain their individual terms; operator-selected execution, fleet, source and payment programs retain their separate terms. Local qualification grants no distribution, merchant or production-activation authority. |
| `kiln-adapter-patchgate` and `kiln-patchgate-review` | Kiln-owned source inherits `MIT OR Apache-2.0`; linked Bounded Exec is `AGPL-3.0-or-later`, so combined artifacts are not permissive-only. Patchgate and its patched Pijul are separately installed executables, not linked libraries or default acquired sources. Operators must retain their selected package and runtime-closure notices; an executable hash is not a source-provenance or license grant. |
| Iroh workflow transport and `n0-computer` shell cohort (`iroh` `=1.5.0`, `iroh-util` `0.7.0`, `iroh-tickets` `1.0.0`, `iroh-mdns-address-lookup` `0.6.1`, `iroh-metrics` `1.0.3`, `n0-watcher` `1.0.1`, `bao-tree` `0.17.0`, `irpc` `1.0.0`, `iroh-gossip` `0.103.0`, `iroh-smol-kv` `0.5.0`, `rcan` `0.4.1`, dev-only `patchbay` `0.8.0`, opt-in `iroh-blobs` `0.105.0`, opt-in `hcloud` `0.27.0`, and `n0-qlog` `0.2.0`) | Kiln shell adapters and the listed `n0-computer` / `hcloud` crates declare `MIT OR Apache-2.0`; `n0-qlog` `0.2.0` (enabled via `iroh/qlog` with `zstd` off) declares `BSD-2-Clause`; imported Lattice workflow packages retain `MIT`. None of these crates are linked into `onix-kiln-core` (`#![no_std]`). Registry cryptography, QUIC, TLS and native dependencies retain their individual terms. The generated root lock binds the selected cohort; this row is not a permissive-only claim for every combined workspace artifact. |
| Property-based terminal/browser rail tool (Bombadil), revision `832faf4d953e2c56d1d901aca1bb2c3c3170221d` | Separately executed test tool: `MIT`. It observes the packaged `kiln-dashboard` binary under a pseudo terminal, offline HTML and the real disposable example console; it is never linked into a Kiln package. No Bombadil code, crate, or library enters the Kiln source tree or any Kiln artifact. See [the operator dashboard documentation](docs/observation-dashboard.md) and [live browser rail](docs/operator.md#property-based-browser-exploration). |
| Offline browser index | Kiln-owned browser source: `MIT OR Apache-2.0`. Pinned Subwayrat `rat-table` at `2e52b3150819a2365aaefd3dcf8bbd2a2fa2e901`: `MIT`, with pristine [LICENSE](vendor/subwayrat/LICENSE) and [LICENSING.md](vendor/subwayrat/LICENSING.md). Ratzilla 0.3.1: `MIT OR Apache-2.0`; the MIT option is retained. The isolated [Cargo.lock](web/dashboard-index/Cargo.lock) binds registry checksums. Original dependency notices are embedded in each catalog under **Browser index licenses** and retained in [the generated notice bundle](crates/kiln-dashboard/src/render/generated/rats-index-notices.txt). Archives omitting license files use the exact upstream-revision MIT texts under [`web/dashboard-index/notices/`](web/dashboard-index/notices/), with URLs in the generator and bundle. This metadata cohort includes build tools and optional dependency edges; it is not an assertion that every listed package is linked. |
| Read-only Herdr pane viewer (`web/herdr-viewer`, served by `kiln-web-service`) | Kiln-owned browser source: `MIT OR Apache-2.0`; its Rio wrapper manifests declare the upstream licenses. Pinned Rio `librio`, `rio-vt`, `rio-graphics`, `rio-fonts`, `rio-unicode` and `rio-grapheme-width` at `b13db0193c61c105b86e12b4ac6c6fc255cf0a36`: `MIT` (`rio-unicode`: `MIT OR Apache-2.0`; the MIT option is retained), with pristine [LICENSE](vendor/rio/LICENSE) and the WezTerm-derived [rio-grapheme-width LICENSE](vendor/rio/rio-grapheme-width/LICENSE). The isolated [Cargo.lock](web/herdr-viewer/Cargo.lock) binds registry checksums. Original dependency notices are retained in [the generated notice bundle](crates/kiln-web-service/src/generated/herdr-viewer-notices.txt) and served at `/herdr-viewer-notices.txt`. This metadata cohort includes build tools and optional dependency edges; it is not an assertion that every listed package is linked. |
| Live console icons: Lucide SVG data from GPUI Kit, revision `944803984cf0ba3111861d6e1aa9d6265c109ff9` (NAR `sha256-/w0H0zmgKPf+8aAFw3BOT8ifKl2xH+wdVKGEbSwXlRM=`) | Lucide icons: `ISC`; icons Lucide derives from Feather: `MIT`. The upstream notice is retained verbatim as [`crates/kiln-web-service/src/LICENSE-LUCIDE`](crates/kiln-web-service/src/LICENSE-LUCIDE), copied with the icon data by [`scripts/import-lucide-icons.sh`](scripts/import-lucide-icons.sh), which verifies the revision and NAR and records per-icon BLAKE3 values in the generated [`icons.js`](crates/kiln-web-service/src/icons.js). Only the reviewed names in [`icons.list`](crates/kiln-web-service/src/icons.list) are imported. GPUI Kit itself (`Apache-2.0`) supplies the semantic token names and design guidance the console follows; no GPUI Kit code or text is imported. |
| OnixOS pilot coordinator and worker (`kiln-onixos-pilot`, `kiln-onixos-worker`) | Kiln-owned source inherits `MIT OR Apache-2.0`. The coordinator links the UCAN observation cohort (`AGPL-3.0-or-later` / `MPL-2.0`); the worker links the Nix adapters and Bounded Exec (`AGPL-3.0-or-later`). Their combined artifacts are not permissive-only. The separately executed maintained Aspen/Lattice and Onix evaluator/plugin programs retain their own terms and exact source cohorts; the plugin wrapper's `NOASSERTION` remains unresolved. The selected OnixOS consumer and explicit shim substitution do not transfer a license grant to Kiln. |
| Radicle source-to-build controller (`kiln-radicle-ci`) | Kiln-owned source inherits `MIT OR Apache-2.0`. It links the existing pilot/UCAN observation cohort (`AGPL-3.0-or-later` / `MPL-2.0`) and source/status adapters; the existing project worker links the Nix adapters and Bounded Exec (`AGPL-3.0-or-later`). These combined executables are not permissive-only. Separately executed Radicle, SecretSpec, Aspen/Lattice and evaluator programs retain their own pinned terms. The isolated native source/status fixtures grant no production repository or signing authority. |
| Syntax highlighting core (`kiln-highlight`, linked by `kiln-web-service`) | Kiln-owned source inherits `MIT OR Apache-2.0`. Linked registry crates, all declaring `MIT`. The runtime is `tree-sitter` `0.26.13` (parser runtime, C library compiled by `cc`, WebAssembly feature off), `tree-sitter-highlight` `0.26.13` (capture-to-highlight event engine) and `tree-sitter-language` `0.1.7` (grammar ABI shim, selected by the lock file). The grammars, each a generated C parser with its upstream highlight queries, are `tree-sitter-rust` `0.24.2`, `tree-sitter-javascript` `0.25.0` (also supplies the JSX and TypeScript base queries), `tree-sitter-typescript` `0.23.2` (TypeScript and TSX), `tree-sitter-python` `0.25.0`, `tree-sitter-nix` `0.3.0`, `tree-sitter-nickel` `0.5.0`, `tree-sitter-toml-ng` `0.7.0`, `tree-sitter-json` `0.24.8`, `tree-sitter-yaml` `0.7.2`, `tree-sitter-css` `0.25.0`, `tree-sitter-html` `0.23.2`, `tree-sitter-bash` `0.25.1`, `tree-sitter-md` `0.5.4` (Markdown block and inline grammars), `tree-sitter-c` `0.24.2` and `tree-sitter-go` `0.25.0`. The `tree-sitter-nickel` crate ships but does not export its highlight query, so a copy is kept in [`crates/kiln-highlight/queries/nickel/highlights.scm`](crates/kiln-highlight/queries/nickel/highlights.scm). It credits its MIT origin and records Kiln's single change, the removal of `@spell` captures. The `tree-sitter-html`, `tree-sitter-json`, `tree-sitter-md`, `tree-sitter-nickel`, `tree-sitter-toml-ng` and `tree-sitter-typescript` archives declare `MIT` but contain no license file. Their upstream MIT notices are retained verbatim in [`LICENSES/tree-sitter-grammars/`](LICENSES/tree-sitter-grammars/), one `<crate>.LICENSE` per crate. Each was taken from the upstream `LICENSE` at the exact commit the crate archive records in `.cargo_vcs_info.json`: html `5a5ca855`, json `ee35a6eb`, markdown `41ff24a6`, nickel `e44d6784`, toml `64b56832`, typescript `f975a621`. |
| Calendar schedules time-zone database (`jiff` `=0.2.35` with `jiff-tzdb` `0.1.8`, linked by `kiln-web-service` and therefore `kiln-hosted`) | Both crates declare `Unlicense OR MIT`; the MIT option is retained. `jiff-tzdb` bundles the IANA Time Zone Database release `2026c`, which is in the public domain. Only the `std` and `tzdb-bundle-always` features are enabled, so schedules never read host zoneinfo or `TZ`. The exact pin and the root lock bind the bundled data; updating the time-zone data requires an explicit dependency review. |
| Isolated HTTP contract Drift CI tool, revision `dad4f398c10ca53298d2fec0586d834c8e85daf1` | `tools/http-contract-drift` is Kiln-owned `MIT OR Apache-2.0`, not a root workspace dependency or shipped service library. Linked Drift 0.2.0 declares `Apache-2.0` ([upstream LICENSE](https://github.com/oxidecomputer/drift/blob/dad4f398c10ca53298d2fec0586d834c8e85daf1/LICENSE)). Its locked transitive cohort declares `MIT OR Apache-2.0` (order/spelling varies): anyhow, equivalent, hashbrown, indexmap, itoa, openapiv3, proc-macro2, quote, regex, regex-automata, regex-syntax, serde, serde_core, serde_derive, serde_json, syn; `aho-corasick` and `memchr` declare `Unlicense OR MIT`; `unicode-ident` declares `(MIT OR Apache-2.0) AND Unicode-3.0`; `zmij` declares `MIT`. Exact versions and checksums are in [`tools/http-contract-drift/Cargo.lock`](tools/http-contract-drift/Cargo.lock). Preserve individual upstream notices if distributing this test executable. |

See [build source acquisition](docs/reference-pins.md#build-source-acquisition)
for exact import records and drift-refusing acquisition. Imported root Cargo
manifests preserve inherited package fields; they do not import or select all
upstream applications.

This is the scoped map for the integrations above, not an exhaustive inventory
of all registry dependencies, native libraries, Nix build inputs, or separately
installed provider programs. Their own license files and notices remain
applicable. Check the actual selected dependency graph and shipped contents,
including native code and any locally patched dependency source, when preparing
a source or binary distribution. Preserving an immutable upstream pin does not
waive obligations for modifications applied during a build.

## Optional Onix discovery provenance

The explicit `onix-nix-eval-v1` profile does not relicense stock discovery or
change the workspace default. Its sources are acquired separately through
[`runtime/onix-eval-cohort/flake.nix`](runtime/onix-eval-cohort/flake.nix) and its
generated lock, including the exact onixpkgs SSH review-source input. Default
core/workspace builds and stock discovery do not acquire that optional cohort.
Kiln runs the evaluator as a process; it does not import the evaluator/fork
libraries into core. Bounded Exec remains linked into the Kiln adapter under
its AGPL terms regardless of the selected external evaluator.

| Exact source and scope | Observed/recorded declaration and limit |
|---|---|
| OnixOS `fixtures/kiln-wasm-discovery/flake.nix`, imported verbatim at [`runtime/onix-eval-cohort/jobset/flake.nix`](runtime/onix-eval-cohort/jobset/flake.nix) | The file declares `SPDX-License-Identifier: AGPL-3.0-or-later`. Its dedicated immutable source commit and original Git-object path/content identity are retained in [`jobset.source.json`](runtime/onix-eval-cohort/jobset.source.json). This imported producer file is not covered by Kiln's permissive workspace default, nor is this declaration a license finding for all of OnixOS. |
| Evaluator `NixOS/nix-eval-jobs@9f1553afabd95f9f59951f5c946e86005af7196a`, package version `2.36.4` | The selected package/manifest records `GPL-3.0`. Preserve this spelling; this notice does not invent a later-version grant. The package applies two measured fork-2.36 source patches recorded in [`manifest.nix`](runtime/onix-eval-cohort/manifest.nix); distributing a modified executable requires assessing its actual corresponding-source and notice obligations. |
| Evaluator-linked fork `onixcomputer/nix@f93f28ad9dce007baae13aa461c16abf656d1171` | The selected provenance records `LGPL-2.1-or-later`. The seven measured `libnix*.so.2.36.0` files belong to the evaluator closure, not the independently built OnixOS CLI closure. This is not an exhaustive license inventory of native/transitive libraries. |
| Plugin `onixcomputer/onix-wasm@54bf09574c42a21f9f38dc7e01bc44440e6fbc07` | Its pinned [`nickel-plugin/Cargo.toml`](https://github.com/onixcomputer/onix-wasm/blob/54bf09574c42a21f9f38dc7e01bc44440e6fbc07/nickel-plugin/Cargo.toml) declares package name/version and dependencies but no package license. The manifest deliberately records `NOASSERTION (plugin wrapper); vendored Nickel MIT`. Vendored Nickel's MIT terms do not establish a license grant for the wrapper or the entire WASM artifact. |
| Nickel WASM vendor `brittonr/nickel-wasm@5de51b8976cf6a35ae8d026a4f28916df5f259fa`, based on `nickel-lang/nickel@1320a983e6c3d1e2fb53dd2464b084b4903b1426` | Its pinned [`Cargo.toml`](https://github.com/brittonr/nickel-wasm/blob/5de51b8976cf6a35ae8d026a4f28916df5f259fa/Cargo.toml) declares workspace version `1.17.0` and `license = "MIT"`. The retained fixture identifies both producer revisions and the optional lock pins the vendor source. Preserve upstream license/copyright material and separately assess all actual shipped dependencies. |
| Package wrapper `OnixResearch/onixpkgs@3bdf51c00947ffd6b8bd3355ff83509a03752042` | The manifest records `NOASSERTION (package wrapper); evaluator GPL-3.0`. A package's evaluator license does not establish the wrapper's license. This is a review-source pin, not a production release or evidence of publication to main/Radicle. |

`NOASSERTION` means no wrapper grant is asserted by this notice. It is not public
domain, permissive licensing, a compatibility determination, or authorization
to redistribute an otherwise unlicensed component. Resolve missing grants and
preserve applicable license texts/notices before distribution. Exact hashes,
successful pure discovery, and owner approval of a bounded source-review
exercise do not supply additional license rights or establish release readiness.

## External programs, linked libraries, and combined outputs

Invoking an independently installed executable through its documented process
protocol is different from incorporating a library into a compiled program.
For example, the Cairn CLI is invoked as a process, while the Bounded Exec
process mechanism is linked into the Kiln adapter. Calling that linked library
a process boundary does not remove its AGPL terms. Distributing an external
executable still requires satisfying that executable's own license obligations;
a process boundary is not a blanket license exception either.

For GPL/AGPL-covered distributions, assess the applicable notices, license
copies, corresponding source, and other conditions for the actual work being
conveyed. AGPL also has requirements for modified covered programs that support
remote network interaction; consult section 13 of the license. For MPL-covered
files, preserve the notices and meet the covered-source availability and other
conditions when distributing source or executable forms. These summaries are
not substitutes for the license texts.

Do not assume that the GPL-2.0-only Pijul integration and AGPL-3.0-or-later
integrations can be combined under one license. This notice does not certify
license compatibility of every workspace artifact or grant additional
permissions. It also does **not** relicense unrelated permissive packages,
require whole-repository relicensing, or assert a ban on public source
publication. Assess each distributed combination under its applicable terms.

## Owner-specific source reuse

The Cairn integration documentation records OnixResearch owner-authorized
source reuse for Bounded Exec. That grant does **not** change Bounded Exec's
public `AGPL-3.0-or-later` license, cover third-party material, or apply to other
recipients. Public recipients must not infer a permissive exception from
Kiln's workspace declaration, the adapter's metadata, this notice, or that
owner-specific authorization.

## Prospective owned-dependency licensing

The operator selected `AGPL-3.0-or-later` for new owned-source releases of the
dependencies below, including their reusable cores, contracts, schemas, owned
templates, fixtures, and policy. Each producer owns its authoritative license
map and preparation checks. Kiln maintainers own the selected dependency
inventory and the boundary between preparation and exact consumed revisions.

| Owning repository | Selected dependency scope |
| --- | --- |
| Artifact (`onix-artifact`) | Authentication/binding packages and transitive imported authentication core |
| Aspen/Molten | Standalone host runtime and native service composition |
| Basalt | Transitive runtime policy dependency |
| Bounded Exec | Linked process shell and core |
| Cairn | Gate contract, runtime core, and selected build-tool inputs |
| ChaosControl | Runtime snapshot descriptor |
| Choregraph | Runtime branchable history |
| Content Identity Core | Transitive runtime content identity |
| Durable File Publication | Standalone runtime publication mechanism |
| Kamacite | Runtime interchange core and exact optional build profile |
| Lattice | Workflow contract and Unix transport |
| Mantle | Imported build contract and fixtures |
| Nickel Export | Transitive optional build-tool input |
| Octet | Optional source gate and its historical Slotcar inputs |
| Radicle COB Git Store | Separately imported shared store |
| Schema Identity Core | Runtime schema identities |
| Schema Migration Core | Runtime schema migration decisions |
| Trellis | Original owner of the verified-logic snapshot carried by UCAN |
| UCAN | Runtime capability library and its immutable verified-logic import |
| Valence | Linked evidence core |

This is prospective source preparation, **not** a relabeling of the earlier
revisions in the integration map above. Existing MIT, Apache, MPL, and
multilicensing grants remain valid, including previously granted byte-identical
content. Third-party notices and immutable imported snapshots retain their
original terms. Kiln's current source imports, locks, package licenses, and
runtime cohorts are unchanged; moving a consumer to a future AGPL release needs
its own exact-revision, compatibility, and combined-output review.

The historical Slotcar commits `2f8213a88781d9d38bb81319d06a50805d48ccd3` and
`b18a547801dfebaa5ee3e748e3ebefed1a66cb17` are present in Octet's source history;
Octet's README identifies Slotcar as its historical name. They do not identify a
separate missing implementation owner. Historical URLs still need their own
acquisition evidence.

All twenty selected owners now have local prospective AGPL source preparation:
fifteen producer changes and five owners that already declared AGPL. Trellis's
full-policy admission repair preserves all pre-existing obligations, and its
licensing, packaging, native gates, Verus and coverage checks passed locally.
Its licensing change remains open because native accepted-spec sync rejects
pre-existing multiple requirement IDs per block; no broader legacy migration or
archive was performed. Producer Nix check groups remain blocked on store
installation, and Lattice's retained Rats source identity and notice review
remain open. Those failures are not passes and are not repaired here.

These producer prerequisites are **not** a requirement to migrate Kiln's
unchanged source imports to new AGPL releases before publishing Kiln source.
Kiln imports only Lattice's workflow contract and transport, not its Rats
snapshot. Trellis is a nested source of the separately pinned UCAN runtime
cohort, not a vendored Kiln source import. A separately authorized producer
remote is not required to redistribute the already imported shared COB store
under its retained public grant. None of these distinctions certifies rights
for a future producer release, standalone runtime closure, or combined binary.

The [current-source review](.cairn/archive/1970-01-01-prepare-owned-dependencies-agpl/evidence/current-source-review.json)
records retained grants, notices and the applicability of each prerequisite.
The [producer verification receipt](.cairn/archive/1970-01-01-prepare-owned-dependencies-agpl/evidence/final-verification.json)
and [executed command record](.cairn/archive/1970-01-01-prepare-owned-dependencies-agpl/evidence/commands.json)
retain the actual target roots and all observed failures. An exact Kiln source
candidate still needs its own anonymous acquisition, privacy/rights and
distribution-scope review. This inventory does not prove copyright title,
third-party permission, AGPL compliance of every shipped combination, or
authority to publish.

## Included license texts and provenance

- [LICENSES/GPL-2.0.txt](LICENSES/GPL-2.0.txt) is the verbatim GPL version 2 text retrieved
  from the Free Software Foundation's official
  [`https://ftp.gnu.org/gnu/Licenses/gpl-2.0.txt`](https://ftp.gnu.org/gnu/Licenses/gpl-2.0.txt).
  SHA-256: `edaef632cbb643e4e7a221717a6c441a4c1a7c918e6e4d56debc3d8739b233f6`.
- [LICENSES/AGPL-3.0.txt](LICENSES/AGPL-3.0.txt) is copied verbatim from Bounded Exec's
  `LICENSE` at revision `29dac88ecded94457572db3fdfaaaab95fa91525`, also retained
  as [`vendor/bounded-exec/LICENSE`](vendor/bounded-exec/LICENSE).
  SHA-256: `0d96a4ff68ad6d4b6f1f30f713b18d5184912ba8dd389f86aa7710db079abcb0`.
  Including version 3's text does not remove an upstream `-or-later` grant.
- [`crates/kiln-web-service/src/LICENSE-LUCIDE`](crates/kiln-web-service/src/LICENSE-LUCIDE)
  is copied verbatim from GPUI Kit's `crates/assets/LICENSE-LUCIDE` at revision
  `944803984cf0ba3111861d6e1aa9d6265c109ff9`: the Lucide `ISC` license and the
  `MIT` license for Feather-derived icons. BLAKE3:
  `4cbed411668ae712051c977557e5773629bffbec77559ba1de1b6cedb39b0702`.
- The MPL-2.0 text and imported permissive license texts are retained with the
  relevant imports linked above. Preserve all applicable upstream copyright,
  attribution, `NOTICE`, license, and provenance files when copying imports.

No new copyright attribution, exception, or relicensing grant is created by
this map. Package-specific license notices and the applicable license terms
control; inclusion in this repository is not a replacement for them.
