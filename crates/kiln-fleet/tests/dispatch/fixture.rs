use std::os::unix::fs::PermissionsExt as _;

pub const COORDINATOR: &str = "britton-desktop";
pub const PEER: &str = "aspen3";
pub const PEER_NODE: &str = "aspen3-1.bison-tailor.ts.net.";
pub const REPOSITORY: &str = "onix/kiln";
pub const ACTOR: &str = "operator";

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub const HERDR: &str = r#"#!/bin/sh
state="$HOME"
if [ "$1" = --machine ]; then state="$HOME/$2"; fi
printf '%s\n' "$*" >> "$state/argv.log"
shift 2
group="$1"; op="$2"; shift 2
status=idle
if [ -f "$state/status" ]; then read -r status < "$state/status"; fi
agent_json() { printf '{"agent":"omp","agent_status":"%s","name":"%s","pane_id":"w2:p1","workspace_id":"w2"}' "$status" "$1"; }
ok() { printf '{"id":"cli","result":%s}\n' "$1"; }
case "$group-$op" in
  agent-list)
    if [ -f "$state/agent" ]; then read -r name < "$state/agent"; ok "{\"type\":\"agent_list\",\"agents\":[$(agent_json "$name")]}"
    else ok '{"type":"agent_list","agents":[]}'; fi ;;
  worktree-list)
    if [ -f "$state/worktree" ]; then read -r path < "$state/worktree"; read -r branch < "$state/branch"; ok "{\"type\":\"worktree_list\",\"worktrees\":[{\"path\":\"$path\",\"branch\":\"$branch\",\"open_workspace_id\":\"w2\"}]}"
    else ok '{"type":"worktree_list","worktrees":[]}'; fi ;;
  worktree-create)
    while [ $# -gt 0 ]; do
      case "$1" in
        --cwd) cwd="$2"; shift 2 ;;
        --branch) branch="$2"; shift 2 ;;
        --base) base="$2"; shift 2 ;;
        --path) path="$2"; shift 2 ;;
        --label) shift 2 ;;
        *) shift ;;
      esac
    done
    if ! git -C "$cwd" worktree add -q -b "$branch" "$path" "$base" >/dev/null 2>&1; then
      echo '{"id":"cli","error":{"code":"worktree_failed","message":"git worktree add failed"}}' >&2; exit 1
    fi
    printf '%s\n' "$path" > "$state/worktree"
    printf '%s\n' "$branch" > "$state/branch"
    ok "{\"type\":\"worktree_created\",\"workspace\":{\"workspace_id\":\"w2\"},\"root_pane\":{\"pane_id\":\"w2:p1\"},\"worktree\":{\"path\":\"$path\",\"branch\":\"$branch\",\"open_workspace_id\":\"w2\"}}" ;;
  agent-start)
    printf '%s\n' "$1" > "$state/agent"
    # A coordinator crash after the agent started: its reply never arrives.
    if [ -f "$state/start-lost" ]; then echo '{"id":"cli","error":{"code":"timeout","message":"reply lost"}}' >&2; exit 1; fi
    ok "{\"type\":\"agent_started\",\"agent\":$(agent_json "$1")}" ;;
  agent-prompt)
    # A coordinator crash before the first prompt was delivered.
    if [ -f "$state/prompt-lost" ]; then echo '{"id":"cli","error":{"code":"timeout","message":"prompt lost"}}' >&2; exit 1; fi
    printf '%s' "$2" > "$state/prompt.txt"
    printf '%s\n' "$2" >> "$state/prompts.log"
    ok "{\"type\":\"agent_prompted\",\"agent\":$(agent_json "$1")}" ;;
  agent-read)
    if [ -f "$state/pane-offline" ]; then echo '{"id":"cli","error":{"code":"server_not_running","message":"herdr offline"}}' >&2; exit 1; fi
    if [ -f "$state/pane.txt" ]; then cat "$state/pane.txt"
    else printf '\033[33mblocked>\033[0m question line 1\nquestion line 2\nquestion line 3\n'; fi ;;
  agent-get)
    if [ -f "$state/agent" ]; then ok "{\"type\":\"agent_info\",\"agent\":$(agent_json "$1")}"
    else echo '{"id":"cli","error":{"code":"agent_not_found","message":"no agent"}}' >&2; exit 1; fi ;;
  agent-send-keys)
    printf '%s\n' "$2" >> "$state/keys.log"
    ok '{"type":"ok"}' ;;
  workspace-close) rm -f "$state/agent"; ok '{"type":"ok"}' ;;
  *) echo "{\"id\":\"cli\",\"error\":{\"code\":\"unscripted\",\"message\":\"$group $op\"}}" >&2; exit 1 ;;
esac
"#;

static FAKE_HERDR: std::sync::LazyLock<Result<std::path::PathBuf, String>> =
    std::sync::LazyLock::new(|| executable("herdr", HERDR));

static RESTRICTIVE_TAR: std::sync::LazyLock<Result<std::path::PathBuf, String>> =
    std::sync::LazyLock::new(|| {
        let tar = program("tar").map_err(|error| error.to_string())?;
        executable(
            "tar",
            &format!("#!/bin/sh\numask 077\nexec '{}' \"$@\"\n", tar.display()),
        )
    });

