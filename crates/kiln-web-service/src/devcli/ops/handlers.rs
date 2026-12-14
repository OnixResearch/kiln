//! Runbook preview, dispatch, fanout, and rollup CLI command handlers.

fn fetch_param_kinds(
    client: &super::super::transport::Client,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
    runbook: &str,
) -> Option<std::collections::BTreeMap<String, String>> {
    if !options.contains_key("--param") {
        return None;
    }
    client
        .request(reqwest::Method::GET, "/api/runbooks", None)
        .ok()
        .and_then(|resp| super::args::extract_runbook_param_kinds(&resp, runbook))
}

pub(in crate::devcli) fn run_preview(
    client: &super::super::transport::Client,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    let (runbook, output, fallback_body) =
        super::plans::preview_body_with_mode(options, None, super::plans::PreviewTargetMode::Auto)?;
    let body = match fetch_param_kinds(client, options, &runbook) {
        Some(kinds) => {
            super::plans::preview_body_with_mode(
                options,
                Some(&kinds),
                super::plans::PreviewTargetMode::Auto,
            )?
            .2
        }
        None => fallback_body,
    };
    let response = client.request(
        reqwest::Method::POST,
        &format!("/api/runbooks/{runbook}/preview"),
        Some(&body),
    )?;
    if output == "text" {
        print!("{}", super::render::format_preview_text(&response)?);
    } else {
        super::super::transport::print_json(&response)?;
    }
    Ok(0)
}

type OptionMap<'a> = std::collections::BTreeMap<&'a str, Vec<String>>;
type ParamKinds = std::collections::BTreeMap<String, String>;
type PayloadBuilder = fn(
    &OptionMap<'_>,
    Option<&ParamKinds>,
    bool,
) -> Result<(String, String, serde_json::Value), String>;

fn run_runbook_action(
    client: &super::super::transport::Client,
    options: &OptionMap<'_>,
    live_action: &str,
    build_payload: PayloadBuilder,
    print_output: fn(&str, bool, &serde_json::Value) -> Result<(), String>,
) -> Result<i32, String> {
    let is_dry_run = options.contains_key("--dry-run");
    let (runbook, output, fallback_body) = build_payload(options, None, is_dry_run)?;
    let body = match fetch_param_kinds(client, options, &runbook) {
        Some(kinds) => build_payload(options, Some(&kinds), is_dry_run)?.2,
        None => fallback_body,
    };
    let action = if is_dry_run { "preview" } else { live_action };
    let endpoint = format!("/api/runbooks/{runbook}/{action}");
    let response = client.request(reqwest::Method::POST, &endpoint, Some(&body))?;
    print_output(&output, is_dry_run, &response)?;
    Ok(0)
}

pub(in crate::devcli) fn run_dispatch(
    client: &super::super::transport::Client,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    run_runbook_action(
        client,
        options,
        "dispatch",
        build_dispatch_payload,
        print_dispatch_output,
    )
}

fn build_dispatch_payload(
    options: &std::collections::BTreeMap<&str, Vec<String>>,
    param_kinds: Option<&std::collections::BTreeMap<String, String>>,
    is_dry_run: bool,
) -> Result<(String, String, serde_json::Value), String> {
    if is_dry_run {
        super::plans::preview_body_with_mode(
            options,
            param_kinds,
            super::plans::PreviewTargetMode::Single,
        )
    } else {
        super::args::dispatch_body_with_schema(options, param_kinds)
    }
}

fn print_runbook_output(
    output: &str,
    is_dry_run: bool,
    response: &serde_json::Value,
    format_live: fn(&serde_json::Value) -> Result<String, String>,
) -> Result<(), String> {
    if output != "text" {
        return super::super::transport::print_json(response);
    }
    let rendered = if is_dry_run {
        super::render::format_preview_text(response)?
    } else {
        format_live(response)?
    };
    print!("{rendered}");
    Ok(())
}

fn print_dispatch_output(
    output: &str,
    is_dry_run: bool,
    response: &serde_json::Value,
) -> Result<(), String> {
    print_runbook_output(
        output,
        is_dry_run,
        response,
        super::render::format_dispatch_text,
    )
}

pub(in crate::devcli) fn run_dispatch_list(
    client: &super::super::transport::Client,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    let path = super::queries::dispatch_list_path(options)?;
    super::super::transport::print_json(&client.request(reqwest::Method::GET, &path, None)?)?;
    Ok(0)
}

