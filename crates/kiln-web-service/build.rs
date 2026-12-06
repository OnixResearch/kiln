//! Expose the canonical workspace root path to integration tests.

fn main() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(std::path::Path::parent)
        .unwrap_or(manifest_dir);
    let canonical =
        std::fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
    println!(
        "cargo:rustc-env=KILN_WORKSPACE_ROOT={}",
        canonical.display()
    );
    println!("cargo:rerun-if-changed=build.rs");
}
