#[derive(Clone, Copy)]
enum ProjectCase {
    OperationIdentity,
    RepositoryPath,
    Reference,
    Label,
}

#[derive(Clone, Copy)]
enum ServiceCase {
    OperatorToken,
    WorkerToken,
    CertificatePath,
    Origin,
    ServiceId,
    StateDirectory,
    MaxRuns,
    MaxProjects,
}

#[derive(Clone, Copy)]
enum SuffixCase {
    DuplicateId,
    SwappedOrder,
    RemovedExisting,
    UnsupportedAdapter,
}

fn mutate_project_case(
    case: ProjectCase,
    previous: &kiln_web_service::profile::ServiceProfile,
    next: &mut kiln_web_service::profile::ServiceProfile,
) -> crate::support::TestResult<usize> {
    let existing = next
        .projects
        .first_mut()
        .ok_or_else(|| "existing project missing".to_owned())?;
    match case {
        ProjectCase::OperationIdentity => {
            existing
                .workflow
                .nodes
                .first_mut()
                .ok_or_else(|| "existing node missing".to_owned())?
                .operation_identity = "b".repeat(64);
            Ok(0)
        }
        ProjectCase::RepositoryPath => {
            existing.repository_path = previous.state_directory.join("other");
            Ok(1)
        }
        ProjectCase::Reference => {
            existing.reference = "refs/heads/other".into();
            Ok(2)
        }
        ProjectCase::Label => {
            existing.label = "Changed existing meaning".into();
            Ok(3)
        }
    }
}

fn mutate_service_case(
    case: ServiceCase,
    previous: &kiln_web_service::profile::ServiceProfile,
    next: &mut kiln_web_service::profile::ServiceProfile,
) -> usize {
    match case {
        ServiceCase::OperatorToken => {
            next.operator_token_file = previous.state_directory.join("operator.token");
            4
        }
        ServiceCase::WorkerToken => {
            next.worker_token_file = previous.state_directory.join("worker.token");
            5
        }
        ServiceCase::CertificatePath => {
            next.tls.certificate_path = "/different/cert.pem".into();
            6
        }
        ServiceCase::Origin => {
            next.origin = "https://different.invalid".into();
            7
        }
        ServiceCase::ServiceId => {
            next.service_id = "different".into();
            8
        }
        ServiceCase::StateDirectory => {
            next.state_directory = previous.state_directory.join("other");
            9
        }
        ServiceCase::MaxRuns => {
            next.bounds.max_runs += 1;
            10
        }
        ServiceCase::MaxProjects => {
            next.bounds.max_projects = 1;
            11
        }
    }
}

fn mutate_suffix_case(
    case: SuffixCase,
    next: &mut kiln_web_service::profile::ServiceProfile,
) -> crate::support::TestResult<usize> {
    match case {
        SuffixCase::DuplicateId => {
            next.projects
                .get_mut(1)
                .ok_or_else(|| "appended project missing".to_owned())?
                .id = "fixture".into();
            Ok(12)
        }
        SuffixCase::SwappedOrder => {
            next.projects.swap(0, 1);
            Ok(13)
        }
        SuffixCase::RemovedExisting => {
            next.projects.remove(0);
            Ok(14)
        }
        SuffixCase::UnsupportedAdapter => {
            next.projects
                .get_mut(1)
                .ok_or_else(|| "appended project missing".to_owned())?
                .workflow
                .nodes
                .first_mut()
                .ok_or_else(|| "appended node missing".to_owned())?
                .adapter_kind = "unsupported".into();
            Ok(15)
        }
    }
}

fn assert_extension_rejected(
    previous: &kiln_web_service::profile::ServiceProfile,
    next: &kiln_web_service::profile::ServiceProfile,
    original: &(String, Vec<u8>),
    index: usize,
) -> crate::support::TestResult {
    assert!(
        kiln_web_service::engine::extend_projects(previous, next).is_err(),
        "case {index}"
    );
    assert_eq!(super::helpers::stored(previous)?, *original, "case {index}");
    Ok(())
}

#[test]
fn project_extension_rejects_existing_authority_changes_and_invalid_suffix_without_rebinding()
-> crate::support::TestResult {
    let (_root, previous, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    drop(crate::support::env::open(previous.clone(), backend)?);
    let original = super::helpers::stored(&previous)?;
    for case in [
        ProjectCase::OperationIdentity,
        ProjectCase::RepositoryPath,
        ProjectCase::Reference,
        ProjectCase::Label,
    ] {
        let mut next = super::helpers::appended(&previous)?;
        let index = mutate_project_case(case, &previous, &mut next)?;
        assert_extension_rejected(&previous, &next, &original, index)?;
    }
    for case in [
        ServiceCase::OperatorToken,
        ServiceCase::WorkerToken,
        ServiceCase::CertificatePath,
        ServiceCase::Origin,
        ServiceCase::ServiceId,
        ServiceCase::StateDirectory,
        ServiceCase::MaxRuns,
        ServiceCase::MaxProjects,
    ] {
        let mut next = super::helpers::appended(&previous)?;
        let index = mutate_service_case(case, &previous, &mut next);
        assert_extension_rejected(&previous, &next, &original, index)?;
    }
    for case in [
        SuffixCase::DuplicateId,
        SuffixCase::SwappedOrder,
        SuffixCase::RemovedExisting,
        SuffixCase::UnsupportedAdapter,
    ] {
        let mut next = super::helpers::appended(&previous)?;
        let index = mutate_suffix_case(case, &mut next)?;
        assert_extension_rejected(&previous, &next, &original, index)?;
    }
    Ok(())
}

fn inject_db_fault(
    profile: &kiln_web_service::profile::ServiceProfile,
    is_corrupt: bool,
) -> crate::support::TestResult {
    let connection = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(crate::support::err)?;
    if is_corrupt {
        connection
            .execute(
                "UPDATE service_state SET state=?1 WHERE id=1",
                [b"malformed state".as_slice()],
            )
            .map_err(crate::support::err)?;
        return Ok(());
    }
    connection
        .execute_batch(
            "CREATE TRIGGER reject_extension BEFORE UPDATE OF profile ON service_state BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
        )
        .map_err(crate::support::err)
}

#[test]
fn project_extension_preserves_binding_on_corruption_and_transaction_failure()
-> crate::support::TestResult {
    for is_corrupt in [false, true] {
        let (_root, previous, _) = crate::support::env::fixture()?;
        let backend =
            std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
        drop(crate::support::env::open(previous.clone(), backend)?);
        inject_db_fault(&previous, is_corrupt)?;
        let original = super::helpers::stored(&previous)?;
        let next = super::helpers::appended(&previous)?;
        assert!(kiln_web_service::engine::extend_projects(&previous, &next).is_err());
        assert_eq!(super::helpers::stored(&previous)?, original);
    }
    Ok(())
}
