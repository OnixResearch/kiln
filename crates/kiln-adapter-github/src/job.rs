use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;

// r[impl kiln.github.profile] r[impl kiln.github.source] r[impl kiln.github.secrets]
kiln_forge_shell::define_forge_job_module!(
    prefix: "github",
    display_name: "GitHub",
    forbidden_env_prefixes: &["GITHUB_"],
    provider_id: "github-job-git-v1",
    stream_ty: UnixStream,
    listener_ty: UnixListener,
    bind: |socket_path| {
        let listener = UnixListener::bind(socket_path)?;
        listener.set_nonblocking(true)?;
        Ok(listener)
    },
    connect: |socket_path| { UnixStream::connect(socket_path) },
    spawn_detached: |command| { command.process_group(0).spawn() },
    remote_url: |profile| {
        format!(
            "https://github.com/{}/{}.git",
            profile.owner, profile.repository
        )
    },
    set_file_mode: |file, executable| {
        file.set_permissions(fs::Permissions::from_mode(if executable { 0o755 } else { 0o644 }))
    },
);
