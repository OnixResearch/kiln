use super::*;

// r[verify kiln.gitea.profile] r[verify kiln.gitea.source]
kiln_forge_shell::define_forge_job_tests!(
    prefix: "gitea",
    display_name: "Gitea",
    forbidden_env_var: "GITEA_TOKEN",
    make_profile: |script| {
        JobProfile {
            schema_version: JOB_SCHEMA_VERSION,
            owner: "example".to_owned(),
            repository: "project".to_owned(),
            git_base: "https://git.example.com".to_owned(),
            program_path: PathBuf::from("/bin/sh"),
            args: vec!["-c".to_owned(), script.to_owned()],
            environment: BTreeMap::from([("CI".to_owned(), "true".to_owned())]),
            source_secret: None,
            snapshot_limits: GitSnapshotLimits {
                max_entries: 32,
                max_path_bytes: 256,
                max_file_bytes: 4096,
                max_total_bytes: 8192,
            },
            maximum_transfer_bytes: 1_048_576,
            acquisition_timeout_ms: 5000,
            command_timeout_ms: 2000,
            maximum_output_bytes: 1024,
            teardown_grace_ms: 1000,
        }
    },
);
