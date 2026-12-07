//! Review-submit authorship validation and command body construction.

/// Parse `review-submit` authorship flags into a validated self-declaration.
/// Harness/model are accepted only with `--authorship agent`; absent means undeclared.
// r[impl kiln.review.authorship]
pub fn review_authorship(
    kind: Option<&str>,
    harness: Option<&str>,
    model: Option<&str>,
) -> Result<kiln_review_core::change_review::Authorship, String> {
    let authorship = match (kind.unwrap_or("undeclared"), harness, model) {
        ("agent", Some(harness), model) => kiln_review_core::change_review::Authorship::Agent {
            harness: harness.into(),
            model: model.map(Into::into),
        },
        ("agent", None, _) => {
            return Err("developer --agent-harness is required for agent authorship".into());
        }
        (_, Some(_), _) | (_, _, Some(_)) => {
            return Err(
                "developer --agent-harness/--agent-model require --authorship agent".into(),
            );
        }
        ("undeclared", ..) => kiln_review_core::change_review::Authorship::Undeclared,
        ("human", ..) => kiln_review_core::change_review::Authorship::Human,
        ("mixed", ..) => kiln_review_core::change_review::Authorship::Mixed,
        _ => return Err("developer --authorship invalid".into()),
    };
    kiln_review_core::change_review::validate_authorship(&authorship)
        .map_err(|_| "developer agent harness or model invalid".to_owned())?;
    Ok(authorship)
}

/// Pure: build the `review-submit` command body. `--jj-change` (repeatable,
/// bottom to top) or `--source-ref … --change-id-header` select change-ID
/// intake; titles then come from commit messages, never from flags.
// r[impl kiln.review.jj_intake.surface]
pub(in crate::devcli) fn review_submit_body(
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<serde_json::Value, String> {
    let request_id = super::super::actions::required_option(options, "--request-id")?;
    if !crate::profile::identifier(request_id) {
        return Err("developer review source or request identity invalid".into());
    }
    let authorship = review_authorship(
        super::super::actions::first_option(options, "--authorship"),
        super::super::actions::first_option(options, "--agent-harness"),
        super::super::actions::first_option(options, "--agent-model"),
    )?;
    let source_ref = super::super::actions::first_option(options, "--source-ref");
    if source_ref.is_some_and(|source| {
        !source.starts_with("refs/heads/") || !git2::Reference::is_valid_name(source)
    }) {
        return Err("developer review source or request identity invalid".into());
    }
    let is_wip = options.contains_key("--wip");
    let is_stack = options.contains_key("--stack");
    let has_header = options.contains_key("--change-id-header");
    let change_ids = options.get("--jj-change");
    let mut action = if change_ids.is_some() || has_header {
        build_change_id_action(options, source_ref, is_stack, is_wip)?
    } else {
        build_branch_action(options, source_ref, is_stack, is_wip)?
    };
    if !authorship.is_undeclared()
        && let Some(map) = action.as_object_mut()
    {
        map.insert(
            "authorship".into(),
            serde_json::to_value(&authorship).map_err(|_| "developer authorship encoding")?,
        );
    }
    Ok(serde_json::json!({
        "request_id": request_id,
        "change_id": null,
        "expected_version": null,
        "action": action,
    }))
}

fn build_change_id_action(
    options: &std::collections::BTreeMap<&str, Vec<String>>,
    source_ref: Option<&str>,
    is_stack: bool,
    is_wip: bool,
) -> Result<serde_json::Value, String> {
    if ["--title", "--description", "--expected-commit"]
        .iter()
        .any(|key| options.contains_key(key))
    {
        return Err("developer change-ID intake takes titles from commit messages".into());
    }
    let has_header = options.contains_key("--change-id-header");
    match (options.get("--jj-change"), source_ref, has_header) {
        (Some(ids), None, false) => {
            if ids
                .iter()
                .any(|id| !kiln_ci_core::source::valid_jujutsu_change_id(id))
            {
                return Err("developer --jj-change requires full exact jj change IDs".into());
            }
            if ids.len() > 1 && !is_stack {
                return Err("developer several --jj-change values require --stack".into());
            }
            Ok(serde_json::json!({
                "type": "jj_contribute",
                "change_ids": ids,
                "stack": is_stack,
                "wip": is_wip,
            }))
        }
        (None, Some(source), true) => Ok(serde_json::json!({
            "type": "jj_contribute",
            "source_ref": source,
            "stack": is_stack,
            "wip": is_wip,
        })),
        _ => Err("developer use either --jj-change or --source-ref with --change-id-header".into()),
    }
}

fn build_branch_action(
    options: &std::collections::BTreeMap<&str, Vec<String>>,
    source_ref: Option<&str>,
    is_stack: bool,
    is_wip: bool,
) -> Result<serde_json::Value, String> {
    if is_stack {
        return Err("developer --stack requires change-ID intake".into());
    }
    let source_ref = source_ref.ok_or("developer required option --source-ref missing")?;
    let title = super::super::actions::required_option(options, "--title")?;
    let expected_commit = super::super::actions::first_option(options, "--expected-commit");
    if expected_commit.is_some_and(|commit| !crate::snapshot::hex(commit, 20)) {
        return Err("developer review source or request identity invalid".into());
    }
    let description = super::super::actions::first_option(options, "--description").unwrap_or("");
    Ok(serde_json::json!({
        "type": "contribute",
        "source_ref": source_ref,
        "expected_commit": expected_commit,
        "title": title,
        "description": description,
        "wip": is_wip,
    }))
}