pub fn fake_herdr() -> TestResult<std::path::PathBuf> {
    Ok(FAKE_HERDR.as_ref().map_err(Clone::clone)?.clone())
}

pub fn restrictive_tar() -> TestResult<std::path::PathBuf> {
    Ok(RESTRICTIVE_TAR.as_ref().map_err(Clone::clone)?.clone())
}

pub fn content(character: char) -> TestResult<kiln_types::ContentId> {
    Ok(
        kiln_types::ContentId::from_blake3_hex(character.to_string().repeat(64))
            .map_err(|error| error.message)?,
    )
}

pub fn executable(name: &str, script: &str) -> Result<std::path::PathBuf, String> {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("kiln-fleet-{name}-{}", std::process::id()));
    if !path.exists() {
        let staging = path.with_extension(format!("{:?}.tmp", std::thread::current().id()));
        std::fs::write(&staging, script).map_err(|error| error.to_string())?;
        let mut permissions = std::fs::metadata(&staging)
            .map_err(|error| error.to_string())?
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&staging, permissions).map_err(|error| error.to_string())?;
        std::fs::rename(&staging, &path).map_err(|error| error.to_string())?;
    }
    Ok(path)
}

pub fn config(root: &std::path::Path, tailscale: &std::path::Path) -> serde_json::Value {
    serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": COORDINATOR,
        "listen": ["127.0.0.1:8095"],
        "peers": { PEER_NODE: PEER, "aspen1-1.bison-tailor.ts.net.": "aspen1" },
        "operators": [COORDINATOR],
        "tailscale": tailscale,
        "implementer": {
            "database": root.join("implementer.sqlite"),
            "enrollment": root.join("enrollment.json"),
        },
        "inventory": root.join("inventory.json"),
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "authority_operator": COORDINATOR,
    })
}

pub fn write_enrollment(root: &std::path::Path) -> TestResult {
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from([REPOSITORY.to_owned()]),
        actors: std::collections::BTreeSet::from([ACTOR.to_owned()]),
    };
    std::fs::write(
        root.join("enrollment.json"),
        serde_json::to_vec(&enrollment)?,
    )?;
    Ok(())
}

pub fn work(
    base: &str,
    profile: &kiln_types::ContentId,
    paths: &[&str],
) -> TestResult<kiln_impl_core::ImplementationWork> {
    Ok(kiln_impl_core::ImplementationWork {
        schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: 1,
        actor: ACTOR.to_owned(),
        repository: REPOSITORY.to_owned(),
        project: "kiln".to_owned(),
        base: Some(
            kiln_types::ExternalRef::new("git", "commit", base).map_err(|error| error.message)?,
        ),
        title: "Fix the value".to_owned(),
        requested_outcome: "src/value reads accepted".to_owned(),
        acceptance: vec![kiln_impl_core::AcceptanceObligation {
            id: "case".to_owned(),
            statement: "src/value reads accepted".to_owned(),
        }],
        dependencies: Vec::new(),
        permitted_paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        permitted_effects: std::collections::BTreeSet::from([
            "write_source".to_owned(),
            kiln_impl_core::INTERACTIVE_AGENT_EFFECT.to_owned(),
        ]),
        verification_profile: profile.clone(),
        budget: kiln_impl_core::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 120,
        },
        terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: vec![kiln_impl_core::SourceRef {
            kind: kiln_impl_core::WorkSourceKind::GitHubIssue,
            source: kiln_types::ExternalRef::new("github", "issue", "onix/kiln#7")
                .map_err(|error| error.message)?,
            native_id: "onix/kiln#7".to_owned(),
            version: content('1')?,
        }],
    })
}

pub fn program(name: &str) -> TestResult<std::path::PathBuf> {
    if let Some(path) = option_env!("PATH")
        && let Some(found) = path
            .split(':')
            .filter(|segment| !segment.is_empty())
            .map(|directory| std::path::Path::new(directory).join(name))
            .find(|candidate| candidate.is_file())
    {
        return Ok(found);
    }
    for fallback in ["/run/current-system/sw/bin", "/usr/bin", "/bin"] {
        let candidate = std::path::Path::new(fallback).join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(format!("{name} is not on PATH").into())
}

pub fn minimal_search_path() -> TestResult<String> {
    let mut directories: Vec<String> = Vec::with_capacity(5);
    for candidate in [
        program("sh")?,
        program("git")?,
        program("rm")?,
        program("tar")?,
        fake_herdr()?,
    ] {
        if let Some(parent) = candidate.parent() {
            let text = parent
                .to_str()
                .ok_or("minimal PATH entry is not UTF-8")?
                .to_owned();
            if !directories.iter().any(|existing| existing == &text) {
                directories.push(text);
            }
        }
    }
    Ok(directories.join(":"))
}

pub fn git(directory: &std::path::Path, args: &[&str]) -> TestResult<String> {
    let output = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-C",
        ])
        .arg(directory)
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

pub fn now() -> u64 {
    kiln_fleet::log::now_ms()
}

pub fn identity(text: &str) -> TestResult<kiln_types::ContentId> {
    Ok(kiln_types::ContentId::from_blake3_hex(text).map_err(|error| error.message)?)
}
