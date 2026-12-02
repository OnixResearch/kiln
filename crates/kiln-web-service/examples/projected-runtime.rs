//! Off-by-default qualification of projected workspaces in the restricted
//! runtime (#77, #78, #79).
//!
//! For each case of the two-project Cargo corpus and the two-project Nix
//! corpus it commits the corpus to a temporary Git repository, admits one
//! local scripted work, claims it, resolves, plans, materializes and routes
//! the case's projected workspace for the claimed attempt, binds it through
//! `kiln-implementation-fixture bind-execution --projected-workspace-route`
//! and dispatches it through `kiln-lattice-dispatch` to the real Lattice
//! binary under the operator's `kiln.implementation-authority-config.v1`
//! (C1), which must select a verified profile with `projection_enabled`: a
//! projected dispatch never runs under the local-operator profile, and the
//! harness refuses to start under any other configuration. The worker
//! program is a probe placed in the Nix store: inside Lattice's bubblewrap
//! sandbox it tries every confinement negative, runs the case's planned
//! command, writes the shared edit through its route and reports each
//! observation on stdout, which Lattice retains. The harness then captures
//! the overlay, derives the projected candidate facts and writes a
//! `kiln.projected-runtime.receipt.v2` receipt; a case qualifies only when
//! every probe it sent reports exactly its expected outcome. Before the real
//! dispatch, requests that differ from the route, and the same request under
//! the local-operator profile, are refused by the dispatcher. No model is
//! contacted: the broker reaches only a local endpoint that answers HTTP 400.
//!
//! ```console
//! nix develop -c cargo run -p kiln-web-service --example projected-runtime -- \
//!     --lattice /nix/store/...-lattice-0.1.0/bin/lattice \
//!     --dispatch target/debug/kiln-lattice-dispatch \
//!     --fixture target/debug/kiln-implementation-fixture \
//!     --authority-config /etc/kiln/implementation-authority.json \
//!     --bwrap /nix/store/...-bubblewrap/bin/bwrap --socat /nix/store/...-socat/bin/socat \
//!     --shell /nix/store/...-bash/bin/bash --nix /nix/store/...-nix/bin/nix \
//!     --scratch /var/tmp/projected-runtime --out receipt.json
//! ```
// r[impl kiln.source.projection.runtime]
// r[impl kiln.source.projection.runtime.scenario.qualified]
// r[impl kiln.source.projection.runtime.scenario.confined]
#[path = "projectedruntime/mod.rs"]
mod runtime;

#[allow(
    unknown_lints,
    ambient_env,
    reason = "the binary composition root captures argv once before pure argument admission"
)]
fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path_env = std::env::var("PATH").ok();
    match runtime::run(&args, path_env.as_deref()) {
        Ok(is_passed) if is_passed => std::process::ExitCode::SUCCESS,
        Ok(_) => {
            eprintln!("projected-runtime: a case did not qualify; see the receipt");
            std::process::ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("projected-runtime: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
