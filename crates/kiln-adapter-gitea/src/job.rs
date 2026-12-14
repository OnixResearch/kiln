use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;

use crate::domain;
use crate::url::admit_https_origin;

// r[impl kiln.gitea.profile] r[impl kiln.gitea.source] r[impl kiln.gitea.secrets]
kiln_forge_shell::define_forge_job_module!(
    prefix: "gitea",
    display_name: "Gitea",
    forbidden_env_prefixes: &["GITEA_", "FORGEJO_"],
    provider_id: "gitea-job-git-v1",
    extra_fields: {
        /// Reviewed HTTPS instance base, for example `https://git.example.com`.
        pub git_base: String,
    },
    admit_extra: |profile| {
        let origin = admit_https_origin(&profile.git_base, false)?;
        if origin.value != profile.git_base {
            return Err(domain(
                "gitea_job_origin",
                "gitea.job.git_base",
                "Gitea job Git base must be normalized without a trailing slash or default port",
            ));
        }
        Ok(())
    },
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
            "{}/{}/{}.git",
            profile.git_base.trim_end_matches('/'),
            profile.owner,
            profile.repository
        )
    },
    set_file_mode: |file, executable| {
        file.set_permissions(fs::Permissions::from_mode(if executable { 0o755 } else { 0o644 }))
    },
);
