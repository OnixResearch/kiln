//! Pure [`kiln_impl_core::ImplementationWork`] builders, actor resolution, and
//! default verification profile helpers for Cairn auto-import and promotion.

/// Options for [`build_cairn_auto_import_work_with_base`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoImportWorkOptions<'a> {
    pub actor: &'a str,
    pub verification_profile: kiln_types::ContentId,
    pub base_commit: Option<&'a str>,
    pub revision: u64,
    pub permitted_paths: Vec<String>,
}

/// Parameters for promoting one validated Cairn change into the work ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CairnPromoteWorkParams<'a> {
    pub change_id: &'a str,
    pub summary: &'a str,
    pub priority: u8,
    pub permitted_paths: Vec<String>,
    pub interactive: bool,
    pub budget_attempts: u8,
    pub base_commit: Option<&'a str>,
    pub revision: u64,
}

fn build_cairn_source_ref(
    repository: &str,
    change_id: &str,
    error_code: &'static str,
) -> Result<kiln_impl_core::SourceRef, super::fault::CairnDagError> {
    let native_id = super::topo::deterministic_cairn_auto_import_id(repository, change_id);
    let source_version = kiln_types::ContentId::from_blake3_hex(&native_id).map_err(|err| {
        super::fault::CairnDagError::Internal {
            code: error_code,
            message: format!("{}: {}", err.code, err.message),
        }
    })?;
    let external =
        kiln_types::ExternalRef::new("kiln", "cairn_auto_import", &native_id).map_err(|err| {
            super::fault::CairnDagError::Internal {
                code: error_code,
                message: format!("{}: {}", err.code, err.message),
            }
        })?;
    Ok(kiln_impl_core::SourceRef {
        kind: kiln_impl_core::WorkSourceKind::CairnArtifact,
        source: external,
        native_id,
        version: source_version,
    })
}

fn build_cairn_text_fields(
    project: &crate::projects::ProjectRecord,
    change_id: &str,
    summary: &str,
) -> (String, String, String, String) {
    let title = truncate_utf8_bytes(
        &format!("cairn:{change_id}"),
        kiln_impl_core::MAX_TITLE_BYTES,
    );
    let raw_outcome = if summary.trim().is_empty() {
        format!("cairn:{change_id}")
    } else {
        format!("cairn:{change_id}: {}", summary.trim())
    };
    let requested_outcome = truncate_utf8_bytes(&raw_outcome, kiln_impl_core::MAX_OUTCOME_BYTES);
    let acceptance_statement =
        truncate_utf8_bytes(&requested_outcome, kiln_impl_core::MAX_OBLIGATION_BYTES);
    let project_slug: String = project
        .project
        .chars()
        .take(super::consts::MAX_PROJECT_SLUG_CHARS)
        .collect();
    (title, requested_outcome, acceptance_statement, project_slug)
}

fn parse_git_base_ref(raw: &str) -> Result<kiln_types::ExternalRef, super::fault::CairnDagError> {
    let revision = kiln_fleet_core::GitRevision::parse(raw.trim()).map_err(|_| {
        super::fault::CairnDagError::InvalidInput {
            code: "cairn_git_base_invalid",
            message: format!(
                "git base commit must be {}..={} hex characters",
                super::consts::MIN_GIT_COMMIT_HEX_BYTES,
                super::consts::MAX_GIT_COMMIT_HEX_BYTES
            ),
        }
    })?;
    super::shell::git_base_ref(&revision)
}

/// Pure builder constructing an idempotent [`kiln_impl_core::ImplementationWork`] item for one
/// auto-imported Cairn change using deterministic BLAKE3 work identity
/// (`kiln.cairn-auto-import.v1\0<repo>\0<change_id>`).
///
/// # Errors
/// Returns [`super::fault::CairnDagError::InvalidInput`] if `repository`, `change_id`, or `base_commit` is invalid.
pub fn build_cairn_auto_import_work(
    project: &crate::projects::ProjectRecord,
    change: &crate::cairn_lifecycle::CairnChangeSummary,
    actor: &str,
    verification_profile: kiln_types::ContentId,
) -> Result<kiln_impl_core::ImplementationWork, super::fault::CairnDagError> {
    build_cairn_auto_import_work_with_base(
        project,
        change,
        AutoImportWorkOptions {
            actor,
            verification_profile,
            base_commit: None,
            revision: 1,
            permitted_paths: Vec::new(),
        },
    )
}

