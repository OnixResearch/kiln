//! Shared fixtures: configuration documents, enrollment, work and scripted
//! executables written once per test binary.

use std::os::unix::fs::PermissionsExt as _;

pub const COORDINATOR: &str = "britton-desktop";
pub const PEER: &str = "aspen3";
pub const PEER_NODE: &str = "aspen3-1.bison-tailor.ts.net.";
pub const REPOSITORY: &str = "onix/kiln";
pub const ACTOR: &str = "operator";

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub fn content(character: char) -> Result<kiln_types::ContentId, String> {
    kiln_types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .map_err(|err| err.message)
}

pub fn enrollment() -> kiln_impl_core::Enrollment {
    kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from([REPOSITORY.to_owned()]),
        actors: std::collections::BTreeSet::from([ACTOR.to_owned()]),
    }
}

/// Write an executable once per test process, before any test spawns it:
/// writing one while another thread forks races into `ETXTBSY`.
pub fn executable(name: &str, script: &str) -> Result<std::path::PathBuf, String> {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("kiln-fleet-{name}-{}", std::process::id()));
    if !path.exists() {
        let staging = path.with_extension(format!("{:?}.tmp", std::thread::current().id()));
        std::fs::write(&staging, script).map_err(|err| err.to_string())?;
        let mut permissions = std::fs::metadata(&staging)
            .map_err(|err| err.to_string())?
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&staging, permissions).map_err(|err| err.to_string())?;
        std::fs::rename(&staging, &path).map_err(|err| err.to_string())?;
    }
    Ok(path)
}

/// A claims-only configuration document rooted in `root`.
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
    std::fs::write(
        root.join("enrollment.json"),
        serde_json::to_vec(&enrollment())?,
    )?;
    Ok(())
}

/// Interactive work on `REPOSITORY` at the exact `base` commit.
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
