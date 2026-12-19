//! Pure-Rust GC scoring, decision logging, Underclass review, and workflow helpers.

pub mod decision_log;
pub mod quality_ratchet;
pub mod score;
pub mod score_lexer;
pub mod underclass_review;
pub mod util;
pub mod wf;
pub mod wf_arena;
pub mod wf_arena_verify;
pub mod wf_blast_unslop;
pub mod wf_comment_audit;
pub mod wf_gc_slice;
pub mod wf_gc_stages;
pub mod wf_hillclimb;
pub mod wf_vein_org;

/// Run one `gc_tools` binary entry point with CLI arguments (excluding argv[0]).
#[must_use]
pub fn run_cli(entry: fn(&[String]) -> i32) -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = entry(&args);
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}