/// Pure builder constructing an idempotent [`kiln_impl_core::ImplementationWork`] item for one
/// auto-imported Cairn change with an optional exact git base commit SHA and
/// explicit ledger `revision`.
///
/// # Errors
/// Returns [`super::fault::CairnDagError::InvalidInput`] if `base_commit` is malformed or `revision == 0`.
pub fn build_cairn_auto_import_work_with_base(
    project: &crate::projects::ProjectRecord,
    change: &crate::cairn_lifecycle::CairnChangeSummary,
    options: AutoImportWorkOptions<'_>,
) -> Result<kiln_impl_core::ImplementationWork, super::fault::CairnDagError> {
    if options.revision == 0 {
        return Err(super::fault::CairnDagError::InvalidInput {
            code: "cairn_import_revision",
            message: "work revision must be >= 1".to_owned(),
        });
    }
    let base = options.base_commit.map(parse_git_base_ref).transpose()?;
    let source_ref = build_cairn_source_ref(
        &project.repository,
        &change.change_id,
        "cairn_import_identity",
    )?;
    let (title, requested_outcome, acceptance_statement, project_slug) =
        build_cairn_text_fields(project, &change.change_id, &change.summary);
    let permitted_paths = super::intake::sanitize_permitted_paths(options.permitted_paths);

    Ok(kiln_impl_core::ImplementationWork {
        schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: options.revision,
        actor: options.actor.to_owned(),
        repository: project.repository.clone(),
        project: project_slug,
        base,
        title,
        requested_outcome,
        acceptance: vec![kiln_impl_core::AcceptanceObligation {
            id: "cairn_change".to_owned(),
            statement: acceptance_statement,
        }],
        dependencies: Vec::new(),
        permitted_paths,
        permitted_effects: std::collections::BTreeSet::from([
            "write_source".to_owned(),
            kiln_impl_core::INTERACTIVE_AGENT_EFFECT.to_owned(),
        ]),
        verification_profile: options.verification_profile,
        budget: kiln_impl_core::WorkBudget {
            attempts: super::consts::DEFAULT_CAIRN_IMPORT_ATTEMPTS,
            minutes_per_attempt: super::consts::DEFAULT_CAIRN_IMPORT_MINUTES_PER_ATTEMPT,
        },
        terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
        priority: super::consts::DEFAULT_CAIRN_IMPORT_PRIORITY,
        aliases: vec![source_ref],
    })
}

/// Pure builder constructing an [`kiln_impl_core::ImplementationWork`] item for
/// `POST /v1/cairn/promote`, binding the checkout's exact git `HEAD` commit
/// when available and sharing the deterministic Cairn canonical key so
/// promoting an already-synced change supersedes cleanly without duplicates.
///
/// # Errors
/// Returns [`super::fault::CairnDagError::InvalidInput`] on invalid `base_commit`, `priority`,
/// `budget_attempts`, or `revision`.
pub fn build_promoted_cairn_work(
    project: &crate::projects::ProjectRecord,
    params: CairnPromoteWorkParams<'_>,
    actor: &str,
    verification_profile: kiln_types::ContentId,
) -> Result<kiln_impl_core::ImplementationWork, super::fault::CairnDagError> {
    if params.revision == 0 {
        return Err(super::fault::CairnDagError::InvalidInput {
            code: "cairn_promote_revision",
            message: "work revision must be >= 1".to_owned(),
        });
    }
    if params.priority == 0 {
        return Err(super::fault::CairnDagError::InvalidInput {
            code: "work_priority_invalid",
            message: "priority must be between 1 and 255".to_owned(),
        });
    }
    if params.budget_attempts == 0 || params.budget_attempts > kiln_impl_core::MAX_ATTEMPTS_BOUND {
        return Err(super::fault::CairnDagError::InvalidInput {
            code: "work_budget_invalid",
            message: format!(
                "budget_attempts must be between 1 and {}",
                kiln_impl_core::MAX_ATTEMPTS_BOUND
            ),
        });
    }
    let base = params.base_commit.map(parse_git_base_ref).transpose()?;
    let source_ref = build_cairn_source_ref(
        &project.repository,
        params.change_id,
        "cairn_promote_identity",
    )?;
    let (title, requested_outcome, acceptance_statement, project_slug) =
        build_cairn_text_fields(project, params.change_id, params.summary);
    let mut permitted_effects = std::collections::BTreeSet::from(["write_source".to_owned()]);
    if params.interactive {
        permitted_effects.insert(kiln_impl_core::INTERACTIVE_AGENT_EFFECT.to_owned());
    }

    Ok(kiln_impl_core::ImplementationWork {
        schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: params.revision,
        actor: actor.to_owned(),
        repository: project.repository.clone(),
        project: project_slug,
        base,
        title,
        requested_outcome,
        acceptance: vec![kiln_impl_core::AcceptanceObligation {
            id: "cairn_change".to_owned(),
            statement: acceptance_statement,
        }],
        dependencies: Vec::new(),
        permitted_paths: params.permitted_paths,
        permitted_effects,
        verification_profile,
        budget: kiln_impl_core::WorkBudget {
            attempts: params.budget_attempts,
            minutes_per_attempt: super::consts::DEFAULT_CAIRN_PROMOTE_MINUTES_PER_ATTEMPT,
        },
        terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
        priority: params.priority,
        aliases: vec![source_ref],
    })
}

pub(super) fn resolve_enrolled_actor(
    actors: &std::collections::BTreeSet<String>,
    caller_actor: &str,
) -> Result<String, super::fault::CairnDagError> {
    if actors.contains(caller_actor) {
        return Ok(caller_actor.to_owned());
    }
    if actors.contains("operator") {
        return Ok("operator".to_owned());
    }
    actors
        .iter()
        .next()
        .cloned()
        .ok_or_else(|| super::fault::CairnDagError::InvalidInput {
            code: "implementation_unenrolled",
            message: "no enrolled actor is configured".to_owned(),
        })
}

pub(super) fn default_cairn_verification_profile()
-> Result<kiln_types::ContentId, super::fault::CairnDagError> {
    let hex = blake3::hash(b"kiln.operator.verification-profile.v1")
        .to_hex()
        .to_string();
    kiln_types::ContentId::from_blake3_hex(hex).map_err(|err| {
        super::fault::CairnDagError::Internal {
            code: "cairn_verification_profile",
            message: format!("{}: {}", err.code, err.message),
        }
    })
}

fn truncate_utf8_bytes(value: &str, max_bytes: usize) -> String {
    kiln_types::truncate_utf8(value, max_bytes)
}
