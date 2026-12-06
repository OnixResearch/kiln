//! Standalone `kiln-hot-ship` CLI binary.

fn main() -> std::process::ExitCode {
    onix_kiln_cli::ops_tools::hot_ship::main_entry()
}
