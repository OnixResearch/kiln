pub fn enroll(
    id: &str,
    path: &std::path::Path,
) -> crate::helpers::TestResult<kiln_review_core::projection::AdmittedRepository> {
    let provider = kiln_types::ProviderProfileId::new("git-source-v1")
        .map_err(|error| format!("{error:?}"))?;
    let native = kiln_types::ExternalRef::new("git", "repository", id)
        .map_err(|error| format!("{error:?}"))?;
    let mut admitted = kiln_review_core::projection::admit_repositories(
        &[kiln_review_core::projection::RepositoryEnrollment {
            repository_id: id.into(),
            binding: kiln_review_core::projection::ProviderBinding {
                source_provider: provider,
                native_repository: native,
            },
            locators: vec![kiln_review_core::projection::RepositoryLocator::LocalPath {
                path: path.to_string_lossy().into_owned(),
            }],
        }],
        &[],
    )
    .map_err(|error| format!("{error:?}"))?;
    Ok(admitted.pop().ok_or("admitted repo")?)
}

pub fn default_mounts() -> Vec<kiln_review_core::projection::Mount> {
    vec![kiln_review_core::projection::Mount {
        source_prefix: String::new(),
        destination_prefix: String::new(),
    }]
}

pub fn admit_def(
    id: &str,
    include: &[&str],
    exclude: &[&str],
    mounts: Vec<kiln_review_core::projection::Mount>,
) -> crate::helpers::TestResult<kiln_review_core::projection::AdmittedDefinition> {
    kiln_review_core::projection::admit_definition(&kiln_review_core::projection::ProjectionDefinition {
        schema: kiln_review_core::projection::DEFINITION_SCHEMA.into(),
        id: id.into(),
        profile: kiln_review_core::projection::ProjectionProfile::Runnable,
        selection: kiln_review_core::projection::Selection {
            root: String::new(),
            include: include.iter().map(|item| (*item).into()).collect(),
            exclude: exclude.iter().map(|item| (*item).into()).collect(),
        },
        mounts,
        dependencies: Vec::new(),
        creation_destinations: Vec::new(),
        required_capabilities: vec![kiln_review_core::projection::SourceCapability::ExactTree],
        generated_inputs: kiln_review_core::projection::GeneratedInputs::Refused,
        target: kiln_review_core::projection::TargetProfile::POSIX,
        compatibility: None,
    })
    .map_err(|error| format!("{error:?}").into())
}

pub fn blob_ref(bytes: &[u8]) -> crate::helpers::TestResult<kiln_types::ExternalRef> {
    let oid = git2::Oid::hash_object(git2::ObjectType::Blob, bytes)?;
    kiln_types::ExternalRef::new("git", "blob", &oid.to_string())
        .map_err(|error| format!("{error:?}").into())
}

fn component(name: &str) -> kiln_review_core::projection::ComponentVersion {
    kiln_review_core::projection::ComponentVersion {
        name: name.into(),
        version: "1".into(),
    }
}

pub fn make_facts(
    admitted: &kiln_review_core::projection::AdmittedRepository,
    rev: git2::Oid,
    seed_bytes: &[u8],
    files: &[(&str, &[u8])],
) -> crate::helpers::TestResult<kiln_review_core::projection::ProjectionFacts> {
    let exact_revision = kiln_types::ExternalRef::new("git", "commit", &rev.to_string())
        .map_err(|error| format!("{error:?}"))?;
    let canonical_tree =
        kiln_types::ContentId::from_blake3_hex(blake3::hash(seed_bytes).to_hex().to_string())
            .map_err(|error| format!("{error:?}"))?;
    let entries = files
        .iter()
        .map(|(path, body)| {
            Ok(kiln_review_core::projection::SourceEntry {
                path: (*path).into(),
                object: blob_ref(body)?,
                kind: kiln_review_core::projection::EntryKind::File,
            })
        })
        .collect::<crate::helpers::TestResult<Vec<_>>>()?;
    Ok(kiln_review_core::projection::ProjectionFacts {
        repository: admitted.identity().clone(),
        exact_revision,
        canonical_tree,
        evaluator: component("kiln-projection"),
        adapter: component("git-source"),
        source_capabilities: vec![kiln_review_core::projection::SourceCapability::ExactTree],
        coverage: kiln_review_core::projection::Coverage::Complete,
        entries,
        dependencies: Vec::new(),
        generated: Vec::new(),
    })
}

pub fn make_currentness(
    revision: kiln_types::ExternalRef,
    ref_name: Option<&str>,
) -> kiln_review_core::projection::authority::SourceCurrentness {
    kiln_review_core::projection::authority::SourceCurrentness {
        generation: kiln_adapter_basalt::test_support::GENERATION,
        revocation_generation: 0,
        snapshot: kiln_review_core::projection::authority::SnapshotObservation {
            revision,
            ref_name: ref_name.map(ToOwned::to_owned),
            previous: None,
            fast_forward: false,
        },
        attempt: kiln_impl_core::authority::AttemptCurrentness::Current,
    }
}

pub fn path_scope(
    path: &str,
    is_recursive: bool,
) -> crate::helpers::TestResult<kiln_review_core::projection::authority::PathScope> {
    Ok(
        kiln_review_core::projection::authority::PathScope::from_path(path, is_recursive)
            .ok_or("invalid path scope")?,
    )
}

pub fn direct_fixture(
    repository: &kiln_types::ContentId,
    grants: &[(
        kiln_review_core::projection::authority::PathScope,
        Vec<kiln_review_core::projection::authority::SourceViewOperation>,
    )],
) -> kiln_adapter_basalt::test_support::SourceFixture {
    kiln_adapter_basalt::test_support::SourceFixture::direct(
        kiln_adapter_basalt::test_support::COORDINATOR_SEED,
        repository,
        None,
        grants,
        kiln_adapter_basalt::test_support::EXPIRES_S,
    )
}
