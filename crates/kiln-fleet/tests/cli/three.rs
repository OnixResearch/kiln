const HOLD_USAGE_ERROR_CASES: &[&[&str]] = &[
    &["hold"],
    &[
        "hold",
        "--scope",
        "OnixResearch/kiln docs",
        "--tool",
        "codex",
        "--session",
        "s1",
        "--purpose",
        "p1",
        "--server",
        "http://127.0.0.1:1",
    ],
    &[
        "hold",
        "--scope",
        "OnixResearch/kiln docs",
        "--tool",
        "codex",
        "--session",
        "s1",
        "--purpose",
        "p1",
        "--server",
        "http://127.0.0.1:1",
        "--",
    ],
    &[
        "hold",
        "--scope",
        "OnixResearch/kiln docs",
        "--server",
        "http://127.0.0.1:1",
        "--",
        "true",
    ],
    &[
        "hold",
        "--scope",
        "OnixResearch/kiln docs",
        "--tool",
        "codex",
        "--session",
        "s1",
        "--purpose",
        "p1",
        "--lease-minutes",
        "0",
        "--server",
        "http://127.0.0.1:1",
        "--",
        "true",
    ],
    &[
        "hold",
        "--scope",
        "OnixResearch/kiln docs",
        "--tool",
        "codex",
        "--session",
        "s1",
        "--purpose",
        "p1",
        "--lease-minutes",
        "1441",
        "--server",
        "http://127.0.0.1:1",
        "--",
        "true",
    ],
    &[
        "hold",
        "--scope",
        "OnixResearch/kiln docs",
        "--tool",
        "codex",
        "--session",
        "s1",
        "--purpose",
        "p1",
        "--lease-minutes",
        "abc",
        "--server",
        "http://127.0.0.1:1",
        "--",
        "true",
    ],
    &[
        "hold",
        "--scope",
        "OnixResearch/kiln docs",
        "--tool",
        "codex",
        "--session",
        "s1",
        "--purpose",
        "p1",
        "--bogus",
        "1",
        "--server",
        "http://127.0.0.1:1",
        "--",
        "true",
    ],
];

#[test]
fn hold_usage_errors_exit_two_and_pass_child_flags_after_separator() -> crate::fixture::TestResult {
    for arguments in HOLD_USAGE_ERROR_CASES {
        let output = crate::fixture::kiln_fleet(arguments)?;
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        let err = crate::fixture::json(&output.stderr)?;
        assert!(err.get("error").is_some(), "{arguments:?}");
        assert!(err.get("usage").is_some(), "{arguments:?}");
    }

    let directory = tempfile::tempdir()?;
    let (_service, server, _handles) = crate::fixture::spawn_loopback_service(directory.path())?;
    let passthrough = crate::fixture::kiln_fleet(&[
        "hold",
        "--scope",
        "OnixResearch/kiln docs",
        "--tool",
        "codex",
        "--session",
        "help-pass",
        "--purpose",
        "pass --help to child",
        "--server",
        &server,
        "--",
        "/bin/sh",
        "-c",
        "printf '%s\\n' \"$1\"",
        "_",
        "--help",
    ])?;
    assert_eq!(passthrough.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&passthrough.stdout), "--help\n");
    Ok(())
}
