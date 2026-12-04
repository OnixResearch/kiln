//! Unit tests for OSC 7501 and OSC 7577 wire encoders, parsers, and record store.

use alloc::string::ToString;

#[test]
fn osc7577_matches_all_four_official_rex_spec_test_vectors() {
    let token = "dummy-token-replace-me";

    let nvim = super::ProgramResumeReport {
        pid: 74877,
        time: 1795543200,
        action: super::ProgramResumeAction::Resume {
            argv: alloc::vec![
                "nvim".into(),
                "-S".into(),
                "/home/user/.local/state/nvim/sessions/8f2c1d.vim".into(),
            ],
            cwd: None,
        },
    };
    assert_eq!(
        nvim.encode(token),
        Ok(
            "\x1b]7577;pid=74877:time=1795543200:argv=bnZpbQ==,LVM=,L2hvbWUvdXNlci8ubG9jYWwvc3RhdGUvbnZpbS9zZXNzaW9ucy84ZjJjMWQudmlt:mac=9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b\x1b\\"
                .to_string()
        )
    );

    let clear = super::ProgramResumeReport {
        pid: 74877,
        time: 1795543200,
        action: super::ProgramResumeAction::Clear,
    };
    assert_eq!(
        clear.encode(token),
        Ok(
            "\x1b]7577;pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93\x1b\\"
                .to_string()
        )
    );

    let lazygit = super::ProgramResumeReport {
        pid: 74877,
        time: 1795543200,
        action: super::ProgramResumeAction::Resume {
            argv: alloc::vec!["lazygit".into()],
            cwd: Some("/home/user/src/project".into()),
        },
    };
    assert_eq!(
        lazygit.encode(token),
        Ok(
            "\x1b]7577;pid=74877:time=1795543200:argv=bGF6eWdpdA==:cwd=L2hvbWUvdXNlci9zcmMvcHJvamVjdA==:mac=35cb909805c380336efd3689a125acc774a9dec8422a1d21492ebec06ca758e1\x1b\\"
                .to_string()
        )
    );

    let wrap = super::ProgramResumeReport {
        pid: 90412,
        time: 1795543200,
        action: super::ProgramResumeAction::Resume {
            argv: alloc::vec!["resume-wrap".into(), "ssh".into(), "devbox".into()],
            cwd: None,
        },
    };
    assert_eq!(
        wrap.encode(token),
        Ok(
            "\x1b]7577;pid=90412:time=1795543200:argv=cmVzdW1lLXdyYXA=,c3No,ZGV2Ym94:mac=e76149d0ba54a83570ffab0583867dacdfa23928ba9d18604f0badea88b62b65\x1b\\"
                .to_string()
        )
    );
}

#[test]
fn osc7577_rejects_relative_program_relative_cwd_and_control_chars() {
    let token = "dummy-token-replace-me";
    let rel_prog = super::ProgramResumeReport {
        pid: 1,
        time: 100,
        action: super::ProgramResumeAction::Resume {
            argv: alloc::vec!["./run.sh".into()],
            cwd: None,
        },
    };
    assert_eq!(rel_prog.encode(token), Err("invalid_osc7577_program"));

    let dash_prog = super::ProgramResumeReport {
        pid: 1,
        time: 100,
        action: super::ProgramResumeAction::Resume {
            argv: alloc::vec!["-bad".into()],
            cwd: None,
        },
    };
    assert_eq!(dash_prog.encode(token), Err("invalid_osc7577_program"));

    let rel_cwd = super::ProgramResumeReport {
        pid: 1,
        time: 100,
        action: super::ProgramResumeAction::Resume {
            argv: alloc::vec!["kiln".into()],
            cwd: Some("relative/dir".into()),
        },
    };
    assert_eq!(rel_cwd.encode(token), Err("invalid_osc7577_cwd"));

    let ctrl_arg = super::ProgramResumeReport {
        pid: 1,
        time: 100,
        action: super::ProgramResumeAction::Resume {
            argv: alloc::vec!["kiln".into(), "line1\nline2".into()],
            cwd: None,
        },
    };
    assert_eq!(ctrl_arg.encode(token), Err("control_char_in_osc7577_argv"));
}

#[test]
fn osc7501_matches_spec_example_and_rejects_control_chars_and_bad_ids() {
    let terraform = super::ProgramStatusReport {
        state: super::ProgramState::Blocked,
        id: None,
        kind: Some(super::BlockedKind::Permission),
        progress: None,
        app: Some("terraform".into()),
        title: None,
        msg: Some("Apply 3 to add, 1 to change, 0 to destroy?".into()),
    };
    assert_eq!(
        terraform.encode(),
        Ok(
            "\x1b]7501;state=blocked:kind=permission:app=terraform:msg=QXBwbHkgMyB0byBhZGQsIDEgdG8gY2hhbmdlLCAwIHRvIGRlc3Ryb3k/\x1b\\"
                .to_string()
        )
    );

    let bad_msg = super::ProgramStatusReport {
        state: super::ProgramState::Working,
        id: None,
        kind: None,
        progress: Some(50),
        app: Some("kiln-cockpit".into()),
        title: None,
        msg: Some("bad\nline".into()),
    };
    assert_eq!(bad_msg.encode(), Err("invalid_osc7501_msg"));

    let bad_id = super::ProgramStatusReport {
        state: super::ProgramState::Working,
        id: Some("a/b/c/d/e/f/g/h/i".into()),
        kind: None,
        progress: None,
        app: None,
        title: None,
        msg: None,
    };
    assert_eq!(bad_id.encode(), Err("invalid_osc7501_id"));
}

