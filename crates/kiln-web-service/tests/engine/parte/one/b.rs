use std::os::unix::fs::PermissionsExt;

#[derive(Clone, Copy)]
enum TokenCase {
    PublicToken,
    ExecutableToken,
    LinkedToken,
    HardlinkedToken,
    MissingToken,
    ShortToken,
    NonhexToken,
    EqualTokens,
}

#[derive(Clone, Copy)]
enum KeyCase {
    FifoKey,
    PublicKey,
    LinkedKey,
    OversizeKey,
    MalformedKey,
    MismatchedCertificate,
}

#[derive(Clone, Copy)]
enum FsCase {
    StateSymlink,
    PublicState,
    RepositorySymlink,
    SocketSymlink,
    SocketFile,
    UnknownProfile,
}

fn apply_token_case(
    case: TokenCase,
    root: &std::path::Path,
    profile: &kiln_web_service::profile::ServiceProfile,
) -> crate::support::TestResult<&'static str> {
    match case {
        TokenCase::PublicToken => {
            std::fs::set_permissions(
                &profile.operator_token_file,
                std::fs::Permissions::from_mode(0o640),
            )
            .map_err(crate::support::err)?;
            Ok("public-token")
        }
        TokenCase::ExecutableToken => {
            std::fs::set_permissions(
                &profile.operator_token_file,
                std::fs::Permissions::from_mode(0o500),
            )
            .map_err(crate::support::err)?;
            Ok("executable-token")
        }
        TokenCase::LinkedToken => {
            std::fs::remove_file(&profile.operator_token_file).map_err(crate::support::err)?;
            std::os::unix::fs::symlink(&profile.worker_token_file, &profile.operator_token_file)
                .map_err(crate::support::err)?;
            Ok("linked-token")
        }
        TokenCase::HardlinkedToken => {
            std::fs::hard_link(&profile.operator_token_file, root.join("alias"))
                .map_err(crate::support::err)?;
            Ok("hardlinked-token")
        }
        TokenCase::MissingToken => {
            std::fs::remove_file(&profile.operator_token_file).map_err(crate::support::err)?;
            Ok("missing-token")
        }
        TokenCase::ShortToken => {
            std::fs::write(&profile.operator_token_file, [b'a'; 63])
                .map_err(crate::support::err)?;
            Ok("short-token")
        }
        TokenCase::NonhexToken => {
            std::fs::write(&profile.operator_token_file, [b'g'; 64])
                .map_err(crate::support::err)?;
            Ok("nonhex-token")
        }
        TokenCase::EqualTokens => {
            std::fs::write(&profile.worker_token_file, [b'a'; 64]).map_err(crate::support::err)?;
            Ok("equal-tokens")
        }
    }
}

fn apply_key_case(
    case: KeyCase,
    root: &std::path::Path,
    profile: &kiln_web_service::profile::ServiceProfile,
) -> crate::support::TestResult<&'static str> {
    match case {
        KeyCase::FifoKey => {
            std::fs::remove_file(&profile.tls.private_key_path).map_err(crate::support::err)?;
            nix::unistd::mkfifo(
                std::path::Path::new(&profile.tls.private_key_path),
                nix::sys::stat::Mode::S_IRUSR,
            )
            .map_err(crate::support::err)?;
            Ok("fifo-key")
        }
        KeyCase::PublicKey => {
            std::fs::set_permissions(
                &profile.tls.private_key_path,
                std::fs::Permissions::from_mode(0o644),
            )
            .map_err(crate::support::err)?;
            Ok("public-key")
        }
        KeyCase::LinkedKey => {
            std::fs::rename(&profile.tls.private_key_path, root.join("original-key"))
                .map_err(crate::support::err)?;
            std::os::unix::fs::symlink(root.join("original-key"), &profile.tls.private_key_path)
                .map_err(crate::support::err)?;
            Ok("linked-key")
        }
        KeyCase::OversizeKey => {
            std::fs::write(&profile.tls.private_key_path, vec![b'x'; 1_048_577])
                .map_err(crate::support::err)?;
            Ok("oversize-key")
        }
        KeyCase::MalformedKey => {
            std::fs::write(&profile.tls.private_key_path, b"not a key")
                .map_err(crate::support::err)?;
            Ok("malformed-key")
        }
        KeyCase::MismatchedCertificate => {
            std::fs::write(&profile.tls.certificate_path, super::helpers::CA)
                .map_err(crate::support::err)?;
            Ok("mismatched-certificate")
        }
    }
}

