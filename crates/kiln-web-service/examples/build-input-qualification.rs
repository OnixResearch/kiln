//! Off-by-default build-input qualification of the projected-build corpus
//! (#77). Plans every case, materializes the planned views in a temporary
//! directory and writes a `kiln.build-input.qualification.receipt.v1`
//! receipt. With `--execute`, each planned Cargo command also runs in its
//! attempt overlay under a cleared environment, using `KILN_CARGO_EXE` or
//! `cargo` on `PATH`. It contacts no provider and changes no default.
//!
//! ```console
//! cargo run -p kiln-web-service --example build-input-qualification -- \
//!     --corpus fixtures/build-inputs/corpus.json --out receipt.json --execute
//! ```
#[path = "buildinputs/mod.rs"]
mod harness;

use std::io::Write;

struct Arguments {
    corpus: String,
    out: String,
    is_execute: bool,
}

struct EnvCapture {
    args: Vec<String>,
    cargo_exe: Option<std::ffi::OsString>,
    path: Option<std::ffi::OsString>,
}

fn arguments(args: &[String]) -> Result<Arguments, String> {
    let (rest, is_execute) = match args {
        [rest @ .., flag] if flag == "--execute" => (rest, true),
        rest => (rest, false),
    };
    match rest {
        [corpus_flag, corpus, out_flag, out]
            if corpus_flag == "--corpus" && out_flag == "--out" =>
        {
            Ok(Arguments {
                corpus: corpus.clone(),
                out: out.clone(),
                is_execute,
            })
        }
        _ => Err(
            "usage: build-input-qualification --corpus CORPUS.json --out RECEIPT.json [--execute]"
                .into(),
        ),
    }
}

fn cargo_path(env: &EnvCapture) -> Result<(std::path::PathBuf, &std::ffi::OsStr), String> {
    let path = env.path.as_deref().ok_or("PATH is unset")?;
    if let Some(cargo) = &env.cargo_exe {
        return Ok((std::path::PathBuf::from(cargo), path));
    }
    let cargo =
        harness::on_path(path, "cargo").ok_or_else(|| "cargo is not on PATH".to_string())?;
    Ok((cargo, path))
}

fn run(env: &EnvCapture) -> harness::Result {
    let arguments = arguments(&env.args)?;
    let metadata = std::fs::symlink_metadata(&arguments.corpus)?;
    if !metadata.is_file() || metadata.len() > harness::MAX_CORPUS_BYTES {
        return Err("the corpus must be a bounded ordinary file".into());
    }
    let resolved = if arguments.is_execute {
        Some(cargo_path(env)?)
    } else {
        None
    };
    let toolchain = resolved
        .as_ref()
        .map(|(cargo, path)| harness::ToolchainInput {
            cargo: cargo.as_path(),
            path,
        });
    let scratch = tempfile::tempdir()?;
    let receipt = harness::run(
        &std::fs::read(&arguments.corpus)?,
        scratch.path(),
        toolchain,
    )?;
    let mut bytes = serde_json::to_vec_pretty(&receipt)?;
    bytes.push(b'\n');
    // A retained receipt is never overwritten.
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&arguments.out)?
        .write_all(&bytes)?;
    for case in &receipt.cases {
        let plan = match &case.plan {
            harness::PlanRecord::Planned { .. } => "planned",
            harness::PlanRecord::Refused { .. } => "refused",
        };
        let execution = match &case.execution {
            harness::Execution::Passed { .. } => "passed",
            harness::Execution::Failed { .. } => "failed",
            harness::Execution::TimedOut => "timed out",
            harness::Execution::NotRun { .. } => "not run",
        };
        println!("{}: {plan}, {execution}", case.id);
        if matches!(case.execution, harness::Execution::Failed { .. }) {
            let log = scratch
                .path()
                .join(harness::LOG_DIRECTORY)
                .join(format!("{}.log", case.id));
            let text = std::fs::read_to_string(log).unwrap_or_default();
            for line in text.lines().filter(|line| line.starts_with("error")) {
                println!("  {line}");
            }
        }
    }
    Ok(())
}

#[allow(
    unknown_lints,
    ambient_env,
    reason = "the binary composition root captures argv once before pure argument admission"
)]
fn main() -> std::process::ExitCode {
    let env = EnvCapture {
        args: std::env::args().skip(1).collect(),
        cargo_exe: std::env::var_os("KILN_CARGO_EXE"),
        path: std::env::var_os("PATH"),
    };
    match run(&env) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("build-input-qualification: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
