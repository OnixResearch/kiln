//! Subcommand argument parsers for claim, release, merge-train, and launch-cairn.

pub(super) fn parse_claim_command(rest: &[&str]) -> Result<super::model::OperatorCommand, String> {
    if rest.len() < 2 {
        return Err(
            "usage: `claim <target> <path> <purpose>` or `claim <scope> <purpose>`".to_owned(),
        );
    }
    let mut lease_minutes = None;
    let mut positional = Vec::with_capacity(rest.len());
    let mut iter = rest.iter().copied();
    for _ in 0..rest.len() {
        let Some(tok) = iter.next() else {
            break;
        };
        if tok == "--lease" || tok == "--lease-minutes" {
            let val = iter
                .next()
                .ok_or_else(|| format!("{tok} requires a positive integer"))?;
            let mins = val
                .parse::<u64>()
                .map_err(|_| format!("{tok} must be an integer"))?;
            if mins == 0 {
                return Err("lease_minutes must be positive".to_owned());
            }
            lease_minutes = Some(mins);
        } else {
            positional.push(tok);
        }
    }
    if positional.len() < 2 {
        return Err("claim requires a scope and purpose".to_owned());
    }
    let (scope, purpose_slice) =
        if positional.len() >= 3 && positional.first().is_some_and(|first| first.contains('/')) {
            let target = positional.first().copied().unwrap_or("");
            let path = positional.get(1).copied().unwrap_or(".");
            (
                format!("{target} {path}"),
                positional.get(2..).unwrap_or(&[]),
            )
        } else {
            let first = positional.first().copied().unwrap_or("");
            (first.to_owned(), positional.get(1..).unwrap_or(&[]))
        };
    let purpose = join_required_bounded(purpose_slice, "purpose")?;
    Ok(super::model::OperatorCommand::Claim {
        scope,
        purpose,
        lease_minutes,
    })
}

pub(super) fn parse_release_command(
    rest: &[&str],
) -> Result<super::model::OperatorCommand, String> {
    let Some((claim_id_raw, tail)) = rest.split_first() else {
        return Err("usage: `release <claim_id> [--fence <n>] [note]`".to_owned());
    };
    if claim_id_raw.is_empty()
        || claim_id_raw.len() > 128
        || !claim_id_raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("claim_id must be bounded ASCII `[A-Za-z0-9_-]`".to_owned());
    }
    let mut fence = None;
    let mut note_tokens = Vec::with_capacity(tail.len());
    let mut iter = tail.iter().copied();
    for _ in 0..tail.len() {
        let Some(tok) = iter.next() else {
            break;
        };
        if tok == "--fence" {
            let val = iter
                .next()
                .ok_or_else(|| "--fence requires an integer".to_owned())?;
            fence = Some(
                val.parse::<u64>()
                    .map_err(|_| "--fence must be an unsigned integer".to_owned())?,
            );
        } else if let Some(val) = tok.strip_prefix("fence=") {
            fence = Some(
                val.parse::<u64>()
                    .map_err(|_| "fence= must be an unsigned integer".to_owned())?,
            );
        } else {
            note_tokens.push(tok);
        }
    }
    let note = join_optional_bounded(&note_tokens, "note")?;
    Ok(super::model::OperatorCommand::Release {
        claim_id: (*claim_id_raw).to_owned(),
        fence,
        note,
    })
}

pub(super) fn parse_merge_subcommand(
    rest: &[&str],
) -> Result<super::model::OperatorCommand, String> {
    let Some((sub_raw, args)) = rest.split_first() else {
        return Ok(super::model::OperatorCommand::MergeTrainStatus);
    };
    match sub_raw.to_ascii_lowercase().as_str() {
        "status" => ensure_no_extra_args("merge status", args)
            .map(|()| super::model::OperatorCommand::MergeTrainStatus),
        "enqueue" => parse_merge_enqueue(args),
        "dequeue" => {
            let Some((pr_raw, reason_tokens)) = args.split_first() else {
                return Err("usage: `merge dequeue <pr_number> [reason]`".to_owned());
            };
            let pr_number = pr_raw
                .parse::<u64>()
                .map_err(|_| "pr_number must be an unsigned integer".to_owned())?;
            let reason = join_optional_bounded(reason_tokens, "reason")?;
            Ok(super::model::OperatorCommand::MergeDequeue { pr_number, reason })
        }
        "pause" => {
            let reason = join_optional_bounded(args, "reason")?;
            Ok(super::model::OperatorCommand::MergePause { reason })
        }
        "resume" => ensure_no_extra_args("merge resume", args)
            .map(|()| super::model::OperatorCommand::MergeResume),
        "flush" => ensure_no_extra_args("merge flush", args)
            .map(|()| super::model::OperatorCommand::MergeFlush),
        other => Err(format!("unknown merge subcommand `{other}`")),
    }
}

