//! Swarm verdict, watchdog, failover, and graph commands.

pub(super) fn verdict(rest: &[String]) -> Result<i32, super::super::args::Usage> {
    let parsed = super::super::args::flags(
        rest,
        &[
            "--swarm",
            "--verifier",
            "--author",
            "--commit",
            "--decision",
        ],
        &["--findings", "--reason", "--server"],
    )?;
    let mut body = serde_json::json!({
        "verifier": super::super::args::required(&parsed, "--verifier")?,
        "author": super::super::args::required(&parsed, "--author")?,
        "commit": super::super::args::required(&parsed, "--commit")?,
        "verdict": super::super::args::required(&parsed, "--decision")?,
    });
    if let Some(object) = body.as_object_mut()
        && let Some(findings) = parsed.get("--findings")
    {
        let list: Vec<String> = findings
            .split(';')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_owned)
            .collect();
        object.insert("findings".into(), serde_json::json!(list));
    }
    super::insert_opt_strings(&mut body, &parsed, &[("--reason", "reason")]);
    super::post_swarm(&parsed, "verdicts", body)
}

pub(super) fn watchdog(rest: &[String]) -> Result<i32, super::super::args::Usage> {
    let parsed = super::super::args::flags(rest, &["--swarm"], &["--apply", "--server"])?;
    let should_apply = match parsed.get("--apply").map(String::as_str) {
        None | Some("true") => true,
        Some("false") => false,
        Some(_) => {
            return Err(super::super::args::Usage(
                "--apply must be true or false".into(),
            ));
        }
    };
    super::post_swarm(
        &parsed,
        "watchdog",
        serde_json::json!({ "apply": should_apply }),
    )
}

pub(super) fn failover(rest: &[String]) -> Result<i32, super::super::args::Usage> {
    let parsed = super::super::args::flags(
        rest,
        &["--swarm", "--member", "--model"],
        &["--harness", "--host", "--reason", "--server"],
    )?;
    let mut body = serde_json::json!({
        "member": super::super::args::required(&parsed, "--member")?,
        "replacement_model": super::super::args::required(&parsed, "--model")?,
    });
    super::insert_opt_strings(
        &mut body,
        &parsed,
        &[
            ("--harness", "replacement_harness"),
            ("--host", "replacement_host"),
            ("--reason", "reason"),
        ],
    );
    super::post_swarm(&parsed, "failover", body)
}

pub(super) fn graph(rest: &[String]) -> Result<i32, super::super::args::Usage> {
    let parsed = super::super::args::flags(rest, &["--swarm"], &["--up-to-seq", "--server"])?;
    let base = format!(
        "/v1/swarms/{}/graph",
        super::super::args::identity(&parsed, "--swarm")?
    );
    let path = if parsed.contains_key("--up-to-seq") {
        format!(
            "{base}?up_to_seq={}",
            super::super::args::number(&parsed, "--up-to-seq")?
        )
    } else {
        base
    };
    super::super::transport::call(&parsed, "GET", path, None)
}
