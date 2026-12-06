use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = onix_kiln_cli::gc_tools::underclass_review::run(&args);
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
