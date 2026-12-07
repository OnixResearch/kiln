//! Reviewed entry-point classification, `kiln.implementation-authority-coverage.v2`.
//!
//! Every `Implementer` public function, `kiln-implementer` CLI subcommand,
//! fleet API route and web campaign control route has at least one row. The
//! `authority_coverage` integration test of `kiln-implementer` scans those
//! sources and fails when an entry point has no row, a row names a missing
//! entry point, a `Protected` row does not reach its operation's authority
//! check, or a non-authority row reaches one.
//!
//! Classes, as applied here:
//! - `Protected(op)`: admits a fresh exact `op` invocation before its effect.
//! - `Reconcile(op)`: a fence-checked record of the progress or outcome of
//!   the attempt whose effect `op` admitted (worker run lifecycle under
//!   `Dispatch`, verifier lifecycle under `VerificationAdmit`, provider
//!   receipts under `PublicationPublish`). It starts no new external effect;
//!   where it adopts a provider outcome it presents a fresh invocation for
//!   the original effect identity.
//! - `ObservationOnly`: reads state; confers and consumes no authority. The
//!   `Implementer` readers that go through the shared ledger transaction
//!   (`work`, `attempts`, `attempt`, `plan_feedback`, `authorize_current`,
//!   `active_work`, `dispatch_plan`, `dispatch_requires_recovery`,
//!   `dispatch_reservation`, `swarm_snapshots`, `metrics` and the receipt
//!   readers) save the work and attempt documents back unchanged in an
//!   immediate transaction, bumping their row versions. Their closures only
//!   read (`&self` ledger methods), so the write re-serializes the loaded
//!   values: no attempt phase, lease, fence or claim changes, and authority
//!   decisions live in the separate authority state file they never open.
//! - `OperatorConfig`: composition, source intake, admission and fleet ledger
//!   maintenance, durable intents that cause no external effect, and CLI
//!   records or settlements that check no authority. The deployment
//!   authenticates these outside implementation authority; the effect an
//!   intent prepares is admitted at its own boundary.
//!
//! An entry point loads the holder seeds of the operations its `Protected`
//! and `Reconcile` rows name ([`super::entry_point_roles`]), so a row names
//! an operation only when the entry point checks it.

mod api;
mod cli;
mod core;
mod fleet;

pub(super) const OPEN_LEDGER: &str = "crates/kiln-implementer/src/open_ledger.rs";
pub(super) const WORK_ADMISSION: &str = "crates/kiln-implementer/src/work_admission.rs";
pub(super) const CLAIM_DISPATCH: &str = "crates/kiln-implementer/src/claim_dispatch.rs";
pub(super) const ATTEMPT_OUTCOMES: &str = "crates/kiln-implementer/src/attempt_outcomes.rs";
pub(super) const OPERATOR_RECORDS: &str = "crates/kiln-implementer/src/operator_records.rs";
pub(super) const ADMISSION: &str = "crates/kiln-implementer/src/admission.rs";
pub(super) const CONFIG: &str = "crates/kiln-implementer/src/authority_config.rs";
pub(super) const CAMPAIGN: &str = "crates/kiln-implementer/src/campaign_consumer.rs";
pub(super) const FLEET_CLAIMS: &str = "crates/kiln-implementer/src/fleet/claims.rs";
pub(super) const FLEET_MACHINES: &str = "crates/kiln-implementer/src/fleet/machines.rs";
pub(super) const FLEET_SWARMS: &str = "crates/kiln-implementer/src/fleet/swarms.rs";
pub(super) const FLEET_STATE_API: &str = "crates/kiln-implementer/src/fleet/state_api.rs";
pub(super) const FLEET_NORMALIZED_API: &str = "crates/kiln-implementer/src/fleet/normalized_api.rs";
pub(super) const PLACEMENT: &str = "crates/kiln-implementer/src/placement.rs";
pub(super) const HOST_OWNER: &str = "crates/kiln-implementer/src/host_owner.rs";
pub(super) const NATIVE: &str = "crates/kiln-implementer/src/native_publication.rs";
pub(super) const EFFECTS: &str = "crates/kiln-implementer/src/publication_effects.rs";
pub(super) const STACK: &str = "crates/kiln-implementer/src/stack_publication.rs";
/// Path of the `kiln-implementer` CLI, whose subcommands are entry points.
pub const IMPLEMENTER_CLI: &str = "crates/kiln-adapter-github/src/bin/implementer.rs";
/// Path of the fleet API, whose `METHOD /v1/...` routes are entry points.
pub const FLEET_API: &str = "crates/kiln-fleet/src/api.rs";
pub(super) const CONTROLS: &str = "crates/kiln-web-service/src/campaign_controls.rs";

pub(super) const fn protected(
    path: &'static str,
    item: &'static str,
    operation: kiln_ci_core::authority_types::ProtectedOperation,
) -> super::catalog::EntryPoint {
    super::catalog::EntryPoint {
        path,
        item,
        class: super::catalog::EntryClass::Protected(operation),
    }
}

pub(super) const fn reconcile(
    path: &'static str,
    item: &'static str,
    operation: kiln_ci_core::authority_types::ProtectedOperation,
) -> super::catalog::EntryPoint {
    super::catalog::EntryPoint {
        path,
        item,
        class: super::catalog::EntryClass::Reconcile(operation),
    }
}

pub(super) const fn observe(path: &'static str, item: &'static str) -> super::catalog::EntryPoint {
    super::catalog::EntryPoint {
        path,
        item,
        class: super::catalog::EntryClass::ObservationOnly,
    }
}

pub(super) const fn operator(path: &'static str, item: &'static str) -> super::catalog::EntryPoint {
    super::catalog::EntryPoint {
        path,
        item,
        class: super::catalog::EntryClass::OperatorConfig,
    }
}

const ENTRY_COUNT: usize =
    core::ENTRIES.len() + fleet::ENTRIES.len() + cli::ENTRIES.len() + api::ENTRIES.len();

const SENTINEL_ENTRY: super::catalog::EntryPoint = observe("", "");

const fn copy_slice<'a>(
    mut dst: &'a mut [super::catalog::EntryPoint],
    mut src: &[super::catalog::EntryPoint],
) -> &'a mut [super::catalog::EntryPoint] {
    while let Some((first_src, rest_src)) = src.split_first() {
        let current = dst;
        match current.split_first_mut() {
            Some((first_dst, rest_dst)) => {
                *first_dst = *first_src;
                dst = rest_dst;
            }
            None => return &mut [],
        }
        src = rest_src;
    }
    dst
}

const fn assemble_entries() -> [super::catalog::EntryPoint; ENTRY_COUNT] {
    let mut table = [SENTINEL_ENTRY; ENTRY_COUNT];
    let rest = copy_slice(&mut table, core::ENTRIES);
    let rest = copy_slice(rest, fleet::ENTRIES);
    let rest = copy_slice(rest, cli::ENTRIES);
    let _ = copy_slice(rest, api::ENTRIES);
    table
}

const ENTRY_TABLE: [super::catalog::EntryPoint; ENTRY_COUNT] = assemble_entries();

/// Every reviewed externally reachable entry point and its authority class.
pub const ENTRY_POINTS: &[super::catalog::EntryPoint] = &ENTRY_TABLE;
