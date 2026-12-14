use crate::profile::AdmittedGithubConfig;

// r[verify kiln.dashboard.repositories.github_export]
// r[verify kiln.dashboard.repositories.github_export.scenario.admission]
kiln_forge_shell::define_forge_export_tests!(
    prefix: "github",
    admitted_ty: AdmittedGithubConfig,
    admit_config: crate::profile::admit_config,
    load_config: crate::profile::load_config,
    open_store: crate::server::open_store,
    plan_event: crate::service::plan_event,
    run_record: crate::service::RunRecord,
    run_phase: crate::service::RunPhase,
    observation_schema: crate::export::OBSERVATION_SCHEMA,
    max_event_identity_bytes: crate::export::MAXIMUM_EVENT_IDENTITY_BYTES,
    encode_observation: crate::export::encode_observation,
    export_observation: crate::export::export_observation,
    make_symlink: |target, link| {
        std::os::unix::fs::symlink(target, link).unwrap_or_else(|_| unreachable!());
    },
    make_executable: |program| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o700))
            .unwrap_or_else(|_| unreachable!());
    },
    bind_and_assert_idle_socket: |socket_path, run_export| {
        use std::os::unix::net::UnixListener;
        let listener = UnixListener::bind(socket_path).unwrap_or_else(|_| unreachable!());
        listener
            .set_nonblocking(true)
            .unwrap_or_else(|_| unreachable!());
        run_export();
        assert_eq!(
            listener
                .accept()
                .err()
                .unwrap_or_else(|| unreachable!())
                .kind(),
            std::io::ErrorKind::WouldBlock
        );
    },
);
