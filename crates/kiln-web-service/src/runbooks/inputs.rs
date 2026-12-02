//! Runbook parameter decoding, bounds checking, secret screening, and hashing.

const PARAMS_HASH_DOMAIN: &[u8] = b"lattice.workflow-template-params.v1\0";

pub(super) fn check_param_value_bounds(
    param_type: &super::spec::ParamType,
    value: &super::spec::ParamValue,
) -> Result<(), &'static str> {
    let is_valid = match param_type {
        super::spec::ParamType::Bool {} => matches!(value, super::spec::ParamValue::Bool(_)),
        super::spec::ParamType::Integer { min, max } => matches!(
            value,
            super::spec::ParamValue::Integer(integer) if (*min..=*max).contains(integer)
        ),
        super::spec::ParamType::Enum { values } => matches!(
            value,
            super::spec::ParamValue::Text(text) if values.iter().any(|allowed| allowed == text)
        ),
        super::spec::ParamType::RelativePath { max_bytes } => matches!(
            value,
            super::spec::ParamValue::Text(text)
                if text.len() <= *max_bytes && super::policy::syntax::valid_relative_path(text)
        ),
    };
    if is_valid {
        Ok(())
    } else {
        Err("runbook_param_invalid")
    }
}

pub fn resolve_params(
    declared: &[super::spec::ParamDeclaration],
    supplied: &std::collections::BTreeMap<String, serde_json::Value>,
) -> Result<super::spec::ResolvedParams, super::spec::ParamError> {
    if declared.len() > super::spec::MAX_PARAMS || supplied.len() > super::spec::MAX_PARAMS {
        return Err(super::spec::ParamError {
            code: "runbook_param_unknown",
        });
    }
    if supplied
        .keys()
        .any(|key| !declared.iter().any(|decl| &decl.name == key))
    {
        return Err(super::spec::ParamError {
            code: "runbook_param_unknown",
        });
    }

    let mut values = std::collections::BTreeMap::new();
    let mut env_bindings: std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, String>,
    > = std::collections::BTreeMap::new();
    let mut hasher = blake3::Hasher::new();
    hasher.update(PARAMS_HASH_DOMAIN);

    let mut sorted_decls: Vec<&super::spec::ParamDeclaration> = declared.iter().collect();
    sorted_decls.sort_by(|left, right| left.name.cmp(&right.name));

    for decl in sorted_decls {
        let (value, rendered) = resolve_one_param(decl, supplied)?;
        hasher.update(decl.name.as_bytes());
        hasher.update(b"\0");
        hasher.update(value.kind_tag().as_bytes());
        hasher.update(b"\0");
        hasher.update(rendered.as_bytes());
        hasher.update(b"\0");

        bind_param_env(decl, &rendered, &mut env_bindings)?;
        if values.len() >= super::spec::MAX_PARAMS {
            return Err(super::spec::ParamError {
                code: "runbook_param_unknown",
            });
        }
        values.insert(decl.name.clone(), value);
    }

    Ok(super::spec::ResolvedParams {
        identity: hasher.finalize().to_hex().to_string(),
        values,
        env_bindings,
    })
}

fn resolve_one_param(
    decl: &super::spec::ParamDeclaration,
    supplied: &std::collections::BTreeMap<String, serde_json::Value>,
) -> Result<(super::spec::ParamValue, String), super::spec::ParamError> {
    let value = match (supplied.get(&decl.name), &decl.default) {
        (Some(json_val), _) => decode_json_param(&decl.param_type, json_val)?,
        (None, Some(default_val)) => default_val.clone(),
        (None, None) => {
            return Err(super::spec::ParamError {
                code: "runbook_param_missing",
            });
        }
    };
    check_param_value_bounds(&decl.param_type, &value)
        .map_err(|code| super::spec::ParamError { code })?;
    screen_relative_path_param(decl, &value)?;
    let rendered = value.render();
    if rendered.len() > super::spec::MAX_PARAM_ENV_VALUE_BYTES || rendered.contains('\0') {
        return Err(super::spec::ParamError {
            code: "runbook_param_invalid",
        });
    }
    Ok((value, rendered))
}

fn screen_relative_path_param(
    decl: &super::spec::ParamDeclaration,
    value: &super::spec::ParamValue,
) -> Result<(), super::spec::ParamError> {
    if !matches!(decl.param_type, super::spec::ParamType::RelativePath { .. }) {
        return Ok(());
    }
    let has_secret_name = super::screen::is_secret_identifier(&decl.name)
        || decl.bindings.iter().any(|binding| {
            binding
                .shell_env
                .strip_prefix(super::spec::PARAM_ENV_PREFIX)
                .is_some_and(super::screen::is_secret_identifier)
        });
    if has_secret_name {
        return Err(super::spec::ParamError {
            code: "runbook_param_secret_like",
        });
    }
    if let super::spec::ParamValue::Text(text) = value
        && super::screen::is_secret_value(text)
    {
        return Err(super::spec::ParamError {
            code: "runbook_param_secret_like",
        });
    }
    Ok(())
}

fn bind_param_env(
    decl: &super::spec::ParamDeclaration,
    rendered: &str,
    env_bindings: &mut std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, String>,
    >,
) -> Result<(), super::spec::ParamError> {
    if decl.bindings.len() > super::spec::MAX_PARAM_BINDINGS {
        return Err(super::spec::ParamError {
            code: "runbook_param_invalid",
        });
    }
    for binding in &decl.bindings {
        let node_env = match env_bindings.entry(binding.node.clone()) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(std::collections::BTreeMap::new())
            }
        };
        node_env.insert(binding.shell_env.clone(), rendered.to_owned());
    }
    Ok(())
}

fn decode_json_param(
    param_type: &super::spec::ParamType,
    value: &serde_json::Value,
) -> Result<super::spec::ParamValue, super::spec::ParamError> {
    match param_type {
        super::spec::ParamType::Bool {} => value
            .as_bool()
            .map(super::spec::ParamValue::Bool)
            .ok_or(super::spec::ParamError {
                code: "runbook_param_invalid",
            }),
        super::spec::ParamType::Integer { .. } => value
            .as_i64()
            .map(super::spec::ParamValue::Integer)
            .ok_or(super::spec::ParamError {
                code: "runbook_param_invalid",
            }),
        super::spec::ParamType::Enum { .. } | super::spec::ParamType::RelativePath { .. } => value
            .as_str()
            .map(|text| super::spec::ParamValue::Text(text.to_owned()))
            .ok_or(super::spec::ParamError {
                code: "runbook_param_invalid",
            }),
    }
}