fn apply_fs_case(
    case: FsCase,
    root: &std::path::Path,
    profile: &kiln_web_service::profile::ServiceProfile,
    path: &std::path::Path,
) -> crate::support::TestResult<&'static str> {
    let project = profile
        .projects
        .first()
        .ok_or_else(|| "fixture project missing".to_owned())?;
    match case {
        FsCase::StateSymlink => {
            std::os::unix::fs::symlink(root.join("repository"), &profile.state_directory)
                .map_err(crate::support::err)?;
            Ok("state-symlink")
        }
        FsCase::PublicState => {
            std::fs::create_dir(&profile.state_directory).map_err(crate::support::err)?;
            std::fs::set_permissions(
                &profile.state_directory,
                std::fs::Permissions::from_mode(0o755),
            )
            .map_err(crate::support::err)?;
            Ok("public-state")
        }
        FsCase::RepositorySymlink => {
            let repository = &project.repository_path;
            std::fs::rename(repository, root.join("original-repository"))
                .map_err(crate::support::err)?;
            std::os::unix::fs::symlink(root.join("original-repository"), repository)
                .map_err(crate::support::err)?;
            Ok("repository-symlink")
        }
        FsCase::SocketSymlink => {
            std::os::unix::fs::symlink(root.join("missing"), &project.workflow.socket_path)
                .map_err(crate::support::err)?;
            Ok("socket-symlink")
        }
        FsCase::SocketFile => {
            std::fs::write(&project.workflow.socket_path, b"not a socket")
                .map_err(crate::support::err)?;
            Ok("socket-file")
        }
        FsCase::UnknownProfile => {
            let mut value = serde_json::to_value(profile).map_err(crate::support::err)?;
            crate::support::client::set(
                &mut value,
                "deployment_override",
                serde_json::json!(true),
            )?;
            let encoded = serde_json::to_vec(&value).map_err(crate::support::err)?;
            std::fs::write(path, encoded).map_err(crate::support::err)?;
            Ok("unknown-profile")
        }
    }
}

fn check_rejected(
    label: &str,
    is_state_symlink: bool,
    profile: &kiln_web_service::profile::ServiceProfile,
    path: &std::path::Path,
) -> crate::support::TestResult {
    let before = if is_state_symlink {
        std::collections::BTreeMap::new()
    } else {
        super::helpers::snapshot(&profile.state_directory)?
    };
    assert!(kiln_web_service::server::check(path).is_err(), "{label}");
    if !is_state_symlink {
        assert_eq!(
            super::helpers::snapshot(&profile.state_directory)?,
            before,
            "{label}"
        );
    }
    Ok(())
}

// r[verify kiln.web.deploy.runtime.scenario.denied]
#[test]
fn preflight_rejects_unsafe_secrets_tls_and_filesystem_inputs_without_state()
-> crate::support::TestResult {
    for case in [
        TokenCase::PublicToken,
        TokenCase::ExecutableToken,
        TokenCase::LinkedToken,
        TokenCase::HardlinkedToken,
        TokenCase::MissingToken,
        TokenCase::ShortToken,
        TokenCase::NonhexToken,
        TokenCase::EqualTokens,
    ] {
        let (root, profile, path) = super::helpers::runtime_fixture()?;
        super::helpers::set_secret_permissions(&profile, 0o600)?;
        let label = apply_token_case(case, root.path(), &profile)?;
        check_rejected(label, false, &profile, &path)?;
    }
    for case in [
        KeyCase::FifoKey,
        KeyCase::PublicKey,
        KeyCase::LinkedKey,
        KeyCase::OversizeKey,
        KeyCase::MalformedKey,
        KeyCase::MismatchedCertificate,
    ] {
        let (root, profile, path) = super::helpers::runtime_fixture()?;
        super::helpers::set_secret_permissions(&profile, 0o600)?;
        let label = apply_key_case(case, root.path(), &profile)?;
        check_rejected(label, false, &profile, &path)?;
    }
    for case in [
        FsCase::StateSymlink,
        FsCase::PublicState,
        FsCase::RepositorySymlink,
        FsCase::SocketSymlink,
        FsCase::SocketFile,
        FsCase::UnknownProfile,
    ] {
        let (root, profile, path) = super::helpers::runtime_fixture()?;
        super::helpers::set_secret_permissions(&profile, 0o600)?;
        let label = apply_fs_case(case, root.path(), &profile, &path)?;
        check_rejected(label, matches!(case, FsCase::StateSymlink), &profile, &path)?;
    }
    Ok(())
}
