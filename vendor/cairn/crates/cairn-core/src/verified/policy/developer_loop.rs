pub(super) fn from_value(
    value: &serde_json::Value,
) -> Result<crate::verified::developer_loop::DeveloperLoopPolicy, super::PolicyError> {
    let field = value
        .get("developer_loop_policy")
        .ok_or(super::PolicyError::MissingField("developer_loop_policy"))?;
    let policy: crate::verified::developer_loop::DeveloperLoopPolicy =
        serde_json::from_value(field.clone())
            .map_err(|_| super::PolicyError::InvalidField("developer_loop_policy"))?;
    crate::verified::developer_loop::admit_developer_loop_policy(policy.clone()).map_err(
        |issues| {
            let (path, message) = issues.first().map_or_else(
                || {
                    (
                        "developer_loop_policy".to_string(),
                        "developer loop policy rejected".to_string(),
                    )
                },
                |first| {
                    (
                        first.field_path.clone(),
                        format!("{}: {}", first.code, first.message),
                    )
                },
            );
            super::PolicyError::InvalidWorkflow {
                code: "developer_loop.policy.invalid",
                path,
                message,
            }
        },
    )?;
    Ok(policy)
}