pub(in crate::devcli) fn run_dispatch_rollup(
    client: &super::super::transport::Client,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    let run_id = super::super::actions::required_option(options, "--run")?;
    if !crate::profile::identifier(run_id) {
        return Err("developer run identity invalid".into());
    }
    let output = super::super::actions::output_mode(options)?;
    let path = super::queries::rollup_path(
        &format!("/api/runbooks/dispatches/{run_id}/rollup"),
        options,
    )?;
    let response = client.request(reqwest::Method::GET, &path, None)?;
    if output == "text" {
        print!("{}", super::render::format_rollup_text(&response)?);
    } else {
        super::super::transport::print_json(&response)?;
    }
    Ok(0)
}

pub(in crate::devcli) fn run_fanout(
    client: &super::super::transport::Client,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    run_runbook_action(
        client,
        options,
        "fanout",
        build_fanout_payload,
        print_fanout_output,
    )
}

fn build_fanout_payload(
    options: &std::collections::BTreeMap<&str, Vec<String>>,
    param_kinds: Option<&std::collections::BTreeMap<String, String>>,
    is_dry_run: bool,
) -> Result<(String, String, serde_json::Value), String> {
    if is_dry_run {
        super::plans::preview_body_with_mode(
            options,
            param_kinds,
            super::plans::PreviewTargetMode::Fanout,
        )
    } else {
        super::plans::fanout_body_with_schema(options, param_kinds)
    }
}

fn print_fanout_output(
    output: &str,
    is_dry_run: bool,
    response: &serde_json::Value,
) -> Result<(), String> {
    print_runbook_output(
        output,
        is_dry_run,
        response,
        super::render::format_fanout_text,
    )
}

pub(in crate::devcli) fn run_fanout_list(
    client: &super::super::transport::Client,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    let path = super::queries::fanout_list_path(options)?;
    super::super::transport::print_json(&client.request(reqwest::Method::GET, &path, None)?)?;
    Ok(0)
}

pub(in crate::devcli) fn run_fanout_action(
    client: &super::super::transport::Client,
    command: &str,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    let fanout_id = super::super::actions::required_option(options, "--fanout")?;
    if !crate::fanouts::valid_fanout_id(fanout_id) {
        return Err("developer fanout identity invalid".into());
    }
    match command {
        "fanout-status" => run_fanout_status(client, fanout_id, options),
        "fanout-rollup" => run_fanout_rollup(client, fanout_id, options),
        "fanout-watch" => client.watch_fanout(fanout_id),
        "fanout-pause" | "fanout-continue" | "fanout-cancel" => {
            run_fanout_mutation(client, command, fanout_id, options)
        }
        _ => Err("developer command invalid".into()),
    }
}

fn run_fanout_status(
    client: &super::super::transport::Client,
    fanout_id: &str,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    let output = super::super::actions::output_mode(options)?;
    let response = client.request(
        reqwest::Method::GET,
        &format!("/api/runbooks/fanouts/{fanout_id}"),
        None,
    )?;
    if output == "text" {
        print!("{}", super::render::format_fanout_view_text(&response)?);
    } else {
        super::super::transport::print_json(&response)?;
    }
    Ok(0)
}

fn run_fanout_rollup(
    client: &super::super::transport::Client,
    fanout_id: &str,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    let output = super::super::actions::output_mode(options)?;
    let path = super::queries::rollup_path(
        &format!("/api/runbooks/fanouts/{fanout_id}/rollup"),
        options,
    )?;
    let response = client.request(reqwest::Method::GET, &path, None)?;
    if output == "text" {
        print!("{}", super::render::format_rollup_text(&response)?);
    } else {
        super::super::transport::print_json(&response)?;
    }
    Ok(0)
}

fn run_fanout_mutation(
    client: &super::super::transport::Client,
    command: &str,
    fanout_id: &str,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    let action = command.strip_prefix("fanout-").unwrap_or("cancel");
    let request_id = super::super::actions::required_option(options, "--request-id")?;
    if !crate::profile::identifier(request_id) {
        return Err("developer request identity invalid".into());
    }
    let response = client.request(
        reqwest::Method::POST,
        &format!("/api/runbooks/fanouts/{fanout_id}/{action}"),
        Some(&serde_json::json!({ "request_id": request_id })),
    )?;
    super::super::transport::print_json(&response)?;
    Ok(0)
}
