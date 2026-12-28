# Campaign

Campaign is a set of deterministic Rust libraries that tell a consumer what candidate to try next, when to wait, and when to stop. Campaign does not execute the work.

Start with the [consumer contract](docs/CONTRACT.md), then run the [public checks](#build-and-test). See the [generated assurance status](docs/STATUS.md) for source coverage and available evidence.

## The three answers

- **Try this one.**
- **Wait.** Some options don't have a score yet, earlier picks haven't reported back, or too many picks are already running.
- **Stop.** Nothing is left to try, the budget is spent, a limit was reached, or the program asked to stop.

## How a run goes

1. The program gives Campaign options to try and a score for each. Options without a score, or that would go over budget, are skipped.
2. Campaign picks one. The settings decide how. It can always take the top score. The default takes the top score about 9 times in 10 and a random option about 1 time in 10, so it doesn't keep chasing the same idea. The program supplies the random number; Campaign never makes up its own.
3. The pick is written to a permanent log. The program may run it only after that write is safely saved. Campaign provides the check for that: `ControlSession` in `campaign-choregraph` keeps the program's view of the log and accepts the next state only once the program shows the write was saved.
4. The program runs it and reports what happened: where it got to and anything it found. If a result is lost, for example because the run crashed, the program closes the pick as unknown.
5. Repeat. Along the way, the program can add options, rescore them, retire ones it no longer wants, and prune the list down to the best-scored ones.

## Why the log matters

- **Same log, same decisions.** After a crash, replaying the log rebuilds exactly the state Campaign had.
- **One writer wins.** Every write names the version of the log it builds on. If someone else wrote first, the write is refused.
- **Hard limits.** Picks, log entries, and budgets all have caps, so a run can't go on forever. The default settings allow up to 32,768 options and 32,768 picks. They are set so that rebuilding the most expensive default-sized log we measured takes about half a minute in a release build.

## Advisors

A program can let an advisor steer a run. An advisor is anything that proposes what to do next, such as an AI campaign manager. Campaign never talks to the advisor; the program does.

1. The program sets up a mandate: how many options the advisor sees at once, and what it may do, with a cap on each. The choices are adding options, scoring them, rescoring them, retiring them, pruning the list, and stopping the run. The default mandate allows all of them.
2. Campaign gives the program a brief: a fixed-size summary of the current state. Options without a score come first, then the best-scored ones.
3. The program shows the brief to its advisor and turns the answer into a proposal tied to that brief.
4. Campaign checks the whole proposal and refuses all of it if something is wrong. That covers a log that has moved on since the brief, an action the mandate doesn't allow, an action over its cap, or an option the advisor wasn't shown. Otherwise Campaign turns the proposal into ordinary log entries, plus a receipt that ties them to the advice.
5. The program saves the entries like any others. Replaying the log never needs the advisor.

The advisor's receipt also lists what it doesn't claim: that the advice was good, or that the named advisor really wrote it.

## What it doesn't do

Campaign doesn't run anything, save files, read the clock, or decide whether a finding is a real bug. The program using it does all of that. The log itself belongs to Choregraph; Campaign only decides what goes into it.

Every receipt Campaign issues lists what it does not claim, such as that the search was complete, that a run succeeded, or that a finding is correct.

## Pilots

Two pilots run Campaign's test kit, and both must make exactly the same decisions:

- an example adapter in this repository, shaped like the Animus agent framework;
- ChaosControl, which tests virtual machines by injecting faults. An adoption branch moves its explorer onto Campaign.

## What's in the repo

| Path | What it is |
|---|---|
| `crates/campaign-core` | The decision maker. It has no file, network, clock, or randomness access. |
| `crates/campaign-choregraph` | Turns decisions into log entries and checks the log when it is read back. The log is a branch in [Choregraph](https://github.com/OnixResearch/choregraph/tree/b3e08e19750f53bdbcae970cdf58a47a791ed20b) history. |
| `crates/campaign-conformance` | The test kit: 80 checks a program runs to prove it is hooked up correctly, and a separate set of advisor checks. |
| `crates/campaign-profile` | Loads the settings. |
| `config/` | The settings, written in Nickel: limits, how to pick, how to prune, when to stop, and what an advisor may do. |
| `tools/campaign-infra-checker` | A rule checker that keeps the decision code free of side effects and product-specific code. |
| `provenance/` | Where outside code and ideas came from. |
| `.cairn/` | Requirements and design records. |

## Words in the code

| Plain word | In the code |
|---|---|
| option | candidate |
| score | guidance (integer ranks) |
| pick | selection |
| answer | `NextDecision`: `Select`, `Wait`, or `Stop` |
| log | a Choregraph history branch |
| log entry | control event (`CampaignControlEvent`) |
| random number | `EntropyTicket` |
| settings | profile |
| what an advisor may do | mandate (`AdvisoryMandate`) |
| the summary an advisor reads | brief (`AdvisoryBrief`) |
| an advisor's answer | proposal (`AdvisoryProposal`) |
| the program's handle on the log | `ControlSession` |
| a refused request | `CampaignError`; `name()` gives just the kind of refusal, without details, and the test kit records that |

Start reading at `crates/campaign-conformance/src/harness/`, which runs the whole loop. For the API docs, run `cargo doc --workspace --no-deps --open`; the `campaign-core` crate docs walk through one complete run as a tested example.

## Build and test

Install [rustup](https://rustup.rs/) and use the pinned Rust toolchain, including `wasm32-unknown-unknown` and the std-less `x86_64-unknown-none` target. Public checks need Python 3, BLAKE3 and Nickel 1.17.0. With `jq` and Nix flakes enabled:

```sh
pkgs=$(jq -er '.nodes as $n | $n[$n.root.inputs.nixpkgs].locked.rev' flake.lock)
nix shell "github:NixOS/nixpkgs/$pkgs#nickel" "github:NixOS/nixpkgs/$pkgs#b3sum" \
  -c sh scripts/check-public.sh fast
nix shell "github:NixOS/nixpkgs/$pkgs#nickel" "github:NixOS/nixpkgs/$pkgs#cargo-deny" "github:NixOS/nixpkgs/$pkgs#b3sum" \
  -c sh scripts/check-public.sh full
```

The fast tier checks formatting, the contract, the target builds, reproducible properties and a conformance sample. Full adds all workspace tests (including doctests), Clippy, dependency boundaries and supply-chain policy. The [public workflow](.github/workflows/public.yml) retains run evidence and schedules model, adequacy and search measurements when hosted Actions are enabled.

The complete gate is `nix flake check -L --no-update-lock-file`, also available as `sh scripts/check-public.sh full --private-overlay`. Its pinned Cairn and Octet inputs need the private Cairn, Octet, Slotcar and Valence repositories, plus SSH-only `onix-artifact`, `mantle` and `bounded-exec` sources. Those inputs are never required for the public tier. The public Cairn and Octet exports are not substitutes for the pinned private revisions.

For independent dependency review, open `nix shell "github:NixOS/nixpkgs/$pkgs#cargo-vet"`, run `cargo fetch --locked`, then `cargo vet --locked --frozen --cargo-arg=--locked --no-registry-suggestions`. Unmet criteria are a review backlog: inspect the pinned crate with `cargo vet inspect CRATE VERSION` or `cargo vet diff CRATE OLD NEW`; certify only criteria actually reviewed. Review the exact Choregraph Git revision separately; registry attestations do not cover it.

Run a synthetic policy comparison with `sh scripts/evaluate-search.sh target/search-evidence`. Those results measure the declared synthetic workloads, not external consumer parity or qualification of a new default. The [status page](docs/STATUS.md) distinguishes measured results from missing evidence.

## Get the source

The main repository is on Radicle as `rad:z2scC9MCm3pxk9mX4FEidRKabQ5LN`. Clone it from a public seed:

```sh
git clone https://seed.radicle.garden/z2scC9MCm3pxk9mX4FEidRKabQ5LN.git campaign
```

`Cargo.toml` names this seed as the repository address. ChaosControl's pins still name a `git.onix.computer` address for this repository, which doesn't serve anonymous clones right now.

[OnixResearch/campaign](https://github.com/OnixResearch/campaign) on GitHub is a one-time snapshot of revision `9148295a07e3`, without history. It doesn't get later changes. [`provenance/GITHUB-PUBLICATION.md`](provenance/GITHUB-PUBLICATION.md) records how it was made and checked.

## Where things came from

[`provenance/sources.ncl`](provenance/sources.ncl) lists every outside source Campaign depends on, copies, or learned from, with exact versions and licenses:

- one code dependency: Choregraph's `choregraph-history` crate at `b3e08e19750f53bdbcae970cdf58a47a791ed20b`;
- five Cairn policy files, copied byte for byte;
- ten sources used only as references, with no code copied from them.

[`provenance/consumers.ncl`](provenance/consumers.ncl) records the two pilots.

[`config/contracts.ncl`](config/contracts.ncl) holds the Choregraph, Octet, and Cairn revisions and the repository address. The infrastructure checker fails when a checked copy disagrees: `Cargo.toml`, `Cargo.lock`, `flake.nix`, `flake.lock`, `.pre-commit-config.yaml`, `cairn-policy/source-manifest.ncl`, and the source inventory. To move a pin, run `sh scripts/bump-pin.sh <choregraph|octet|cairn> <full revision>` from the repository root. It rewrites the files that name the pin, regenerates the Nickel exports, and prints what it leaves to you: lock refreshes, hashes, and new evidence records.

## License

Campaign is licensed under [`AGPL-3.0-or-later`](LICENSE). [`NOTICE`](NOTICE) explains what that covers. The Choregraph dependency, the copied Cairn policy files, and crates from crates.io keep their own licenses.

Earlier versions were released under `MIT OR Apache-2.0`. [`LICENSE-MIT`](LICENSE-MIT) and [`LICENSE-APACHE`](LICENSE-APACHE) keep those texts. They cover only content released under them before, not new contributions.
