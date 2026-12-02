fn policy() -> super::IsolationPolicy {
    super::IsolationPolicy {
        bubblewrap: "/missing/bwrap".into(),
        probe_program: "/usr/bin/true".into(),
        read_only_mounts: vec!["/usr".into()],
        read_only_data_mounts: Vec::new(),
        read_only_data_mount_roots: None,
        network: super::NetworkPolicy::Deny,
        cpu_seconds: 60,
        address_space_bytes: 268_435_456,
        maximum_file_bytes: 16_777_216,
        maximum_open_files: 64,
    }
}

#[test]
fn reviewed_runtime_authority_is_admitted_without_unrelated_host_paths() {
    let p = policy();
    assert!(p.admit().is_ok());
    let mut host = p.clone();
    host.network = super::NetworkPolicy::Host;
    assert!(host.admit().is_ok());
    let mut credentials = p;
    credentials.read_only_mounts.push("/etc".into());
    assert!(credentials.admit().is_err());
}

#[test]
fn data_mount_admission_rejects_duplicate_and_sensitive_paths() {
    let mut p = policy();
    p.read_only_data_mounts = vec!["/srv".into()];
    assert!(p.admit().is_ok());
    p.read_only_data_mounts.push("/srv".into());
    assert!(p.admit().is_err());
    p.read_only_data_mounts = vec!["/etc".into()];
    assert!(p.admit().is_err());
    p.read_only_data_mounts = vec!["/var/lib/kiln".into()];
    assert!(p.admit().is_ok());
}

#[test]
fn explicit_data_roots_extend_only_reviewed_families() {
    let mut p = policy();
    p.read_only_data_mount_roots = Some(vec!["/home".into()]);
    p.read_only_data_mounts = vec!["/home".into()];
    assert!(p.admit().is_ok());
    p.read_only_data_mount_roots = Some(vec!["/etc".into()]);
    assert!(p.admit().is_err());
    p.read_only_data_mount_roots = Some(vec!["relative".into()]);
    assert!(p.admit().is_err());
    p.read_only_data_mount_roots = Some(vec!["/srv".into(), "/srv".into()]);
    assert!(p.admit().is_err());
}

#[test]
fn unrelated_mounts_and_unavailable_backend_fail_closed() {
    let mut p = policy();
    assert!(super::preflight(&p).is_err());
    p.read_only_mounts.push("/home".into());
    assert!(p.admit().is_err());
    assert!(
        policy()
            .command(&super::runner::CommandInput {
                checkout: std::path::Path::new("/tmp/source"),
                directory: std::path::Path::new("/tmp/source"),
                program: std::path::Path::new("/home/token"),
                argv: &[],
                environment: &std::collections::BTreeMap::new(),
                observation: super::ObservationMount {
                    executable: std::path::Path::new("/observer"),
                    arguments: &[],
                    directory: std::path::Path::new("/metrics"),
                },
            })
            .is_err()
    );
}
