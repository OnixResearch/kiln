//! Expose the canonical workspace root path and embed shared `kiln-dashboard` CSS
//! via a compact generated Rust module so `include_bytes!` never emits `..` or
//! absolute outside-crate diagnostic spans under `cargo-octet`.

#[allow(
    unknown_lints,
    ambient_env,
    reason = "Cargo build script reads OUT_DIR once to emit generated stylesheet constants"
)]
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

    let dashboard_dir = canonical.join("crates/kiln-dashboard/src/render");
    let identity_path = dashboard_dir.join("identity.css");
    let catalog_path = dashboard_dir.join("catalog.css");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", identity_path.display());
    println!("cargo:rerun-if-changed={}", catalog_path.display());

    if let Some(out_dir) = std::env::var_os("OUT_DIR") {
        let identity = std::fs::read(&identity_path).unwrap_or_else(|_| Vec::new());
        let catalog = std::fs::read(&catalog_path).unwrap_or_else(|_| Vec::new());
        let generated = format!(
            "pub(crate) const IDENTITY_CSS: &[u8] = &{identity:?};\npub(crate) const CATALOG_CSS: &[u8] = &{catalog:?};\n"
        );
        let out_path = std::path::Path::new(&out_dir).join("dashboard_css.rs");
        if std::fs::write(&out_path, generated).is_err() {
            println!("cargo:warning=failed writing dashboard_css.rs");
        }
    }
}
