mod order;

#[test]
fn servers_must_be_plain_http_authorities() {
    assert!(super::ApiClient::new("http://127.0.0.1:8095").is_ok());
    assert!(super::ApiClient::new("http://[::1]:8095/").is_ok());
    assert!(super::ApiClient::new("http://aspen3.example.ts.net:8095").is_ok());
    let valid_hex = "a".repeat(64);
    assert!(super::ApiClient::new(&format!("iroh://{valid_hex}@127.0.0.1:9421")).is_ok());
    assert!(super::ApiClient::new(&format!("iroh://{valid_hex}@[::1]:9421/")).is_ok());
    for bad in [
        "https://x:1",
        "http://x",
        "http://x:1/v1",
        "127.0.0.1:8095",
        "http://u@x:1",
        "iroh://short@127.0.0.1:9421",
        &format!("iroh://{}@127.0.0.1:9421", "A".repeat(64)),
        &format!("iroh://{valid_hex}@127.0.0.1:0"),
        &format!("iroh://{valid_hex}@127.0.0.1:9421/v1"),
        &format!("iroh://{valid_hex}@127.0.0.1:9421//"),
        &format!("iroh://{valid_hex}@not-an-ip:9421"),
        &format!("iroh://{valid_hex}"),
    ] {
        assert!(super::ApiClient::new(bad).is_err(), "{bad}");
    }
    assert_eq!(
        super::transport::parse_response(b"HTTP/1.1 409 Conflict\r\nA: b\r\n\r\n{\"x\":1}"),
        Ok((409, serde_json::json!({"x": 1})))
    );
    assert!(super::transport::parse_response(b"garbage").is_err());
}

#[test]
fn normalizes_git_remotes_and_rejects_invalid_inputs() {
    assert_eq!(
        super::normalize_git_remote("git@github.com:Owner/Repo.git"),
        Some("github.com/owner/repo".to_owned())
    );
    assert_eq!(
        super::normalize_git_remote("ssh://git@github.com/Owner/Repo.git"),
        Some("github.com/owner/repo".to_owned())
    );
    assert_eq!(
        super::normalize_git_remote("ssh://git@github.com:2222/Owner/Repo.git"),
        Some("github.com/owner/repo".to_owned())
    );
    assert_eq!(
        super::normalize_git_remote("https://github.com/Owner/Repo.git"),
        Some("github.com/owner/repo".to_owned())
    );
    assert_eq!(
        super::normalize_git_remote("https://github.com/Owner/Repo/"),
        Some("github.com/owner/repo".to_owned())
    );
    assert_eq!(
        super::normalize_git_remote("  https://token@GitHub.com/OnixResearch/Kiln  "),
        Some("github.com/onixresearch/kiln".to_owned())
    );
    assert_eq!(
        super::normalize_git_remote("github.com/OnixResearch/Kiln"),
        Some("github.com/onixresearch/kiln".to_owned())
    );
    for bad in [
        "",
        "   ",
        "not-a-remote",
        "https://github.com/",
        "git@github.com:",
        "https://github.com/owner/repo\n",
        "https://github.com/owner/repo with-space",
    ] {
        assert_eq!(
            super::normalize_git_remote(bad),
            None,
            "expected None for {bad:?}"
        );
    }
}

#[test]
fn remote_pattern_matching_supports_exact_and_wildcards() {
    assert!(super::remote_matches_pattern(
        "github.com/onixresearch/kiln",
        "*"
    ));
    assert!(super::remote_matches_pattern(
        "github.com/onixresearch/kiln",
        "github.com/OnixResearch/Kiln"
    ));
    assert!(super::remote_matches_pattern(
        "github.com/onixresearch/kiln",
        "github.com/OnixResearch/*"
    ));
    assert!(super::remote_matches_pattern(
        "github.com/onixresearch/sub/kiln",
        "github.com/*"
    ));
    assert!(!super::remote_matches_pattern("", "*"));
    assert!(!super::remote_matches_pattern(
        "github.com/onixresearch/kiln",
        ""
    ));
    assert!(!super::remote_matches_pattern(
        "github.com/onixresearch/kiln",
        "/*"
    ));
    assert!(!super::remote_matches_pattern(
        "github.com/onixresearch-other/kiln",
        "github.com/onixresearch/*"
    ));
    assert!(!super::remote_matches_pattern(
        "github.com/onixresearch",
        "github.com/onixresearch/*"
    ));
    assert!(!super::remote_matches_pattern(
        "gitlab.com/onixresearch/kiln",
        "github.com/onixresearch/*"
    ));
}

#[test]
fn bearer_token_header_formats_and_rejects_control_char_injection() -> Result<(), String> {
    let client = super::ApiClient::new("http://127.0.0.1:8095")?
        .with_bearer_token(Some("valid-secret-123".to_owned()));
    let head = client.build_request_head("GET", "/v1/health", false, 0)?;
    assert!(head.contains("Authorization: Bearer valid-secret-123\r\n"));

    let no_token = super::ApiClient::new("http://127.0.0.1:8095")?.with_bearer_token(None);
    let no_auth_head = no_token.build_request_head("GET", "/v1/health", false, 0)?;
    assert!(!no_auth_head.contains("Authorization:"));

    for bad in [
        "",
        "   ",
        "tok\r\nEvil: 1",
        "tok\n",
        "tok\r",
        "tok\x00",
        "tok\x7f",
    ] {
        let bad_client =
            super::ApiClient::new("http://127.0.0.1:8095")?.with_bearer_token(Some(bad.to_owned()));
        assert!(
            bad_client.request("GET", "/v1/health", None).is_err(),
            "expected injection rejection for {bad:?}"
        );
    }
    Ok(())
}
