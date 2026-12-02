use alloc::string::ToString;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectEnrollPayload {
    pub repository: crate::wire_types::RepoSlug,
    pub project: alloc::string::String,
    pub checkout: Option<alloc::string::String>,
}
pub type VerifiedProjectEnroll = crate::surface::attest::VerifiedAction<ProjectEnrollPayload>;

/// Prove that enrolling a project is authorized (`ProjectManage` Admin-only) and well-formed.
pub fn prove_project_enroll(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    repository: &str,
    project: &str,
    checkout: Option<&str>,
) -> Result<VerifiedProjectEnroll, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::ProjectManage, None)?;
    let repo = crate::wire_types::RepoSlug::parse(repository.trim()).map_err(|detail| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "repository",
            detail,
        }
    })?;
    let project = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        project, "project", 128,
    )?;
    let checkout = match checkout.map(str::trim).filter(|s| !s.is_empty()) {
        Some(path) => Some(
            crate::surface::attest::primer::epsilon::validate_bounded_single_line(
                path, "checkout", 1_024,
            )?,
        ),
        None => None,
    };
    Ok(crate::surface::attest::VerifiedAction::new(
        ProjectEnrollPayload {
            repository: repo,
            project,
            checkout,
        },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectRemovePayload {
    pub repository: crate::wire_types::RepoSlug,
}
pub type VerifiedProjectRemove = crate::surface::attest::VerifiedAction<ProjectRemovePayload>;

/// Prove that removing an enrolled dynamic project is authorized (`ProjectManage` Admin-only).
pub fn prove_project_remove(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    repository: &str,
    is_enrolled: bool,
    is_static: bool,
) -> Result<VerifiedProjectRemove, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::ProjectManage, None)?;
    let repo = crate::wire_types::RepoSlug::parse(repository.trim()).map_err(|detail| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "repository",
            detail,
        }
    })?;
    if !is_enrolled {
        return Err(crate::surface::attest::ActionBlock::ProjectNotEnrolled);
    }
    if is_static {
        return Err(crate::surface::attest::ActionBlock::ProjectIsStatic);
    }
    Ok(crate::surface::attest::VerifiedAction::new(
        ProjectRemovePayload { repository: repo },
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectsSyncCairnsPayload {
    pub enrolled_project_count: usize,
    pub repository: Option<crate::wire_types::RepoSlug>,
}
pub type VerifiedProjectsSyncCairns =
    crate::surface::attest::VerifiedAction<ProjectsSyncCairnsPayload>;

/// Prove that synchronizing Cairn changes across enrolled projects is authorized
/// (`ProjectManage` Admin-only) and non-empty.
pub fn prove_projects_sync_cairns(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    enrolled_project_count: impl core::convert::TryInto<u64>,
    repository: Option<&str>,
) -> Result<VerifiedProjectsSyncCairns, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::ProjectManage, None)?;
    let count_u64 = enrolled_project_count.try_into().map_err(|_| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "enrolled_project_count",
            detail: "must be a non-negative count".to_string(),
        }
    })?;
    if count_u64 == 0 {
        return Err(crate::surface::attest::ActionBlock::NoEnrolledProjects);
    }
    let count = usize::try_from(count_u64).map_err(|_| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "enrolled_project_count",
            detail: "exceeds platform index range".to_string(),
        }
    })?;
    let repo = match repository.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(crate::wire_types::RepoSlug::parse(raw).map_err(|detail| {
            crate::surface::attest::ActionBlock::InvalidInput {
                field: "repository",
                detail,
            }
        })?),
        None => None,
    };
    Ok(crate::surface::attest::VerifiedAction::new(
        ProjectsSyncCairnsPayload {
            enrolled_project_count: count,
            repository: repo,
        },
    ))
}

/// Input parameters for proving Cairn change creation.
#[derive(Clone, Copy, Debug)]
pub struct CairnCreateInput<'a> {
    pub repository: &'a str,
    pub change_id: &'a str,
    pub project_has_checkout: bool,
    pub already_exists: bool,
    pub title: &'a str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CairnCreatePayload {
    pub repository: crate::wire_types::RepoSlug,
    pub change_id: crate::wire_types::CairnChangeId,
    pub title: alloc::string::String,
}
pub type VerifiedCairnCreate = crate::surface::attest::VerifiedAction<CairnCreatePayload>;

/// Prove that creating/scaffolding a new Cairn change is authorized and non-colliding.
pub fn prove_cairn_create(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    input: &CairnCreateInput<'_>,
) -> Result<VerifiedCairnCreate, crate::surface::attest::ActionBlock> {
    let repo = crate::wire_types::RepoSlug::parse(input.repository.trim()).map_err(|detail| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "repository",
            detail,
        }
    })?;
    auth.authorize_action(
        crate::tokens::ApiTokenAction::CairnWrite,
        Some(repo.as_str()),
    )?;
    if !input.project_has_checkout {
        return Err(crate::surface::attest::ActionBlock::ProjectMissingCheckout);
    }
    let cid =
        crate::wire_types::CairnChangeId::parse(input.change_id.trim()).map_err(|detail| {
            crate::surface::attest::ActionBlock::InvalidInput {
                field: "change_id",
                detail,
            }
        })?;
    if input.already_exists {
        return Err(crate::surface::attest::ActionBlock::CairnAlreadyExists);
    }
    let title = crate::surface::attest::primer::epsilon::validate_bounded_single_line(
        input.title,
        "title",
        256,
    )?;
    Ok(crate::surface::attest::VerifiedAction::new(
        CairnCreatePayload {
            repository: repo,
            change_id: cid,
            title,
        },
    ))
}
