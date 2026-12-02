//! Off-by-default local baseline of the shared projected-workspace corpus
//! (#78). Materializes every projection of the frozen corpus through the
//! projected materializer in a temporary directory and writes a
//! `kiln.workspace-baseline.receipt.v2` receipt. It contacts no provider and
//! changes no default.
//!
//! ```console
//! cargo run -p kiln-web-service --example workspace-baseline -- \
//!     --corpus fixtures/workspace-corpus/corpus.json --out receipt.json
//! ```
#[path = "workspacebaseline/mod.rs"]
mod harness;

use std::io::Write;

fn arguments(args: &[String]) -> Result<(String, String), String> {
    match args {
        [corpus_flag, corpus, out_flag, out]
            if corpus_flag == "--corpus" && out_flag == "--out" =>
        {
            Ok((corpus.clone(), out.clone()))
        }
        _ => Err("usage: workspace-baseline --corpus CORPUS.json --out RECEIPT.json".into()),
    }
}

fn run(args: &[String]) -> harness::Result {
    let (corpus_path, out_path) = arguments(args)?;
    let metadata = std::fs::symlink_metadata(&corpus_path)?;
    if !metadata.is_file() || metadata.len() > harness::MAX_CORPUS_BYTES {
        return Err("the corpus must be a bounded ordinary file".into());
    }
    let scratch = tempfile::tempdir()?;
    let receipt = harness::run(&std::fs::read(&corpus_path)?, scratch.path())?;
    let mut bytes = serde_json::to_vec_pretty(&receipt)?;
    bytes.push(b'\n');
    // A retained receipt is never overwritten.
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&out_path)?
        .write_all(&bytes)?;
    for check in &receipt.checks {
        let outcome = match &check.result {
            harness::Outcome::Passed { .. } => "passed",
            harness::Outcome::Failed { .. } => "failed",
        };
        println!("{}: {outcome}", check.check);
    }
    Ok(())
}

#[allow(
    unknown_lints,
    ambient_env,
    reason = "the binary composition root captures argv once before pure argument admission"
)]
fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("workspace-baseline: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
