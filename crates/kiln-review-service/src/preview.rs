//! Opt-in exact artifact previews. No function in this module changes CI evidence.
//! The local consumer uses an existing, content-pinned TryNix engine, never its
//! unrestricted package picker or build path.
//! r[impl kiln.preview.runtime]
pub mod cohort;
pub mod engine;
pub mod nix;
pub mod observation;
pub mod retention;
pub mod service;

use kiln_ci_core::{
    build::{BuildEffectPlan, BuildEvaluationObservation},
    preview::{PreviewBinding, PreviewDescriptor, admit_preview},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

pub(crate) fn validate_owner_controlled_path(
    path: &Path,
    expect_dir: bool,
    max_file_bytes: Option<u64>,
    unavailable_err: &'static str,
    owner_err: &'static str,
) -> Result<PathBuf, String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(path).map_err(|_| unavailable_err)?;
    let kind_ok = if expect_dir {
        metadata.is_dir()
    } else {
        metadata.is_file()
    };
    let size_ok = max_file_bytes.is_none_or(|limit| metadata.len() <= limit);
    if !kind_ok
        || metadata.file_type().is_symlink()
        || !size_ok
        || metadata.uid() != ::nix::unistd::geteuid().as_raw()
        || metadata.mode() & 0o022 != 0
    {
        return Err(owner_err.into());
    }
    path.canonicalize().map_err(|_| unavailable_err.into())
}

pub(crate) fn hash_json_with_domain(
    domain: &[u8],
    value: &impl Serialize,
) -> Result<String, String> {
    struct HashWriter(blake3::Hasher);
    impl std::io::Write for HashWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = HashWriter(blake3::Hasher::new());
    writer.0.update(domain);
    serde_json::to_writer(&mut writer, value).map_err(|e| e.to_string())?;
    Ok(writer.0.finalize().to_hex().to_string())
}
/// A preview may follow only the review core's selected run, never an earlier
/// successful run that was superseded by a later failure or incomplete run.
pub fn selected_successful_ci_run<'a>(
    selected_run: Option<&str>,
    facts: &'a [kiln_review_core::change_review::CiFact],
    project: &str,
    repository: &str,
    revision: &str,
) -> Option<&'a str> {
    let selected_run = selected_run.filter(|run_id| !run_id.is_empty())?;
    facts
        .iter()
        .find(|fact| fact.run_id == selected_run)
        .filter(|fact| {
            fact.project == project
                && fact.repository == repository
                && fact.revision == revision
                && fact.success
                && fact.terminal
                && fact.full_run
                && fact.clean
        })
        .map(|fact| fact.run_id.as_str())
}

pub const MAX_REQUEST_BYTES: u64 = 2 * 1024 * 1024;

/// Trusted shell input, not a browser request. The build records must come from
/// the canonical admitted build journal; importing JSON does not establish that
/// provenance. The real review consumer additionally matches canonical CI facts.
#[derive(Clone, Debug)]
pub struct PreviewRequest {
    pub plan: BuildEffectPlan,
    pub observation: BuildEvaluationObservation,
    pub descriptor: PreviewDescriptor,
}

