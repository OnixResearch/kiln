use std::io::Read as _;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;

pub(crate) const COORDINATOR: &str = "britton-desktop";
pub(crate) const PEER: &str = "aspen3";
pub(crate) const PEER_NODE: &str = "aspen3-1.bison-tailor.ts.net.";
pub(crate) const REPOSITORY: &str = "onix/kiln";
pub(crate) const ACTOR: &str = "operator";

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const TAILSCALE: &str = r#"#!/bin/sh
printf '%s\n' "$3" >> "$0.log"
case "$3" in
  100.100.1.1) printf '{"Node":{"Name":"aspen3-1.bison-tailor.ts.net.","ID":1},"UserProfile":{"LoginName":"x"}}\n' ;;
  100.100.1.2) printf '{"Node":{"Name":"stranger.bison-tailor.ts.net."}}\n' ;;
  100.100.1.4) printf 'not json\n' ;;
  100.100.1.5) printf '{"Node":{"Name":"ASPEN1-1.bison-tailor.ts.net"}}\n' ;;
  *) echo "no such peer" >&2; exit 1 ;;
esac
"#;

static FAKE_TAILSCALE: std::sync::LazyLock<Result<std::path::PathBuf, String>> =
    std::sync::LazyLock::new(|| executable("tailscale", TAILSCALE));

pub(crate) fn fake_tailscale() -> TestResult<&'static std::path::Path> {
    FAKE_TAILSCALE
        .as_deref()
        .map_err(|err| std::io::Error::other(err.clone()).into())
}

pub(crate) fn content(character: char) -> TestResult<kiln_types::ContentId> {
    kiln_types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .map_err(|err| err.message.into())
}

pub(crate) fn enrollment() -> kiln_impl_core::Enrollment {
    kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from([REPOSITORY.to_owned()]),
        actors: std::collections::BTreeSet::from([ACTOR.to_owned()]),
    }
}

pub(crate) fn executable(name: &str, script: &str) -> Result<std::path::PathBuf, String> {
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

pub(crate) fn config(root: &std::path::Path, tailscale: &std::path::Path) -> serde_json::Value {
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

pub(crate) fn write_enrollment(root: &std::path::Path) -> TestResult {
    std::fs::write(
        root.join("enrollment.json"),
        serde_json::to_vec(&enrollment())?,
    )?;
    Ok(())
}

pub(crate) fn work(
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

pub(crate) struct Fixture {
    pub(crate) directory: tempfile::TempDir,
    pub(crate) service: std::sync::Arc<kiln_fleet::api::Service>,
}

pub(crate) fn fixture() -> TestResult<Fixture> {
    let directory = tempfile::tempdir()?;
    write_enrollment(directory.path())?;
    let document = config(directory.path(), fake_tailscale()?);
    let parsed = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = std::sync::Arc::new(kiln_fleet::api::Service::new(parsed)?);
    Ok(Fixture { directory, service })
}

pub(crate) fn request(
    method: &str,
    target: &str,
    body: Option<serde_json::Value>,
) -> kiln_fleet::http::Request {
    let (path, query) = match target.split_once('?') {
        Some((prefix, suffix)) => (prefix.to_owned(), Some(suffix.to_owned())),
        None => (target.to_owned(), None),
    };
    kiln_fleet::http::Request {
        method: method.to_owned(),
        path,
        query,
        body: body
            .map(|value| value.to_string().into_bytes())
            .unwrap_or_default(),
        headers: Vec::new(),
        authorization: None,
        if_none_match: None,
    }
}

impl Fixture {
    pub(crate) fn call(
        &self,
        machine: &str,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> kiln_fleet::http::Response {
        self.service.route(
            machine,
            &request(method, path, body),
            kiln_fleet::log::now_ms(),
        )
    }
}

pub(crate) fn claim_body(scope: &str, session: &str) -> serde_json::Value {
    serde_json::json!({
        "scope": scope,
        "tool": "omp",
        "session": session,
        "purpose": "edit the fleet crate"
    })
}

pub(crate) fn text<'a>(value: &'a serde_json::Value, pointer: &str) -> &'a str {
    value
        .pointer(pointer)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
}

pub(crate) fn serve(item: &Fixture) -> TestResult<String> {
    let listeners = kiln_fleet::server::bind(&["127.0.0.1:0".parse()?])?;
    let address = listeners.first().ok_or("no listener")?.local_addr()?;
    kiln_fleet::server::spawn(listeners, &item.service)?;
    Ok(format!("http://{address}"))
}

pub(crate) fn raw(server: &str, bytes: &[u8]) -> TestResult<String> {
    let mut stream = std::net::TcpStream::connect(server.trim_start_matches("http://"))?;
    stream.write_all(bytes)?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    Ok(response)
}

pub(crate) fn mcp_call(
    server: &mut kiln_fleet::mcp::McpServer,
    id: u64,
    method: &str,
    params: serde_json::Value,
) -> TestResult<serde_json::Value> {
    let line = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params
    })
    .to_string();
    let reply = server.handle_line(&line).ok_or("no reply")?;
    Ok(serde_json::from_str(&reply)?)
}
