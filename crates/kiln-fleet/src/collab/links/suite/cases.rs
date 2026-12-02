//! Validation, visibility, ownership, CAS, and atomic persistence test cases.

#[test]
fn derive_id_and_validators_enforce_hygiene() -> Result<(), String> {
    assert_eq!(
        super::super::derive_connection_id("alice@onix.dev", "Alice Local HC")
            .map(kiln_fleet_core::wire_types::HcConnectionId::into_inner),
        Ok("alice-alice-local-hc".to_owned())
    );
    assert_eq!(
        super::super::derive_connection_id("all", "")
            .map(kiln_fleet_core::wire_types::HcConnectionId::into_inner),
        Ok("all-user".to_owned())
    );
    assert!(super::super::derive_connection_id("!!!", "   ").is_err());

    assert_eq!(
        super::super::validate_socket_path(Some("/run/user/1001/herdr-core/daemon.sock")),
        Ok(Some("/run/user/1001/herdr-core/daemon.sock".to_owned()))
    );
    for bad in [
        "",
        "relative.sock",
        "/run/../etc/passwd",
        "/run/user/1001/\nbad.sock",
    ] {
        assert!(
            super::super::validate_socket_path(Some(bad)).is_err(),
            "{bad:?}"
        );
    }

    assert_eq!(
        super::super::validate_herdr_machine(Some("alice-host_01.local")),
        Ok(Some("alice-host_01.local".to_owned()))
    );
    for bad in ["", "-bad", "bad..alias", "a/b", "bad alias"] {
        assert!(
            super::super::validate_herdr_machine(Some(bad)).is_err(),
            "{bad:?}"
        );
    }
    Ok(())
}

fn verify_visibility_and_rejections(
    store: &super::super::HcConnectionStore,
    alice: &kiln_fleet_core::multi_user::PrincipalIdentity,
    bob: &kiln_fleet_core::multi_user::PrincipalIdentity,
) -> Result<u64, String> {
    let alice_list = store
        .list_for(alice, None)
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(alice_list.connections.len(), 1);
    assert_eq!(
        alice_list.connections.first().map(|c| c.id.as_str()),
        Some("all")
    );
    let bob_list = store
        .list_for(bob, None)
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(bob_list.connections.len(), 2);

    let hijack = kiln_fleet_core::wire_types::HcConnectionRegisterRequest {
        id: Some(kiln_fleet_core::wire_types::HcConnectionId::parse(
            "bob-hijack",
        )?),
        label: "Hijack".to_owned(),
        owner: Some(kiln_fleet_core::wire_types::TenantId::parse(
            "bob@onix.dev",
        )?),
        machine: None,
        socket_path: None,
        herdr_machine: None,
        expected_rv: None,
    };
    assert!(matches!(
        store.register(&hijack, alice, None, 100),
        Err(super::super::HcConnectionError::Forbidden {
            code: "fleet_hc_connection_forbidden",
            ..
        })
    ));
    let reserved = kiln_fleet_core::wire_types::HcConnectionRegisterRequest {
        id: Some(kiln_fleet_core::wire_types::HcConnectionId::all()),
        label: "All Override".to_owned(),
        owner: None,
        machine: None,
        socket_path: None,
        herdr_machine: None,
        expected_rv: None,
    };
    assert!(matches!(
        store.register(&reserved, alice, None, 100),
        Err(super::super::HcConnectionError::Invalid {
            code: "fleet_hc_connection_reserved",
            ..
        })
    ));
    Ok(alice_list.rv)
}

