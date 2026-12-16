mod archive;
pub mod delta;
mod local;
mod mapping;
mod profile;
pub mod residual;

pub use delta::PijulDeltaBridge;
pub use local::LocalPijulAdapter;
pub use mapping::{discover_channels, resolve_and_acquire};
pub use profile::{
    PINNED_FORMAT_COHORT, PINNED_LIBPIJUL_LICENSE, PINNED_LIBPIJUL_SOURCE_REVISION,
    PINNED_LIBPIJUL_VERSION, PINNED_PIJUL_LICENSE, PINNED_PIJUL_SOURCE_REVISION,
    PINNED_PIJUL_VERSION, PINNED_PLATFORM, PINNED_PROFILE_ID, PINNED_REPOSITORY_ADAPTER_LICENSE,
    PINNED_REPOSITORY_ADAPTER_SOURCE_REVISION, PINNED_REPOSITORY_ADAPTER_VERSION,
    PijulSourceProfile, admit_profile, profile_has_forbidden_authority,
};
pub use residual::{
    COMMIT_DERIVATION_DRV_DOMAIN, MAX_PATCH_HASH_BYTES, MAX_RESIDUAL_PATCHES,
    MAX_RESIDUAL_TOUCHED_PATHS, MAX_TOUCHED_PATH_BYTES, PIJUL_RESIDUAL_MODE,
    PIJUL_RESIDUAL_RECIPE_DOMAIN, PIJUL_RESIDUAL_SCHEMA, PIJUL_TOOL_CLOSURE_DOMAIN,
    PijulResidualDerivation, PijulResidualError, PijulResidualPatch,
    default_pijul_tool_closure_digest, emit_pijul_residual_derivation,
    emit_pijul_residual_from_recorded_changes,
};

#[cfg(all(test, target_arch = "x86_64", target_os = "linux"))]
mod tests;
