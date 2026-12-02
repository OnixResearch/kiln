//! Off-by-default review-queue wait fixture (#61). Runs one frozen synthetic
//! load through the real review queue in every declared mode and writes a
//! `kiln.review-queue-wait.receipt.v1` receipt. It never runs inside a
//! service and changes no admission, queue or budget default.
//!
//! ```console
//! cargo run -p kiln-web-service --example review-queue-wait -- \
//!     --load fixtures/review-queue-wait/load.json --out receipt.json
//! ```
#[path = "reviewqueuewait/mod.rs"]
mod harness;

use std::io::Write;

/// Largest load file the fixture reads.
const MAX_LOAD_BYTES: u64 = 64 * 1024;

fn arguments(args: &[String]) -> Result<(String, String), String> {
    match args {
        [load_flag, load, out_flag, out] if load_flag == "--load" && out_flag == "--out" => {
            Ok((load.clone(), out.clone()))
        }
        _ => Err("usage: review-queue-wait --load LOAD.json --out RECEIPT.json".into()),
    }
}

fn run(args: &[String]) -> harness::Result {
    let (load_path, out_path) = arguments(args)?;
    let metadata = std::fs::symlink_metadata(&load_path)?;
    if !metadata.is_file() || metadata.len() > MAX_LOAD_BYTES {
        return Err("the load must be a bounded ordinary file".into());
    }
    let (load, identity) =
        kiln_web_service::code_review::queue_wait::Load::admit(&std::fs::read(&load_path)?)?;
    let receipt =
        kiln_web_service::code_review::queue_wait::Receipt::new(&load, harness::run(&load)?)?;
    let mut bytes = serde_json::to_vec_pretty(&receipt)?;
    bytes.push(b'\n');
    // A retained receipt is never overwritten.
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&out_path)?
        .write_all(&bytes)?;
    if let kiln_web_service::code_review::queue_wait::Measurement::Measured { value } =
        &receipt.series.review_queue_wait.measurement
    {
        for arm in &value.arms {
            let counts = arm.summary.outcomes;
            println!(
                "{:?}: submitted {}, waiting {}, rejected {}, expired {}, failed {}, unknown {}, cancelled {}",
                arm.mode.mode,
                counts.submitted,
                counts.waiting,
                counts.rejected,
                counts.expired,
                counts.failed,
                counts.unknown,
                counts.cancelled
            );
        }
    }
    println!("load {identity}; receipt {out_path}");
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
            eprintln!("review-queue-wait: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