/// Machine export of typed preview policy plus one exact product selection.
/// Runtime-only composition of canonical evidence and independent operator policy.
#[derive(Clone, Debug)]
pub struct PreviewProduction {
    pub plan: BuildEffectPlan,
    pub observation: BuildEvaluationObservation,
    pub current: PreviewBinding,
    pub selection: PreviewSelection,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewSelection {
    pub root_path: String,
    pub executable: String,
    pub arguments: Vec<String>,
    pub trust_identity: kiln_types::ContentId,
    pub public_keys: Vec<String>,
    pub limits: kiln_ci_core::preview::PreviewLimits,
}

pub fn enforce_policy(
    descriptor: &PreviewDescriptor,
    policy: &PreviewSelection,
) -> Result<(), String> {
    if descriptor.root_path != policy.root_path
        || descriptor.executable != policy.executable
        || descriptor.arguments != policy.arguments
        || descriptor.trust_identity != policy.trust_identity
        || descriptor.public_keys != policy.public_keys
        || descriptor.limits != policy.limits
    {
        return Err("preview_policy_mismatch: descriptor differs from independently selected operator trust/runtime policy".into());
    }
    Ok(())
}

/// Real producer for already-built exact Nix products. It observes only the
/// runtime closure, checks canonical build bindings and signatures, then exports
/// verified NARs transiently to prove the descriptor is locally executable.
pub fn produce(
    input: PreviewProduction,
    engine: &engine::EngineBundle,
    nix: &nix::NativeNix,
    scratch: &Path,
    now: u64,
) -> Result<PreviewRequest, String> {
    let PreviewProduction {
        plan,
        observation,
        current,
        selection,
    } = input;
    let closure = nix.runtime_members(&selection.root_path, scratch)?;
    let descriptor = PreviewDescriptor {
        version: kiln_ci_core::preview::PREVIEW_VERSION,
        binding: current.clone(),
        platform: plan.platform.clone(),
        root_path: selection.root_path,
        executable: selection.executable,
        arguments: selection.arguments,
        closure,
        closure_complete: true,
        engine: engine.capabilities()?,
        trust_identity: selection.trust_identity,
        public_keys: selection.public_keys,
        issued_at: now,
        limits: selection.limits,
    };
    let request = PreviewRequest {
        plan,
        observation,
        descriptor,
    };
    admit(&request, &current, engine, now)?;
    let verified = retention::create(
        scratch,
        "verification",
        request.descriptor.limits.expires_at,
    )?;
    nix.export(&request.descriptor, verified.path())?;
    kiln_ci_core::preview::validate_descriptor(&request.descriptor, service::now()?)
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    Ok(request)
}

pub fn read_json<T: serde::de::DeserializeOwned>(
    path: &Path,
    maximum_bytes: u64,
) -> Result<T, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() > maximum_bytes {
        return Err("preview_input_exhausted".into());
    }
    let mut bytes = Vec::new();
    file.take(maximum_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > maximum_bytes {
        return Err("preview_input_exhausted".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

pub(crate) fn admit(
    request: &PreviewRequest,
    current: &PreviewBinding,
    engine: &engine::EngineBundle,
    now: u64,
) -> Result<String, String> {
    let selected = engine.capabilities()?;
    let identity = admit_preview(
        &request.plan,
        &request.observation,
        current,
        &request.descriptor,
        &selected,
        now,
    )
    .map_err(|e| format!("{}: {}", e.code, e.message))?;
    nix::verify_product_path(&request.descriptor)?;
    Ok(identity.as_str().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn operator_policy_is_independent_of_descriptor_supplied_keys()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = "/nix/store/00000000000000000000000000000000-cli";
        let id = "a".repeat(64);
        let mut d: PreviewDescriptor = serde_json::from_value(serde_json::json!({
            "version":1,"binding":{"project":"p","repository":"r","revision":"c".repeat(40),"run_id":"run","attempt_id":"attempt","candidate_id":"candidate","build_receipt":id,"product":"out","artifact_identity":id,"store_identity":id},
            "platform":"x86_64-linux","root_path":root,"executable":format!("{root}/bin/cli"),"arguments":[],
            "closure":[{"path":root,"nar_sha256":id,"nar_size":16,"references":[],"signatures":["cache-1:signature"]}],"closure_complete":true,
            "engine":{"protocol":"trynix-startvm-v1","identity":id,"platform":"x86_64-linux","guest_memory_bytes":536870912,"network_access":false,"supports_exact_closure":true,"supports_disposable_session":true},
            "trust_identity":id,"public_keys":["operator-key"],"issued_at":100,
            "limits":{"runtime_bytes":1024,"run_seconds":60,"output_bytes":4096,"expires_at":200,"retain_after_session":false}
        }))?;
        let policy = PreviewSelection {
            root_path: d.root_path.clone(),
            executable: d.executable.clone(),
            arguments: d.arguments.clone(),
            trust_identity: d.trust_identity.clone(),
            public_keys: d.public_keys.clone(),
            limits: d.limits.clone(),
        };
        assert!(enforce_policy(&d, &policy).is_ok());
        d.public_keys = vec!["attacker-key".into()];
        assert!(enforce_policy(&d, &policy).is_err());
        d.public_keys = policy.public_keys.clone();
        d.limits.output_bytes += 1;
        assert!(enforce_policy(&d, &policy).is_err());
        Ok(())
    }
    #[test]
    fn only_selected_current_full_clean_successful_run_can_back_preview() {
        use kiln_review_core::change_review::CiFact;
        let successful = CiFact {
            project: "p".into(),
            repository: "r".into(),
            revision: "c".repeat(40),
            run_id: "earlier-success".into(),
            ordinal: 1,
            success: true,
            full_run: true,
            clean: true,
            scope_identity: None,
            terminal: true,
            untrusted: None,
            checks: Vec::new(),
        };
        let mut newer_failure = successful.clone();
        newer_failure.run_id = "selected-failure".into();
        newer_failure.ordinal = 2;
        newer_failure.success = false;
        let facts = [successful.clone(), newer_failure];
        assert_eq!(
            selected_successful_ci_run(Some("earlier-success"), &facts, "p", "r", &"c".repeat(40)),
            Some("earlier-success")
        );
        assert_eq!(
            selected_successful_ci_run(Some("selected-failure"), &facts, "p", "r", &"c".repeat(40)),
            None
        );
        assert_eq!(
            selected_successful_ci_run(None, &facts, "p", "r", &"c".repeat(40)),
            None
        );
        let mut stale = successful;
        stale.revision = "d".repeat(40);
        assert_eq!(
            selected_successful_ci_run(
                Some("earlier-success"),
                &[stale],
                "p",
                "r",
                &"c".repeat(40)
            ),
            None
        );
    }
}
