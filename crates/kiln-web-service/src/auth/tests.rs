#[test]
fn feed_token_reloads_after_file_rotation() {
    use std::os::unix::fs::PermissionsExt as _;

    let directory = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let path = directory.path().join("feed.token");
    let first = "a".repeat(64);
    std::fs::write(&path, &first).unwrap_or_else(|_| unreachable!());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .unwrap_or_else(|_| unreachable!());
    let token = super::FeedToken::new(
        path.clone(),
        super::TokenVerifier::new(first.as_bytes()).unwrap_or_else(|_| unreachable!()),
    );
    assert!(token.matches(first.as_bytes()));
    let second = "b".repeat(64);
    std::fs::write(&path, &second).unwrap_or_else(|_| unreachable!());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .unwrap_or_else(|_| unreachable!());
    assert!(token.matches(second.as_bytes()));
    assert!(!token.matches(first.as_bytes()));
}

// r[verify kiln.web.authentication.scenario.operator] r[verify kiln.web.authentication.scenario.denied]
#[test]
fn bearer_roles_cannot_be_substituted_or_partially_matched() {
    let operator = "a".repeat(64);
    let worker = "b".repeat(64);
    let credentials = super::Credentials {
        operator: super::TokenVerifier::new(operator.as_bytes()).unwrap_or_else(|_| unreachable!()),
        worker: super::TokenVerifier::new(worker.as_bytes()).unwrap_or_else(|_| unreachable!()),
        viewers: Vec::new(),
        proxy: None,
        feed: None,
        access: crate::access::AccessProfile::default(),
    };
    assert!(matches!(
        credentials.authenticate(Some(&format!("Bearer {operator}"))),
        Some(crate::access::Principal {
            role: crate::engine::Role::Operator,
            ..
        })
    ));
    assert!(matches!(
        credentials.authenticate(Some(&format!("Bearer {worker}"))),
        Some(crate::access::Principal {
            role: crate::engine::Role::Worker,
            ..
        })
    ));
    assert!(
        credentials
            .authenticate(Some(&format!(
                "Bearer {}c",
                operator.chars().take(63).collect::<String>()
            )))
            .is_none()
    );
    assert!(
        credentials
            .authenticate(Some(&format!("Basic {operator}")))
            .is_none()
    );
    assert!(credentials.authenticate(None).is_none());
    assert!(credentials.authenticate(Some("Bearer a")).is_none());
}

// r[verify kiln.web.network.boundaries]
#[test]
fn proxy_identity_requires_distinct_credential_and_explicit_binding() {
    let secret = "c".repeat(64);
    let access: crate::access::AccessProfile = serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-access.v1",
        "proxy": {
            "listen_address": "127.0.0.1:8099",
            "credential_file": "/private/proxy",
            "tailscaled_socket_path": "/run/tailscale/tailscaled.sock",
            "principals": [{
                "user_id": "47256370424925063",
                "login_name": "reader@example.com",
                "label": "Reader",
                "role": "viewer"
            }]
        }
    }))
    .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
    let credentials = super::Credentials {
        operator: super::TokenVerifier::new("a".repeat(64).as_bytes())
            .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}")),
        worker: super::TokenVerifier::new("b".repeat(64).as_bytes())
            .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}")),
        viewers: vec![(
            crate::access::Principal {
                id: "viewer:private".into(),
                label: "Private viewer".into(),
                role: crate::engine::Role::Viewer,
                agent: None,
            },
            super::TokenVerifier::new("d".repeat(64).as_bytes())
                .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}")),
        )],
        proxy: Some(
            super::TokenVerifier::new(secret.as_bytes())
                .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}")),
        ),
        feed: None,
        access,
    };
    let id = "tailscale:47256370424925063";
    let admitted = credentials
        .authenticate_request(None, Some(&secret), Some(id))
        .unwrap_or_else(|| unreachable!("registered principal not admitted"));
    assert_eq!(admitted.id, id);
    assert_eq!(admitted.role, crate::engine::Role::Viewer);
    assert_eq!(admitted.label, "Reader");
    let viewer = credentials
        .authenticate(Some(&format!("Bearer {}", "d".repeat(64))))
        .unwrap_or_else(|| unreachable!("registered viewer not admitted"));
    assert_eq!(viewer.id, "viewer:private");
    assert_eq!(viewer.role, crate::engine::Role::Viewer);
    for (authorization, key, principal) in [
        (None, None, Some(id)),
        (None, Some(secret.as_str()), None),
        (None, Some(secret.as_str()), Some("tailscale:123")),
        (None, Some("wrong"), Some(id)),
        (Some("Bearer operator"), Some(secret.as_str()), Some(id)),
    ] {
        assert!(
            credentials
                .authenticate_request(authorization, key, principal)
                .is_none()
        );
    }
    assert!(credentials.authenticate_request(None, None, None).is_none());
}
