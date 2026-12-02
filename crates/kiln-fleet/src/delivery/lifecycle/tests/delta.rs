//! Exhaustive path-traversal and control-byte validator invariant tests.

#[test]
fn invariant_change_id_and_artifact_validators_block_all_path_traversal_and_control_vectors() {
    verify_ascii_change_id_positions();
    verify_traversal_and_length_vectors();
    verify_artifact_and_domain_and_request_vectors();
}

fn verify_ascii_change_id_positions() {
    for byte in 0_u8..=0x7F {
        let ch = char::from(byte);
        let single = ch.to_string();
        let is_first_expected = byte.is_ascii_lowercase() || byte.is_ascii_digit();
        assert_eq!(
            super::super::validate_change_id(&single).is_ok(),
            is_first_expected,
            "position-0 byte {byte:#04x} ({ch:?})"
        );

        let second = format!("a{ch}");
        let is_rest_expected = byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
        assert_eq!(
            super::super::validate_change_id(&second).is_ok(),
            is_rest_expected,
            "position-1 byte {byte:#04x} ({ch:?})"
        );
    }
}

fn verify_traversal_and_length_vectors() {
    let traversal_vectors = [
        "",
        ".",
        "..",
        "../",
        "..\\",
        "../secret",
        "a/../b",
        "a/..",
        "/etc/passwd",
        "a/b",
        "a\\b",
        "c:\\windows",
        "foo\0bar",
        "\0",
        "a\x01b",
        "a\x1fb",
        "a\x7fb",
        "a\rb",
        "a\nb",
        "a\tb",
        "-leading-dash",
        "Upper",
        "foo bar",
        "foo%2fbar",
        "foo..bar",
    ];
    for bad in traversal_vectors {
        assert!(
            super::super::validate_change_id(bad).is_err(),
            "validate_change_id must reject {bad:?}"
        );
    }
    assert!(
        super::super::validate_change_id(&"a".repeat(super::super::MAX_CAIRN_CHANGE_ID_BYTES))
            .is_ok()
    );
    assert!(
        super::super::validate_change_id(&"a".repeat(super::super::MAX_CAIRN_CHANGE_ID_BYTES + 1))
            .is_err()
    );
}

fn verify_artifact_and_domain_and_request_vectors() {
    assert!(super::super::validate_artifact_content("").is_ok());
    assert!(
        super::super::validate_artifact_content(
            &"x".repeat(super::super::MAX_CAIRN_ARTIFACT_BYTES)
        )
        .is_ok()
    );
    assert!(
        super::super::validate_artifact_content(
            &"x".repeat(super::super::MAX_CAIRN_ARTIFACT_BYTES + 1)
        )
        .is_err()
    );
    for bad_artifact in ["\0", "\0leading", "mid\0dle", "trailing\0"] {
        assert!(
            super::super::validate_artifact_content(bad_artifact).is_err(),
            "validate_artifact_content must reject NUL in {bad_artifact:?}"
        );
    }

    for bad_domain in [
        "",
        "   ",
        "..",
        "../etc",
        "a/b",
        "a\\b",
        "a\0b",
        "a\nb",
        "a\x1fb",
        "a\x7fb",
        "a b",
        &"d".repeat(super::super::MAX_CAIRN_DOMAIN_BYTES + 1),
    ] {
        assert!(
            super::super::validate_domain(Some(bad_domain)).is_err(),
            "validate_domain must reject {bad_domain:?}"
        );
    }
    assert_eq!(
        super::super::validate_domain(Some("fleet.core_v1-a")),
        Ok(Some("fleet.core_v1-a".to_owned()))
    );

    for byte in 0_u8..=0x7F {
        let ch = char::from(byte);
        if ch.is_control() && !matches!(ch, '\n' | '\r' | '\t') {
            let payload = format!("valid prefix {ch} suffix");
            assert!(
                super::super::validate_change_request(&payload).is_err(),
                "validate_change_request must reject control byte {byte:#04x}"
            );
        }
    }
    assert!(super::super::validate_change_request("   \n\t  ").is_err());
    assert!(
        super::super::validate_change_request(
            &"r".repeat(super::super::MAX_CAIRN_REQUEST_BYTES + 1)
        )
        .is_err()
    );
    assert!(super::super::validate_change_request("Build\n\tclean\r\nrequest").is_ok());
}
