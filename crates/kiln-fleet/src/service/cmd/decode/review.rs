//! Parsers for approval and remediation commands.

#[derive(Debug)]
struct ScannedApprove {
    approval_id: String,
    flags: super::super::args::Flags,
    is_rejected: bool,
}

pub(in crate::service::cmd) fn parse_approvals(
    arguments: &[String],
) -> Result<super::super::args::ParsedRequest, super::super::args::Usage> {
    let parsed = super::super::args::flags(arguments, &[], &["--server"])?;
    Ok(super::super::args::ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "GET",
        path: "/v1/approvals".to_owned(),
        body: None,
    })
}

pub(in crate::service::cmd) fn parse_approve(
    arguments: &[String],
) -> Result<super::super::args::ParsedRequest, super::super::args::Usage> {
    let scanned = scan_approve_args(arguments)?;
    let parsed = &scanned.flags;
    let id = super::super::args::safe_path_id(&scanned.approval_id, "<approval-id>")?;
    let candidate = super::super::args::required(parsed, "--candidate")?;
    let pr_number = if parsed.contains_key("--pr") {
        Some(super::super::args::number(parsed, "--pr")?)
    } else {
        None
    };
    if let Some(association) = parsed.get("--association").map(String::as_str)
        && !matches!(
            association,
            "owner" | "member" | "collaborator" | "contributor" | "first_time_contributor" | "none"
        )
    {
        return Err(super::super::args::Usage(
            "--association must be owner, member, collaborator, contributor, first_time_contributor, or none"
                .into(),
        ));
    }
    let mut body = serde_json::json!({
        "expected_candidate_id": candidate,
        "candidate_id": candidate,
        "approve": !scanned.is_rejected,
    });
    if let Some(object) = body.as_object_mut() {
        if let Some(reason) = parsed.get("--reason") {
            object.insert("reason".into(), serde_json::json!(reason));
        }
        if let Some(repo) = parsed.get("--repo") {
            object.insert("repository".into(), serde_json::json!(repo));
        }
        if let Some(pr_num) = pr_number {
            object.insert("pull_request_number".into(), serde_json::json!(pr_num));
        }
        if let Some(rev) = parsed.get("--rev") {
            object.insert("revision".into(), serde_json::json!(rev));
        }
        if let Some(author) = parsed.get("--author") {
            object.insert("author".into(), serde_json::json!(author));
        }
        if let Some(association) = parsed.get("--association") {
            object.insert("association".into(), serde_json::json!(association));
        }
    }
    Ok(super::super::args::ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "POST",
        path: format!("/v1/approvals/{id}/approve"),
        body: Some(body),
    })
}

fn scan_approve_args(arguments: &[String]) -> Result<ScannedApprove, super::super::args::Usage> {
    const VALUE_FLAGS: &[&str] = &[
        "--candidate",
        "--reason",
        "--repo",
        "--pr",
        "--rev",
        "--author",
        "--association",
        "--server",
    ];
    let mut approval_id: Option<String> = None;
    let mut parsed = super::super::args::Flags::new();
    let mut is_rejected = false;
    let mut iterator = arguments.iter();
    while let Some(arg) = iterator.next() {
        match arg.as_str() {
            "--reject" => {
                if is_rejected {
                    return Err(super::super::args::Usage("--reject is repeated".into()));
                }
                is_rejected = true;
            }
            name if VALUE_FLAGS.contains(&name) => {
                let value = iterator
                    .next()
                    .ok_or_else(|| super::super::args::Usage(format!("{name} needs a value")))?;
                if parsed.insert(name.to_owned(), value.clone()).is_some() {
                    return Err(super::super::args::Usage(format!("{name} is repeated")));
                }
            }
            other if other.starts_with("--") => {
                return Err(super::super::args::Usage(format!(
                    "unknown argument {other}"
                )));
            }
            positional => {
                if approval_id.replace(positional.to_owned()).is_some() {
                    return Err(super::super::args::Usage(format!(
                        "unexpected extra argument {positional}"
                    )));
                }
            }
        }
    }
    let id = approval_id
        .ok_or_else(|| super::super::args::Usage("approve requires <approval-id>".into()))?;
    Ok(ScannedApprove {
        approval_id: id,
        flags: parsed,
        is_rejected,
    })
}

pub(in crate::service::cmd) fn parse_remediate_plan(
    arguments: &[String],
) -> Result<super::super::args::ParsedRequest, super::super::args::Usage> {
    parse_remediate_request(arguments, "/v1/remediate/plan")
}

pub(in crate::service::cmd) fn parse_remediate_apply(
    arguments: &[String],
) -> Result<super::super::args::ParsedRequest, super::super::args::Usage> {
    parse_remediate_request(arguments, "/v1/remediate/apply")
}

fn parse_remediate_request(
    arguments: &[String],
    path: &str,
) -> Result<super::super::args::ParsedRequest, super::super::args::Usage> {
    let parsed = super::super::args::flags(
        arguments,
        &["--repo", "--branch", "--rev", "--candidate", "--summary"],
        &[
            "--attr",
            "--drv",
            "--host",
            "--failed-check",
            "--gate",
            "--log-tail",
            "--server",
        ],
    )?;
    let source = build_remediate_source(&parsed)?;
    let mut report = serde_json::json!({
        "repository": super::super::args::required(&parsed, "--repo")?,
        "branch": super::super::args::required(&parsed, "--branch")?,
        "revision": super::super::args::required(&parsed, "--rev")?,
        "candidate_id": super::super::args::required(&parsed, "--candidate")?,
        "source": source,
        "error_summary": super::super::args::required(&parsed, "--summary")?,
    });
    if let (Some(log_tail), Some(object)) = (parsed.get("--log-tail"), report.as_object_mut()) {
        object.insert("log_tail".into(), serde_json::json!(log_tail));
    }
    Ok(super::super::args::ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "POST",
        path: path.to_owned(),
        body: Some(serde_json::json!({ "report": report })),
    })
}

fn build_remediate_source(
    parsed: &super::super::args::Flags,
) -> Result<serde_json::Value, super::super::args::Usage> {
    let has_nix_build = parsed.contains_key("--attr") || parsed.contains_key("--drv");
    let has_deploy = parsed.contains_key("--host") || parsed.contains_key("--failed-check");
    let has_gate = parsed.contains_key("--gate");
    let source_kinds = usize::from(has_nix_build) + usize::from(has_deploy) + usize::from(has_gate);
    if source_kinds > 1 {
        return Err(super::super::args::Usage(
            "specify only one failure source: --attr, --host/--failed-check, or --gate".into(),
        ));
    }
    if has_nix_build {
        let attr_path = super::super::args::required(parsed, "--attr")?;
        Ok(serde_json::json!({
            "kind": "nix_build",
            "attr_path": attr_path,
            "drv_path": parsed.get("--drv"),
        }))
    } else if has_deploy {
        let host = super::super::args::required(parsed, "--host")?;
        let failed_check = super::super::args::required(parsed, "--failed-check")?;
        Ok(serde_json::json!({
            "kind": "deploy_guard_degraded",
            "host": host,
            "failed_check": failed_check,
        }))
    } else if has_gate {
        Ok(serde_json::json!({
            "kind": "check_gate",
            "gate_name": super::super::args::required(parsed, "--gate")?,
        }))
    } else {
        Ok(serde_json::json!({ "kind": "nix_eval" }))
    }
}
