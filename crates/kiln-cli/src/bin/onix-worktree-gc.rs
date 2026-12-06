//! Standalone `onix-worktree-gc` CLI binary.

fn main() -> std::process::ExitCode {
    onix_kiln_cli::ops_tools::worktree_gc::main_entry()
}
