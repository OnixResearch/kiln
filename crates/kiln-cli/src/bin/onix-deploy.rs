//! Standalone `onix-deploy` CLI binary.

fn main() -> std::process::ExitCode {
    onix_kiln_cli::ops_tools::deploy::main_entry()
}
