//! CLI entrypoint, flag parsing, and top-level command dispatch.

const CLI_HELP: &str = "Usage: kiln-web-service ci --profile PATH --identity BLAKE3 COMMAND [OPTIONS]\n\nCommands:\n  submit --project ID --request-id ID --reference REF --revision COMMIT\n         [--dirty-repository PATH --include FILE ... --delete FILE ...]\n  review-submit --request-id ID --source-ref REF --title TITLE\n         [--description TEXT] [--expected-commit COMMIT] [--wip]\n         [--authorship undeclared|human|agent|mixed]\n         [--agent-harness TEXT [--agent-model TEXT]]\n  preview --runbook ID [--target REPO@REF | --target SPEC ... --target-glob GLOB ...]\n          [--param KEY=VALUE ...] [--max-concurrency N] [--budget-cap N]\n          [--claim-policy refuse|skip|serialize] [--scope-path PATH] [--output json|text]\n  dispatch --runbook ID --target REPO@REF [--request-id ID] [--dry-run]\n           [--param KEY=VALUE ...] [--output json|text]\n  dispatch-list [--runbook ID] [--outcome OUTCOME] [--limit N] [--cursor TOKEN] [--order asc|desc]\n  dispatch-rollup --run ID [--status STATUS] [--limit N] [--cursor TOKEN] [--order asc|desc] [--output json|text]\n  fanout --runbook ID [--request-id ID] [--dry-run] [--target SPEC ...] [--target-glob GLOB ...]\n         [--param KEY=VALUE ...] [--max-concurrency N] [--budget-cap N]\n         [--claim-policy refuse|skip|serialize] [--scope-path PATH] [--output json|text]\n  fanout-list [--runbook ID] [--admission open|paused|cancelled] [--limit N] [--cursor TOKEN] [--order asc|desc]\n  fanout-status --fanout ID [--output json|text]\n  fanout-rollup --fanout ID [--status STATUS] [--limit N] [--cursor TOKEN] [--order asc|desc] [--output json|text]\n  fanout-watch --fanout ID\n  fanout-pause --fanout ID --request-id ID\n  fanout-continue --fanout ID --request-id ID\n  fanout-cancel --fanout ID --request-id ID\n  watch --run ID\n  logs --run ID [--follow]\n  cancel --run ID --request-id ID\n  retry --run ID --request-id ID\n\nProfile: config/web-developer.ncl exported to JSON; --identity pins its original bytes.\nOnly explicit dirty selections are uploaded; ignored paths and links are denied.\nReview submission resolves an admitted branch in the service's configured local repository.\nDeclared authorship is self-declared and unverified; it grants no authority.\nWatch/follow exits: success 0, failed 1, unknown 3, cancelled 130.\nMutations are sent once; reuse the exact request ID and arguments to reconcile a review submission.";
const SHADOW_STATUS_HELP: &str = "Shadow status:\n  shadow-status --project ID --repo OWNER/NAME --revision SHA [--dry-run | --execute [--token-file PATH]]\n         Maps the live /api/v1/ci/matrix to a kiln/ci-shadow GitHub commit status under the\n         shadow isolation policy (never kiln/ci). --dry-run (default) prints the verified payload;\n         --execute publishes once using GITHUB_TOKEN or an absolute, owner-only --token-file.\n         A missing matrix or a project/repository/revision mismatch fails closed.";

/// Dispatch after `kiln-web-service ci`. Profile pin is over original JSON bytes.
pub fn cli_main(args: &[String]) -> Result<i32, String> {
    if args == ["--help"] || args == ["-h"] {
        println!("{CLI_HELP}\n\n{SHADOW_STATUS_HELP}");
        return Ok(0);
    }
    let (profile_path, identity, command, arguments) = match args {
        [
            profile_option,
            profile_path,
            identity_option,
            identity,
            command,
            arguments @ ..,
        ] if profile_option == "--profile" && identity_option == "--identity" => {
            (profile_path, identity, command.as_str(), arguments)
        }
        _ => {
            return Err(
                "usage: ci --profile PATH --identity BLAKE3 submit|review-submit|preview|dispatch|dispatch-list|dispatch-rollup|fanout|fanout-list|fanout-status|fanout-rollup|fanout-watch|fanout-pause|fanout-continue|fanout-cancel|watch|logs|cancel|retry|shadow-status [options]"
                    .into(),
            );
        }
    };
    let env = crate::host::env();
    let clock = crate::host::clock();
    let profile =
        super::config::load_profile_with_env(std::path::Path::new(profile_path), identity, &env)?;
    let options = parse_options(command, arguments)?;
    let client = super::transport::Client::new(profile, clock, env)?;
    dispatch_command(&client, command, &options)
}

const MAX_CLI_ARGUMENTS: usize = 1_024;