#[test]
fn osc7501_parser_and_store_handle_roundtrip_inheritance_clear_and_malformed_input() {
    let stream = concat!(
        "noise before ",
        "\x1b]7501;state=working:app=deploy:msg=RGVwbG95aW5nIHYyLjQuMQ==\x1b\\",
        " more text ",
        "\x1b]7501;state=blocked:kind=permission:id=eu-west/canary:title=RVUgV2VzdA:msg=QXBwcm92ZT8\x07",
        "\x1b]7501;state=working:msg=YmFkXG5saW5l\x1b\\",
        "\x1b]7501;state=bogus:app=evil\x1b\\",
    );
    let parsed = super::extract_osc7501_sequences(stream);
    assert_eq!(parsed.len(), 3);

    let mut store = super::ProgramStatusStore::default();
    store.apply(parsed.first().cloned().unwrap_or_else(|| unreachable!()));
    store.apply(parsed.get(1).cloned().unwrap_or_else(|| unreachable!()));
    assert_eq!(store.effective_app(Some("eu-west/canary")), Some("deploy"));
    assert_eq!(
        store.root().and_then(|r| r.msg.as_deref()),
        Some("Deploying v2.4.1")
    );

    store.apply(super::ProgramStatusReport::clear(Some("eu-west")));
    assert_eq!(store.active_records().len(), 1);
    assert!(store.root().is_some());

    assert_eq!(super::parse_osc7501_body("state=working:msg=YQpi"), None);
}

#[test]
fn osc7577_parser_mac_verifier_store_and_osc7_pwd_handle_valid_and_forged_inputs() {
    let token = "dummy-token-replace-me";
    let stream = concat!(
        "noise before ",
        "\x1b]7577;pid=74877:time=1795543200:argv=bnZpbQ==,LVM=,L2hvbWUvdXNlci8ubG9jYWwvc3RhdGUvbnZpbS9zZXNzaW9ucy84ZjJjMWQudmlt:mac=9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b\x1b\\",
        "\x1b]7577;pid=74877:time=1795543200:argv=bGF6eWdpdA==:cwd=L2hvbWUvdXNlci9zcmMvcHJvamVjdA==:mac=35cb909805c380336efd3689a125acc774a9dec8422a1d21492ebec06ca758e1\x07",
        "\x1b]7577;pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93\x1b\\",
        // Forged MAC (last char flipped): parses structurally but fails verify_mac.
        "\x1b]7577;pid=90412:time=1795543200:argv=cmVzdW1lLXdyYXA=,c3No,ZGV2Ym94:mac=e76149d0ba54a83570ffab0583867dacdfa23928ba9d18604f0badea88b62b64\x1b\\",
    );
    let parsed = super::extract_osc7577_sequences(stream);
    assert_eq!(parsed.len(), 4);

    let first = parsed.first().unwrap_or_else(|| unreachable!("expected 4"));
    assert!(first.verify_mac(token));
    assert!(!first.verify_mac("wrong-token"));
    assert_eq!(first.program_name(), Some("nvim"));

    let second = parsed.get(1).unwrap_or_else(|| unreachable!("expected 4"));
    assert!(second.verify_mac(token));
    assert_eq!(second.program_name(), Some("lazygit"));

    let clear = parsed.get(2).unwrap_or_else(|| unreachable!("expected 4"));
    assert!(clear.verify_mac(token));
    assert_eq!(clear.program_name(), None);

    let forged = parsed.get(3).unwrap_or_else(|| unreachable!("expected 4"));
    assert!(!forged.verify_mac(token));

    let mut store = super::ProgramResumeStore::default();
    assert!(store.apply_verified(first, token));
    assert_eq!(store.len(), 1);
    assert!(store.apply_verified(second, token));
    assert_eq!(store.chosen(), Some(&second.report));
    assert!(!store.apply_verified(forged, token));
    assert_eq!(store.chosen(), Some(&second.report));
    assert!(store.apply_verified(clear, token));
    assert!(store.is_empty());

    // Malformed OSC 7577 payloads are rejected.
    assert_eq!(super::parse_osc7577_body("pid=0:time=1:clear=1:mac=0000000000000000000000000000000000000000000000000000000000000000"), None);
    assert_eq!(super::parse_osc7577_body("pid=1:time=1:clear=1:mac=short"), None);

    // OSC 7 working directory decoding (positive + negative).
    assert_eq!(
        super::parse_osc7_pwd("file://britton-desktop/home/brittonr/my%20repo"),
        Some("/home/brittonr/my repo".to_string())
    );
    assert_eq!(
        super::parse_osc7_pwd("/home/brittonr/git/kiln"),
        Some("/home/brittonr/git/kiln".to_string())
    );
    assert_eq!(super::parse_osc7_pwd("relative/path"), None);
    assert_eq!(super::parse_osc7_pwd("file://host/bad%ZZpath"), None);
    assert_eq!(super::parse_osc7_pwd("file://host/bad%0Aline"), None);
}