fn parse_merge_enqueue(args: &[&str]) -> Result<super::model::OperatorCommand, String> {
    if args.len() < 3 {
        return Err(
            "usage: `merge enqueue <pr_number> <owner/repo> <head_sha> [--author <user>] [--branch <branch>] [--reviewed]`"
                .to_owned(),
        );
    }
    let pr_number = args
        .first()
        .copied()
        .unwrap_or("")
        .parse::<u64>()
        .map_err(|_| "pr_number must be an unsigned integer".to_owned())?;
    if pr_number == 0 {
        return Err("pr_number must be positive".to_owned());
    }
    let repository =
        kiln_fleet_core::wire_types::RepoSlug::parse(args.get(1).copied().unwrap_or(""))?;
    let head_sha = args.get(2).copied().unwrap_or("").to_owned();
    if !(7..=64).contains(&head_sha.len()) || !head_sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("head_sha must be 7..=64 hex characters".to_owned());
    }
    let mut author = None;
    let mut target_branch = None;
    let mut is_reviewed = false;
    let tail = args.get(3..).unwrap_or(&[]);
    let mut iter = tail.iter().copied();
    for _ in 0..tail.len() {
        let Some(flag) = iter.next() else {
            break;
        };
        match flag {
            "--author" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--author requires a value".to_owned())?;
                author = Some(val.to_owned());
            }
            "--branch" | "--target" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("{flag} requires a value"))?;
                target_branch = Some(val.to_owned());
            }
            "--reviewed" => is_reviewed = true,
            other => return Err(format!("unknown merge enqueue flag `{other}`")),
        }
    }
    Ok(super::model::OperatorCommand::MergeEnqueue {
        pr_number,
        repository,
        head_sha,
        author,
        target_branch,
        reviewed: is_reviewed,
    })
}

pub(super) fn parse_launch_cairn_command(
    rest: &[&str],
) -> Result<super::model::OperatorCommand, String> {
    let Some((repo_raw, flags)) = rest.split_first() else {
        return Err(
            "usage: `launch-cairn <owner/repo> [--live] [--agent <kind>] [--root <change_id>]`"
                .to_owned(),
        );
    };
    let repository = kiln_fleet_core::wire_types::RepoSlug::parse(repo_raw)?;
    let mut is_live = false;
    let mut agent = None;
    let mut root = None;
    let mut iter = flags.iter().copied();
    for _ in 0..flags.len() {
        let Some(flag) = iter.next() else {
            break;
        };
        match flag {
            "--live" => is_live = true,
            "--dry-run" => is_live = false,
            "--agent" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--agent requires a value".to_owned())?;
                if !matches!(val, "omp" | "claude" | "codex" | "agy") {
                    return Err(format!(
                        "unsupported agent `{val}` (expected omp|claude|codex|agy)"
                    ));
                }
                agent = Some(val.to_owned());
            }
            "--root" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--root requires a change id".to_owned())?;
                if val.is_empty() || val.len() > 128 {
                    return Err("root change_id must be 1..=128 bytes".to_owned());
                }
                root = Some(val.to_owned());
            }
            other => return Err(format!("unknown launch-cairn flag `{other}`")),
        }
    }
    Ok(super::model::OperatorCommand::LaunchCairn {
        repository,
        live: is_live,
        agent,
        root,
    })
}

pub(super) fn ensure_no_extra_args(cmd: &str, rest: &[&str]) -> Result<(), String> {
    if rest.is_empty() {
        Ok(())
    } else {
        Err(format!("`{cmd}` does not accept extra arguments"))
    }
}

pub(super) fn join_optional_bounded(
    tokens: &[&str],
    field: &str,
) -> Result<Option<String>, String> {
    if tokens.is_empty() {
        return Ok(None);
    }
    let joined = tokens.join(" ");
    if joined.len() > super::model::MAX_COMMAND_ARG_BYTES {
        return Err(format!(
            "{field} exceeds {} bytes",
            super::model::MAX_COMMAND_ARG_BYTES
        ));
    }
    Ok(Some(joined))
}

pub(super) fn join_required_bounded(tokens: &[&str], field: &str) -> Result<String, String> {
    join_optional_bounded(tokens, field)?.ok_or_else(|| format!("{field} is required"))
}