fn parse_options<'a>(
    command: &str,
    arguments: &'a [String],
) -> Result<std::collections::BTreeMap<&'a str, Vec<String>>, String> {
    if arguments.len() > MAX_CLI_ARGUMENTS {
        return Err("developer option count exceeds bound".into());
    }
    let mut options: std::collections::BTreeMap<&'a str, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut iter = arguments.iter();
    while let Some(key) = iter.next() {
        let key = key.as_str();
        if !is_allowed_option(command, key) {
            return Err("developer command or option invalid".into());
        }
        if options.contains_key(key)
            && !matches!(
                key,
                "--include" | "--delete" | "--jj-change" | "--param" | "--target" | "--target-glob"
            )
        {
            return Err("developer duplicate option".into());
        }
        let value = if matches!(
            key,
            "--follow" | "--wip" | "--stack" | "--change-id-header" | "--dry-run" | "--execute"
        ) {
            "true".to_owned()
        } else {
            let value = iter.next().ok_or("developer option value missing")?;
            if value.starts_with("--") {
                return Err("developer option value missing".into());
            }
            value.clone()
        };
        let values = match options.entry(key) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => entry.insert(Vec::new()),
        };
        if values.len() >= MAX_CLI_ARGUMENTS {
            return Err("developer option count exceeds bound".into());
        }
        values.push(value);
    }
    Ok(options)
}

fn is_allowed_option(command: &str, key: &str) -> bool {
    match command {
        "submit" => matches!(
            key,
            "--project"
                | "--request-id"
                | "--reference"
                | "--revision"
                | "--dirty-repository"
                | "--include"
                | "--delete"
        ),
        "review-submit" => matches!(
            key,
            "--request-id"
                | "--source-ref"
                | "--title"
                | "--description"
                | "--expected-commit"
                | "--wip"
                | "--authorship"
                | "--agent-harness"
                | "--agent-model"
                | "--jj-change"
                | "--stack"
                | "--change-id-header"
        ),
        "preview" => is_runbook_option(key),
        "dispatch" => matches!(
            key,
            "--runbook" | "--target" | "--request-id" | "--param" | "--output" | "--dry-run"
        ),
        "dispatch-list" => matches!(
            key,
            "--runbook" | "--outcome" | "--limit" | "--cursor" | "--order"
        ),
        "dispatch-rollup" => matches!(
            key,
            "--run" | "--status" | "--limit" | "--cursor" | "--order" | "--output"
        ),
        "fanout" => is_runbook_option(key) || matches!(key, "--request-id" | "--dry-run"),
        "fanout-list" => matches!(
            key,
            "--runbook" | "--admission" | "--limit" | "--cursor" | "--order"
        ),
        "fanout-status" => matches!(key, "--fanout" | "--output"),
        "fanout-rollup" => matches!(
            key,
            "--fanout" | "--status" | "--limit" | "--cursor" | "--order" | "--output"
        ),
        "fanout-watch" => key == "--fanout",
        "fanout-pause" | "fanout-continue" | "fanout-cancel" => {
            matches!(key, "--fanout" | "--request-id")
        }
        "watch" => key == "--run",
        "shadow-status" => matches!(
            key,
            "--project" | "--repo" | "--revision" | "--dry-run" | "--execute" | "--token-file"
        ),
        "logs" => matches!(key, "--run" | "--follow"),
        "cancel" | "retry" => matches!(key, "--run" | "--request-id"),
        _ => false,
    }
}

fn is_runbook_option(key: &str) -> bool {
    matches!(
        key,
        "--runbook"
            | "--target"
            | "--target-glob"
            | "--param"
            | "--max-concurrency"
            | "--budget-cap"
            | "--claim-policy"
            | "--scope-path"
            | "--output"
    )
}

fn dispatch_command(
    client: &super::transport::Client,
    command: &str,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    match command {
        "preview" => super::ops::handlers::run_preview(client, options),
        "dispatch" => super::ops::handlers::run_dispatch(client, options),
        "dispatch-list" => super::ops::handlers::run_list_query(
            client,
            options,
            super::ops::queries::dispatch_list_path,
        ),
        "dispatch-rollup" => super::ops::handlers::run_dispatch_rollup(client, options),
        "fanout" => super::ops::handlers::run_fanout(client, options),
        "fanout-list" => super::ops::handlers::run_list_query(
            client,
            options,
            super::ops::queries::fanout_list_path,
        ),
        "fanout-status" | "fanout-rollup" | "fanout-watch" | "fanout-pause" | "fanout-continue"
        | "fanout-cancel" => super::ops::handlers::run_fanout_action(client, command, options),
        "review-submit" => super::actions::run_review_submit(client, options),
        "shadow-status" => super::shadow_status::run_shadow_status(client, options),
        "submit" => super::actions::run_submit(client, options),
        _ => super::actions::run_run_control(client, command, options),
    }
}
