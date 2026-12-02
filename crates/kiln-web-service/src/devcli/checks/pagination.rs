//! List and rollup cursor token validation tests.

#[test]
fn list_and_rollup_paths_validate_cursor_tokens() {
    let opts =
        |pairs: &[(&'static str, &str)]| -> std::collections::BTreeMap<&'static str, Vec<String>> {
            pairs
                .iter()
                .map(|(k, v)| (*k, vec![(*v).to_owned()]))
                .collect()
        };

    let ok_token = "eyJ2ZXJzaW9uIjoxLCJvcmRlciI6ImFzYyJ9_-AZ09";
    assert_eq!(
        super::super::fanout_list_path(&opts(&[("--cursor", ok_token)])),
        Ok(format!("/api/runbooks/fanouts?cursor={ok_token}"))
    );
    assert_eq!(
        super::super::dispatch_list_path(&opts(&[("--cursor", ok_token)])),
        Ok(format!("/api/runbooks/dispatches?cursor={ok_token}"))
    );
    assert_eq!(
        super::super::rollup_path(
            "/api/runbooks/dispatches/run-1/rollup",
            &opts(&[("--cursor", ok_token)]),
        ),
        Ok(format!(
            "/api/runbooks/dispatches/run-1/rollup?cursor={ok_token}"
        ))
    );

    let max_ok = "A".repeat(4096);
    assert!(super::super::fanout_list_path(&opts(&[("--cursor", &max_ok)])).is_ok());

    let too_long = "A".repeat(4097);
    for bad in [
        "",
        too_long.as_str(),
        "abc&limit=999",
        "abc=def",
        "abc?foo=bar",
        "abc#frag",
        "abc/def",
        "abc+def",
        "abc def",
        "abc\ndef",
        "abc\u{0000}def",
    ] {
        assert!(
            super::super::fanout_list_path(&opts(&[("--cursor", bad)])).is_err(),
            "fanout_list_path accepted invalid cursor {bad:?}"
        );
        assert!(
            super::super::dispatch_list_path(&opts(&[("--cursor", bad)])).is_err(),
            "dispatch_list_path accepted invalid cursor {bad:?}"
        );
        assert!(
            super::super::rollup_path(
                "/api/runbooks/dispatches/run-1/rollup",
                &opts(&[("--cursor", bad)]),
            )
            .is_err(),
            "rollup_path accepted invalid cursor {bad:?}"
        );
    }
}

#[test]
fn relative_path_and_deadline_use_explicit_capabilities() {
    let env = crate::host::ProcessEnv::from_map(
        std::collections::BTreeMap::new(),
        std::path::PathBuf::from("/workspace/demo"),
    );
    assert_eq!(
        super::super::config::absolute(std::path::Path::new("profile.json"), &env),
        Ok(std::path::PathBuf::from("/workspace/demo/profile.json"))
    );
    assert_eq!(
        super::super::config::absolute(std::path::Path::new("/abs/profile.json"), &env),
        Ok(std::path::PathBuf::from("/abs/profile.json"))
    );

    let expired = crate::host::Clock::fixed(0, 500);
    assert!(super::super::transport::pause_until(&expired, 500, 1).is_err());

    let stepped = crate::host::Clock::stepped(0, 100, 10);
    assert!(super::super::transport::pause_until(&stepped, 110, 1).is_err());
    assert!(super::super::transport::pause_until(&stepped, 150, 1).is_ok());
}
