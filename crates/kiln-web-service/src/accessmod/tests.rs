fn proxy() -> super::ProxyProfile {
    super::ProxyProfile {
        listen_address: "127.0.0.1:8089"
            .parse()
            .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}")),
        credential_file: "/private/proxy".into(),
        tailscaled_socket_path: "/run/tailscale/tailscaled.sock".into(),
        principals: vec![super::TailnetBinding {
            user_id: "123".into(),
            login_name: "operator@example.com".into(),
            label: "Operator".into(),
            role: super::BrowserRole::Viewer,
            agent: None,
        }],
    }
}

#[test]
fn whois_requires_exact_registered_user_and_untagged_node() {
    let valid = br#"{"Node":{"User":123,"Tags":[]},"UserProfile":{"ID":123,"LoginName":"operator@example.com"}}"#;
    let admitted = super::whois::admit_peer(&proxy(), valid)
        .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
    assert_eq!(admitted.id, "tailscale:123");
    assert_eq!(admitted.role, crate::engine::Role::Viewer);
    for denied in [
        br#"{"Node":{"User":123,"Tags":[]},"UserProfile":{"ID":123,"LoginName":"forged@example.com"}}"#.as_slice(),
        br#"{"Node":{"User":124,"Tags":[]},"UserProfile":{"ID":123,"LoginName":"operator@example.com"}}"#,
        br#"{"Node":{"User":123,"Tags":["tag:server"]},"UserProfile":{"ID":123,"LoginName":"operator@example.com"}}"#,
        br#"{"UserProfile":{"ID":123,"LoginName":"operator@example.com"}}"#,
    ] {
        assert!(super::whois::admit_peer(&proxy(), denied).is_err());
    }
}

#[test]
fn map_never_admits_wildcard_or_public_resolver() {
    let mut profile = super::AccessProfile {
        proxy: Some(proxy()),
        ..super::AccessProfile::default()
    };
    assert!(profile.admit().is_ok());
    profile
        .proxy
        .as_mut()
        .unwrap_or_else(|| unreachable!("proxy fixture missing"))
        .listen_address = "0.0.0.0:8089"
        .parse()
        .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
    assert!(profile.admit().is_err());
    profile
        .proxy
        .as_mut()
        .unwrap_or_else(|| unreachable!("proxy fixture missing"))
        .listen_address = "127.0.0.1:8089"
        .parse()
        .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
    let mut invalid = serde_json::to_value(&profile)
        .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
    *invalid
        .pointer_mut("/proxy/principals/0/role")
        .unwrap_or_else(|| unreachable!("principal fixture missing")) = serde_json::json!("worker");
    assert!(serde_json::from_value::<super::AccessProfile>(invalid).is_err());
    profile
        .proxy
        .as_mut()
        .unwrap_or_else(|| unreachable!("proxy fixture missing"))
        .principals
        .first_mut()
        .unwrap_or_else(|| unreachable!("principal fixture missing"))
        .login_name = "*".into();
    assert!(profile.admit().is_err());
}

#[test]
fn localapi_resolver_preserves_large_user_ids_and_rejects_non_tailnet_peers() {
    use std::io::{BufRead as _, Write as _};
    let directory =
        tempfile::tempdir().unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
    let mut profile = proxy();
    profile.tailscaled_socket_path = directory.path().join("tailscaled.sock");
    profile
        .principals
        .first_mut()
        .unwrap_or_else(|| unreachable!("principal fixture missing"))
        .user_id = "47256370424925063".into();
    let listener = std::os::unix::net::UnixListener::bind(&profile.tailscaled_socket_path)
        .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
    let responder = std::thread::spawn(move || {
        let (mut stream, _) = listener
            .accept()
            .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
        let mut request = std::io::BufReader::new(&mut stream);
        let mut first = String::new();
        request
            .read_line(&mut first)
            .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
        assert!(first.starts_with("GET /localapi/v0/whois?addr=100.110.43.11%3A8443 HTTP/1.1"));
        for _ in 0..64 {
            let mut line = String::new();
            request
                .read_line(&mut line)
                .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
            if line == "\r\n" {
                break;
            }
            assert!(!line.is_empty());
        }
        let body = br#"{"Node":{"User":47256370424925063,"Tags":[]},"UserProfile":{"ID":47256370424925063,"LoginName":"operator@example.com"}}"#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
        stream
            .write_all(body)
            .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
    });
    let resolver = super::IdentityResolver::new(&profile)
        .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
    assert!(resolver.resolve(&profile, "127.0.0.1:8443").is_err());
    let principal = resolver
        .resolve(&profile, "100.110.43.11:8443")
        .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
    assert_eq!(principal.id, "tailscale:47256370424925063");
    assert_eq!(principal.role, crate::engine::Role::Viewer);
    responder
        .join()
        .unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"));
}

fn agent_profile(agent: Option<super::AgentDeclaration>) -> super::AccessProfile {
    super::AccessProfile {
        schema: "kiln.web-access.v1".into(),
        viewers: vec![super::ViewerBinding {
            id: "agent".into(),
            label: "Agent viewer".into(),
            token_file: std::path::PathBuf::from("/tmp/agent.token"),
            agent,
        }],
        proxy: None,
    }
}

#[test]
fn agent_declarations_are_bounded_and_collected() {
    let agent = super::AgentDeclaration {
        harness: "omp".into(),
        model: Some("deepseek".into()),
    };
    let valid = agent_profile(Some(agent.clone()));
    assert!(valid.admit().is_ok());
    assert_eq!(
        valid.agent_principals(),
        ["viewer:agent".into()].into_iter().collect()
    );
    assert_eq!(valid.agent_bindings().get("viewer:agent"), Some(&agent));
    let mut tailnet = super::AccessProfile {
        proxy: Some(proxy()),
        ..super::AccessProfile::default()
    };
    tailnet
        .proxy
        .as_mut()
        .and_then(|proxy| proxy.principals.first_mut())
        .unwrap_or_else(|| unreachable!("proxy fixture missing"))
        .agent = Some(agent.clone());
    assert!(tailnet.admit().is_ok());
    assert_eq!(tailnet.agent_bindings().get("tailscale:123"), Some(&agent));
    for invalid in [
        super::AgentDeclaration {
            harness: String::new(),
            model: None,
        },
        super::AgentDeclaration {
            harness: " omp".into(),
            model: None,
        },
        super::AgentDeclaration {
            harness: "omp\n".into(),
            model: None,
        },
        super::AgentDeclaration {
            harness: "h".repeat(super::MAX_AGENT_TEXT_BYTES + 1),
            model: None,
        },
        super::AgentDeclaration {
            harness: "omp".into(),
            model: Some(String::new()),
        },
    ] {
        assert!(agent_profile(Some(invalid)).admit().is_err());
    }
    assert!(agent_profile(None).agent_principals().is_empty());
}

#[test]
fn display_label_accepts_printable_ascii_and_rejects_control_or_overlong() {
    assert!(super::display_label("Agent viewer"));
    assert!(super::display_label("operator@example.com"));
    for rejected in ["", "bad\nlabel", "bad\x7flabel", &"x".repeat(129)] {
        assert!(
            !super::display_label(rejected),
            "expected display_label to reject {rejected:?}"
        );
    }
}