fn verify_register_and_reload(
    store: &super::super::HcConnectionStore,
    cfg: &crate::config::FleetConfig,
    alice: &kiln_fleet_core::multi_user::PrincipalIdentity,
    admin: &kiln_fleet_core::multi_user::PrincipalIdentity,
    initial_rv: u64,
) -> Result<(super::super::HcConnectionStore, u64), String> {
    let bad_cas = kiln_fleet_core::wire_types::HcConnectionRegisterRequest {
        id: Some(kiln_fleet_core::wire_types::HcConnectionId::parse(
            "alice-local",
        )?),
        label: "Alice Local".to_owned(),
        owner: None,
        machine: Some(kiln_fleet_core::wire_types::MachineLabel::parse("aspen3")?),
        socket_path: Some("/run/user/1001/herdr-core/daemon.sock".to_owned()),
        herdr_machine: Some("alice-box".to_owned()),
        expected_rv: Some(99),
    };
    assert!(matches!(
        store.register(&bad_cas, alice, None, 100),
        Err(super::super::HcConnectionError::Conflict {
            code: "fleet_cas_conflict",
            ..
        })
    ));

    let mut ok_req = bad_cas;
    ok_req.expected_rv = Some(initial_rv);
    let (created, new_rv) = store
        .register(&ok_req, alice, None, 200)
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(created.id, "alice-local");
    assert_eq!(created.owner, "alice@onix.dev");
    assert_eq!(created.source, "dynamic");
    assert_eq!(new_rv, initial_rv + 1);

    let path = super::super::connections_path_for(&cfg.implementer.database);
    assert!(path.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path)
            .map_err(|err| err.to_string())?
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    let reloaded = super::super::HcConnectionStore::load(cfg)?;
    let admin_list = reloaded
        .list_for(admin, None)
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(admin_list.connections.len(), 3);
    Ok((reloaded, new_rv))
}

fn verify_removal_and_cas(
    reloaded: &super::super::HcConnectionStore,
    alice: &kiln_fleet_core::multi_user::PrincipalIdentity,
    bob: &kiln_fleet_core::multi_user::PrincipalIdentity,
    admin: &kiln_fleet_core::multi_user::PrincipalIdentity,
    new_rv: u64,
) -> Result<(), String> {
    assert!(matches!(
        reloaded.resolve_for(Some("alice-local"), bob, None),
        Err(super::super::HcConnectionError::Forbidden {
            code: "fleet_hc_connection_forbidden",
            ..
        })
    ));
    let rm_alice = kiln_fleet_core::wire_types::HcConnectionRemoveRequest {
        id: kiln_fleet_core::wire_types::HcConnectionId::parse("alice-local")?,
        expected_rv: None,
    };
    assert!(matches!(
        reloaded.remove(&rm_alice, bob),
        Err(super::super::HcConnectionError::Forbidden {
            code: "fleet_hc_connection_forbidden",
            ..
        })
    ));
    assert!(matches!(
        reloaded.remove(
            &kiln_fleet_core::wire_types::HcConnectionRemoveRequest {
                id: kiln_fleet_core::wire_types::HcConnectionId::all(),
                expected_rv: None,
            },
            admin,
        ),
        Err(super::super::HcConnectionError::Invalid {
            code: "fleet_hc_connection_reserved",
            ..
        })
    ));
    assert!(matches!(
        reloaded.remove(
            &kiln_fleet_core::wire_types::HcConnectionRemoveRequest {
                id: kiln_fleet_core::wire_types::HcConnectionId::parse("bob-static")?,
                expected_rv: None,
            },
            admin,
        ),
        Err(super::super::HcConnectionError::Conflict {
            code: "fleet_hc_connection_static",
            ..
        })
    ));

    let (removed_id, after_rm_rv) = reloaded
        .remove(
            &kiln_fleet_core::wire_types::HcConnectionRemoveRequest {
                id: kiln_fleet_core::wire_types::HcConnectionId::parse("alice-local")?,
                expected_rv: Some(new_rv),
            },
            alice,
        )
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(removed_id, "alice-local");
    assert_eq!(after_rm_rv, new_rv + 1);
    Ok(())
}

#[test]
fn store_enforces_visibility_ownership_cas_and_atomic_persistence() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let cfg = super::sample_config(
        dir.path(),
        serde_json::json!({
            "bob-static": {
                "owner": "bob@onix.dev",
                "label": "Bob Static",
                "executable": "/usr/bin/hc",
                "socket_path": "/run/user/1002/herdr-core/daemon.sock",
                "machine": "aspen3"
            }
        }),
    )?;
    let store = super::super::HcConnectionStore::load(&cfg)?;
    let alice = super::principal(
        "alice@onix.dev",
        kiln_fleet_core::tokens::TokenRole::RepoWriter,
    );
    let bob = super::principal(
        "bob@onix.dev",
        kiln_fleet_core::tokens::TokenRole::RepoWriter,
    );
    let admin = super::principal("admin@onix.dev", kiln_fleet_core::tokens::TokenRole::Admin);

    let initial_rv = verify_visibility_and_rejections(&store, &alice, &bob)?;
    let (reloaded, new_rv) = verify_register_and_reload(&store, &cfg, &alice, &admin, initial_rv)?;
    verify_removal_and_cas(&reloaded, &alice, &bob, &admin, new_rv)
}
