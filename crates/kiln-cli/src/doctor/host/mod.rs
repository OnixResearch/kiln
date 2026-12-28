//! Remote/local host forensic diagnostics (`kiln doctor host <host>`).
//!
//! Follows Functional Core / Imperative Shell (FCIS):
//! - **Pure core** ([`types`], [`cli_and_probe`], [`eval_system`], [`eval_claims`], [`render`]):
//!   CLI parsing, single-SSH probe script generation, structured parsing of probe output
//!   and `/v1/claims`, 5-section forensic evaluation, human-readable and JSON rendering.
//! - **Imperative shell** ([`runner`]): executing the single SSH (or local `sh`) probe and
//!   fetching `/v1/claims` via `ureq`.

mod cli_and_probe;
mod eval_claims;
mod eval_system;
mod render;
mod runner;
mod types;

#[cfg(test)]
mod tests;

pub(crate) use self::cli_and_probe::parse_host_args;
pub(crate) use self::runner::run_host;
pub(crate) use self::types::{HOST_USAGE, HostArgs};
#[cfg(test)]
use self::{
    cli_and_probe::{build_ssh_probe_script, normalize_claims_url, resolve_claims_url},
    eval_system::{evaluate_probe_output, parse_human_size},
    render::{exit_code_for_host, format_bytes, render_host_report_json, render_host_report_text},
    types::{HostDiagnoseReport, Severity, SeverityCounts},
};
