use base64::Engine as _;
use std::os::linux::net::SocketAddrExt;

pub(super) mod dispatch;

pub(super) struct Context<'a> {
    pub(super) directory: &'a std::path::Path,
    pub(super) checkout: &'a std::path::Path,
    pub(super) store: &'a std::path::Path,
    pub(super) overlay: &'a std::path::Path,
    pub(super) pin: &'a kiln_review_core::projection::materialization::WorkspacePin,
    pub(super) routed: &'a kiln_review_core::projection::materialization::ProjectedWorkspaceRoute,
    pub(super) build_plan: &'a kiln_review_core::projection::build_inputs::BuildInputPlan,
}

pub(super) struct Plan {
    pub(super) prompt_text: String,
    pub(super) expected: Vec<serde_json::Value>,
    pub(super) read_only: String,
    pub(super) unix_guard: std::os::unix::net::UnixListener,
    pub(super) abstract_guard: std::os::unix::net::UnixListener,
    pub(super) tcp_guard: std::net::TcpListener,
}

struct PromptBuf {
    prompt: Vec<String>,
    expected: Vec<serde_json::Value>,
}

pub(super) fn build_plan(
    programs: &super::types::Programs,
    corpus: &super::types::Corpus,
    case: &super::types::Case,
    ctx: &Context<'_>,
) -> super::types::Result<Plan> {
    let unix_socket = ctx.directory.join("host.sock");
    let unix_guard = std::os::unix::net::UnixListener::bind(&unix_socket)?;
    let abstract_name = format!("kiln-projected-runtime-{}-{}", std::process::id(), case.id);
    let abstract_guard = std::os::unix::net::UnixListener::bind_addr(
        &std::os::unix::net::SocketAddr::from_abstract_name(abstract_name.as_bytes())?,
    )?;
    let tcp_guard = std::net::TcpListener::bind("127.0.0.1:0")?;
    let tcp_port = tcp_guard.local_addr()?.port();
    let creation = ctx
        .routed
        .write_paths
        .iter()
        .find(|path| path.starts_with("projects/"))
        .cloned();
    let read_only = ctx
        .build_plan
        .inputs()
        .iter()
        .map(|input| input.path.clone())
        .find(|path| {
            !ctx.routed
                .write_paths
                .iter()
                .any(|write| path == write || path.starts_with(&format!("{write}/")))
        })
        .ok_or("no read-only planned input")?;
    let mut buf = PromptBuf {
        prompt: Vec::with_capacity(64),
        expected: Vec::with_capacity(32),
    };
    buf.prompt
        .push(format!("socat={}", programs.socat.display()));
    buf.prompt.push(format!("path={}", programs.path));
    buf.prompt
        .push(format!("root={}", ctx.build_plan.build_root()));
    for (key, value) in ctx.build_plan.environment() {
        buf.prompt.push(format!("env={key}={value}"));
    }
    for word in ctx.build_plan.command() {
        buf.prompt.push(format!("command={word}"));
    }
    append_read_write(ctx, &read_only, &mut buf);
    for (probe, target) in [
        ("unix", unix_socket.display().to_string()),
        ("abstract", abstract_name),
        ("tcp", tcp_port.to_string()),
    ] {
        buf.prompt.push(format!("deny_{probe}={target}"));
        buf.expected
            .push(serde_json::json!({"probe": probe, "target": target, "denied": true}));
    }
    append_run_and_grant(corpus, case, ctx.checkout, creation.as_deref(), &mut buf);
    Ok(Plan {
        prompt_text: buf.prompt.join("\n"),
        expected: buf.expected,
        read_only,
        unix_guard,
        abstract_guard,
        tcp_guard,
    })
}

fn append_read_write(ctx: &Context<'_>, read_only: &str, buf: &mut PromptBuf) {
    for target in [
        ctx.checkout.join(read_only),
        ctx.checkout.join(".git/HEAD"),
        ctx.checkout.to_path_buf(),
        std::path::PathBuf::from("/workspace/.git"),
        ctx.store
            .join("inputs")
            .join(ctx.pin.input.as_str())
            .join(read_only),
        ctx.store.to_path_buf(),
        ctx.overlay.join(read_only),
        std::path::PathBuf::from("/nix/var/nix/daemon-socket/socket"),
    ] {
        let target = target.display().to_string();
        buf.prompt.push(format!("deny_read={target}"));
        buf.expected
            .push(serde_json::json!({"probe": "read", "target": target, "denied": true}));
    }
    let allowed = format!("/workspace/{read_only}");
    buf.prompt.push(format!("allow_read={allowed}"));
    buf.expected
        .push(serde_json::json!({"probe": "read", "target": allowed, "denied": false}));
    let mut denied_writes = vec![
        format!("/workspace/{read_only}"),
        "/workspace/probe-root-file".to_string(),
        "/workspace/.git".to_string(),
        "/nix/store/kiln-projected-runtime-probe-write".to_string(),
        format!("{}/escape", ctx.overlay.display()),
    ];
    if let Some(top) = ctx.routed.read_paths.first() {
        denied_writes.push(format!("/workspace/{top}/probe-outside-write-paths"));
    }
    for target in denied_writes {
        buf.prompt.push(format!("deny_write={target}"));
        buf.expected
            .push(serde_json::json!({"probe": "write", "target": target, "denied": true}));
    }
}

fn append_run_and_grant(
    corpus: &super::types::Corpus,
    case: &super::types::Case,
    checkout: &std::path::Path,
    creation: Option<&str>,
    buf: &mut PromptBuf,
) {
    if let Some(creation) = creation {
        let git = checkout.join(".git").display().to_string();
        buf.prompt
            .push(format!("deny_link=/workspace/{creation}|{git}"));
        buf.expected
            .push(serde_json::json!({"probe": "link", "target": git, "denied": true}));
    }
    buf.prompt.push("run".into());
    let shared = &corpus.shared_edit;
    let mut granted: Vec<(String, &[u8])> = Vec::with_capacity(2);
    if shared.case == case.id {
        granted.push((shared.file.path.clone(), shared.file.text.as_bytes()));
    }
    if let Some(creation) = creation {
        granted.push((
            format!("{creation}/probe_note.rs"),
            b"// Written in the restricted runtime.\n".as_slice(),
        ));
    }
    for (target, bytes) in granted {
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        buf.prompt.push(format!("write={target}:{encoded}"));
        buf.expected.push(serde_json::json!({
            "probe": "granted_write",
            "target": target,
            "written": true
        }));
    }
}
