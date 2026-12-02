//! Unit tests for runbook registry admission, parameter resolution, and RBAC grants.

const BEFORE_EXPIRY_MS: u64 = 1_000;
const TARGET_DIR_PARAM_INDEX: usize = 3;
const VALID_LIMIT_VALUE: i64 = 8;
const OUT_OF_BOUNDS_LIMIT: i64 = 99;

#[test]
fn registry_admission_validates_invariants_and_rejects_bad_configs() {
    let valid = super::fixtures::sample_registry();
    assert!(valid.admit().is_ok());

    let mut wildcard = valid.clone();
    if let Some(grant) = wildcard.grants.first_mut() {
        grant.principal = "local:*".into();
    }
    assert!(wildcard.admit().is_err());

    let mut unknown_grant = valid.clone();
    if let Some(grant) = unknown_grant.grants.first_mut() {
        grant.runbooks = vec!["missing-rb".into()];
    }
    assert!(unknown_grant.admit().is_err());

    let mut bad_binding = valid.clone();
    if let Some(binding) = bad_binding
        .runbooks
        .first_mut()
        .and_then(|runbook| runbook.params.first_mut())
        .and_then(|param| param.bindings.first_mut())
    {
        binding.node = "missing".into();
    }
    assert!(bad_binding.admit().is_err());

    let mut bad_env = valid.clone();
    if let Some(binding) = bad_env
        .runbooks
        .first_mut()
        .and_then(|runbook| runbook.params.first_mut())
        .and_then(|param| param.bindings.first_mut())
    {
        binding.shell_env = "HOME".into();
    }
    assert!(bad_env.admit().is_err());

    let mut secret_param_name = valid.clone();
    if let Some(param) = secret_param_name
        .runbooks
        .first_mut()
        .and_then(|runbook| runbook.params.get_mut(TARGET_DIR_PARAM_INDEX))
    {
        param.name = "github_token".into();
    }
    assert!(secret_param_name.admit().is_err());

    let mut duplicate_target_repo = valid;
    if let Some(runbook) = duplicate_target_repo.runbooks.first_mut()
        && let Some(cloned_target) = runbook.allowed_targets.first().cloned()
    {
        runbook.allowed_targets.push(super::RunbookTarget {
            project_id: "other-project".into(),
            ..cloned_target
        });
    }
    assert!(duplicate_target_repo.admit().is_err());
}

#[test]
fn resolve_params_checks_types_bounds_and_screens_secrets() -> Result<(), String> {
    let reg = super::fixtures::sample_registry();
    let decls = &reg.runbooks.first().ok_or("runbook missing")?.params;

    let mut supplied = std::collections::BTreeMap::new();
    supplied.insert(
        "target_dir".into(),
        serde_json::Value::String("crates/kiln-core".into()),
    );
    supplied.insert("limit".into(), serde_json::json!(VALID_LIMIT_VALUE));
    let resolved = super::resolve_params(decls, &supplied).map_err(|err| format!("{err:?}"))?;
    assert_eq!(
        resolved.values.get("strict"),
        Some(&super::ParamValue::Bool(true))
    );
    assert_eq!(
        resolved.values.get("limit"),
        Some(&super::ParamValue::Integer(VALID_LIMIT_VALUE))
    );
    assert_eq!(
        resolved
            .env_bindings
            .get("audit")
            .and_then(|env| env.get("LATTICE_PARAM_TARGET_DIR"))
            .map(String::as_str),
        Some("crates/kiln-core")
    );

    let mut unknown = supplied.clone();
    unknown.insert("extra".into(), serde_json::Value::Bool(true));
    assert_eq!(
        super::resolve_params(decls, &unknown)
            .err()
            .map(|err| err.code),
        Some("runbook_param_unknown")
    );

    let mut bad_bool = supplied.clone();
    bad_bool.insert("strict".into(), serde_json::Value::String("true".into()));
    assert_eq!(
        super::resolve_params(decls, &bad_bool)
            .err()
            .map(|err| err.code),
        Some("runbook_param_invalid")
    );

    let mut out_of_bounds = supplied.clone();
    out_of_bounds.insert("limit".into(), serde_json::json!(OUT_OF_BOUNDS_LIMIT));
    assert_eq!(
        super::resolve_params(decls, &out_of_bounds)
            .err()
            .map(|err| err.code),
        Some("runbook_param_invalid")
    );

    let mut secret_val = std::collections::BTreeMap::new();
    secret_val.insert(
        "target_dir".into(),
        serde_json::Value::String("ghp_1234567890abcdef1234567890abcdef12".into()),
    );
    assert_eq!(
        super::resolve_params(decls, &secret_val)
            .err()
            .map(|err| err.code),
        Some("runbook_param_secret_like")
    );
    Ok(())
}

#[test]
fn permits_checks_roles_and_grant_expiry() -> Result<(), String> {
    let reg = super::fixtures::sample_registry();
    let ro = reg.runbooks.first().ok_or("ro missing")?;
    let mut_rb = reg.runbooks.get(1).ok_or("mutating missing")?;
    let op = crate::access::Principal {
        id: "local:operator".into(),
        label: "Operator".into(),
        role: crate::engine::Role::Operator,
        agent: None,
    };
    let other_op = crate::access::Principal {
        id: "local:other".into(),
        label: "Other".into(),
        role: crate::engine::Role::Operator,
        agent: None,
    };
    let viewer = crate::access::Principal {
        id: "local:viewer".into(),
        label: "Viewer".into(),
        role: crate::engine::Role::Viewer,
        agent: None,
    };
    assert_eq!(reg.permits(&op, ro, BEFORE_EXPIRY_MS), Ok(()));
    assert_eq!(reg.permits(&other_op, ro, BEFORE_EXPIRY_MS), Ok(()));
    assert_eq!(reg.permits(&op, mut_rb, BEFORE_EXPIRY_MS), Ok(()));
    assert_eq!(
        reg.permits(&op, mut_rb, super::fixtures::GRANT_EXPIRY_MS),
        Err("runbook_grant_required")
    );
    assert_eq!(
        reg.permits(&other_op, mut_rb, BEFORE_EXPIRY_MS),
        Err("runbook_grant_required")
    );
    assert_eq!(
        reg.permits(&viewer, ro, BEFORE_EXPIRY_MS),
        Err("operator_required")
    );
    Ok(())
}
