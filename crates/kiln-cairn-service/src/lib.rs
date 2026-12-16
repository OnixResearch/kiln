//! Cairn lifecycle authoring, workspace views, implementation campaigns,
//! lattice authoring, work/inbox COBs, and inventory projections extracted from
//! `kiln-web-service`.

#![forbid(unsafe_code)]

pub mod cairn_authoring;
pub mod cairn_workspace;
pub mod governance_fabric;
pub mod implementation_campaign;
pub mod inventory;
pub use inventory::campaign_projection;
pub mod inventory_collection;
pub mod lattice_authoring;
pub mod source_auth;
pub mod source_materialize;
pub mod work;

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::{Path, PathBuf};

    use kiln_ci_core::inventory::InventoryProfile;

    pub(crate) fn producer_fixtures_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/inventory/producers")
    }

    pub(crate) fn producer_profile() -> Result<InventoryProfile, String> {
        let path = producer_fixtures_dir().join("profile.json");
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub(crate) fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
        std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
        for entry in std::fs::read_dir(from).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let target = to.join(entry.file_name());
            if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
                copy_tree(&entry.path(), &target)?;
            } else {
                std::fs::copy(entry.path(), target).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
}
