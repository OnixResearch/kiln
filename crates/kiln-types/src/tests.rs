const TOO_LONG_ID_BYTES: usize = crate::DEFAULT_MAX_ID_BYTES + 1;

#[test]
fn accepts_namespaced_external_identity() {
    let external = crate::ExternalRef::new("provider-a", "run", "same-text");
    assert!(external.is_ok());
}

#[test]
fn revalidates_identities_after_deserialization() {
    let forged: crate::ContentId =
        serde_json::from_str("\"not-a-blake3-identity\"").unwrap_or_else(|_| unreachable!());
    assert!(forged.validate().is_err());
    let valid: crate::ContentId = serde_json::from_str(&alloc::format!("\"{}\"", "a".repeat(64)))
        .unwrap_or_else(|_| unreachable!());
    assert!(valid.validate().is_ok());
    let forged_ref: crate::ExternalRef = serde_json::from_str(
        "{\"contract_version\":1,\"provider_namespace\":\"\",\"native_kind\":\"run\",\"native_id\":\"id\"}",
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(forged_ref.validate().is_err());
}

#[test]
fn rejects_malformed_content_identity() {
    let invalid = crate::ContentId::from_blake3_hex("not-a-hash");
    assert_eq!(
        invalid.map(|_| ()),
        Err(crate::Diagnostic::new(
            "invalid_blake3_length",
            "content_id",
            "BLAKE3 identity must have 64 hexadecimal characters"
        ))
    );
}

#[test]
fn rejects_oversized_identifier() {
    let invalid = crate::ProjectId::new("x".repeat(TOO_LONG_ID_BYTES));
    assert!(invalid.is_err());
}

#[test]
fn bounded_line_and_ascii_token_validate_positive_and_negative_inputs() {
    assert!(crate::bounded_line("kiln fleet control", 64));
    assert!(crate::validate_bounded_line("kiln fleet control", 64, "label").is_ok());
    assert!(!crate::bounded_line("", 64));
    assert!(!crate::bounded_line(" padded", 64));
    assert!(!crate::bounded_line("line1\nline2", 64));
    assert!(!crate::bounded_line("too-long", 4));
    assert_eq!(
        crate::validate_bounded_line(" padded", 64, "label").map_err(|d| d.code),
        Err(alloc::string::String::from("invalid_line"))
    );
    assert_eq!(
        crate::validate_bounded_line("too-long", 4, "label").map_err(|d| d.code),
        Err(alloc::string::String::from("bound_exceeded"))
    );

    assert!(crate::bounded_ascii_token("kiln_tok-01.v1", 64));
    assert!(crate::validate_bounded_ascii_token("kiln_tok-01.v1", 64, "token").is_ok());
    assert!(!crate::bounded_ascii_token("", 64));
    assert!(!crate::bounded_ascii_token("has space", 64));
    assert!(!crate::bounded_ascii_token("non-ascii-é", 64));
    assert_eq!(
        crate::validate_bounded_ascii_token("has space", 64, "token").map_err(|d| d.code),
        Err(alloc::string::String::from("invalid_ascii_token"))
    );
}

#[test]
fn repository_slug_and_blake3_helpers_enforce_bounds() {
    assert!(crate::is_valid_repository_slug(
        "OnixResearch/kiln",
        crate::DEFAULT_MAX_REPOSITORY_BYTES
    ));
    assert!(
        crate::validate_repository_slug(
            "OnixResearch/kiln",
            crate::DEFAULT_MAX_REPOSITORY_BYTES,
            "repo"
        )
        .is_ok()
    );
    assert!(!crate::is_valid_repository_slug(
        "../kiln",
        crate::DEFAULT_MAX_REPOSITORY_BYTES
    ));
    assert!(!crate::is_valid_repository_slug(
        "a/b/c",
        crate::DEFAULT_MAX_REPOSITORY_BYTES
    ));
    assert!(!crate::is_valid_repository_slug(
        "owner/..",
        crate::DEFAULT_MAX_REPOSITORY_BYTES
    ));
    assert!(!crate::is_valid_repository_slug(
        "owner/",
        crate::DEFAULT_MAX_REPOSITORY_BYTES
    ));
    assert!(
        crate::validate_repository_slug("owner/..", crate::DEFAULT_MAX_REPOSITORY_BYTES, "repo")
            .is_err()
    );

    assert!(crate::is_valid_blake3_hex(
        &"a".repeat(crate::BLAKE3_HEX_BYTES)
    ));
    assert!(crate::is_valid_blake3_hex(
        &"A".repeat(crate::BLAKE3_HEX_BYTES)
    ));
    assert!(crate::is_valid_lowercase_blake3_hex(
        &"a".repeat(crate::BLAKE3_HEX_BYTES)
    ));
    assert!(!crate::is_valid_lowercase_blake3_hex(
        &"A".repeat(crate::BLAKE3_HEX_BYTES)
    ));
    assert!(!crate::is_valid_blake3_hex(
        &"z".repeat(crate::BLAKE3_HEX_BYTES)
    ));
    assert!(!crate::is_valid_blake3_hex("abcd"));
    assert_eq!(crate::short_id("abcdef1234", 6), "abcdef");
    assert_eq!(crate::short_id("short", 12), "short");
    assert_eq!(crate::short_id("αβγδ", 2), "αβ");

    assert_eq!(crate::truncate_utf8("hello", 10), "hello");
    assert_eq!(crate::truncate_utf8("hello", 3), "hel");
    assert_eq!(crate::truncate_utf8("αβγ", 3), "α");
    assert_eq!(crate::truncate_utf8("αβγ", 4), "αβ");
    assert_eq!(crate::truncate_utf8("αβγ", 0), "");

    assert_eq!(crate::decode_hex_nibble(b'0'), Some(0));
    assert_eq!(crate::decode_hex_nibble(b'a'), Some(10));
    assert_eq!(crate::decode_hex_nibble(b'F'), Some(15));
    assert_eq!(crate::decode_hex_nibble(b'g'), None);
    assert_eq!(crate::decode_lowercase_hex_nibble(b'f'), Some(15));
    assert_eq!(crate::decode_lowercase_hex_nibble(b'F'), None);

    let decoded = crate::decode_hex_32(&"ab".repeat(32));
    assert_eq!(decoded, Some([0xab; 32]));
    assert_eq!(crate::decode_hex_32("ab"), None);
    assert_eq!(crate::decode_hex_32(&"zz".repeat(32)), None);
}

#[test]
fn encode_framed_parts_is_injective_and_rejects_empty_domain() -> crate::CoreResult<()> {
    let left = crate::encode_framed_parts(b"kiln.test.v1", &[b"ab", b"c"])?;
    let right = crate::encode_framed_parts(b"kiln.test.v1", &[b"a", b"bc"])?;
    assert_ne!(left, right);

    let empty_domain = crate::encode_framed_parts(b"", &[b"a"]);
    assert_eq!(
        empty_domain.map_err(|d| d.code),
        Err(alloc::string::String::from("empty_domain"))
    );
    Ok(())
}

#[test]
fn identifier_validators_enforce_charset_bounds_and_traversal_rules() {
    assert!(crate::is_valid_safe_id("kiln_run-01.v2", 128));
    assert!(crate::is_valid_safe_id(".", 128));
    assert!(crate::is_valid_safe_id("..", 128));
    assert!(crate::is_valid_safe_id("abcd", 4));
    assert!(!crate::is_valid_safe_id("abcde", 4));
    assert!(!crate::is_valid_safe_id("", 128));
    assert!(!crate::is_valid_safe_id("has space", 128));
    assert!(!crate::is_valid_safe_id("a/b", 128));
    assert!(!crate::is_valid_safe_id("non-ascii-é", 128));
    assert!(!crate::is_valid_safe_id("bad\0id", 128));

    assert!(crate::is_valid_slug_id("x86_64-linux", 128));
    assert!(crate::is_valid_slug_id("abcd", 4));
    assert!(!crate::is_valid_slug_id("abcde", 4));
    assert!(!crate::is_valid_slug_id("", 128));
    assert!(!crate::is_valid_slug_id("has.dot", 128));
    assert!(!crate::is_valid_slug_id("has/slash", 128));

    assert!(crate::is_valid_segment("kiln.rs", 100));
    assert!(crate::is_valid_segment("a..b", 100));
    assert!(crate::is_valid_segment("abcd", 4));
    assert!(!crate::is_valid_segment("abcde", 4));
    assert!(!crate::is_valid_segment("", 100));
    assert!(!crate::is_valid_segment(".", 100));
    assert!(!crate::is_valid_segment("..", 100));
    assert!(!crate::is_valid_segment("a/b", 100));

    assert!(crate::is_valid_ascii_identifier_with_extra(
        "user@host.local:22",
        usize::MAX,
        b".-_@:"
    ));
    assert!(!crate::is_valid_ascii_identifier_with_extra(
        "user@host/bad",
        usize::MAX,
        b".-_@:"
    ));
    assert!(!crate::is_valid_ascii_identifier_with_extra("", 16, b".-_"));
    assert!(!crate::is_valid_ascii_identifier_with_extra(
        "abc", 2, b".-_"
    ));
}

#[test]
fn hex_validators_enforce_case_and_length_bounds() {
    let lower_64 = "0123456789abcdef".repeat(4);
    let upper_64 = "0123456789ABCDEF".repeat(4);
    let lower_40 = "0123456789abcdef0123456789abcdef01234567";
    let upper_40 = "0123456789ABCDEF0123456789ABCDEF01234567";

    assert!(crate::is_hex64(&lower_64));
    assert!(!crate::is_hex64(&upper_64));
    assert!(!crate::is_hex64(lower_40));
    assert!(!crate::is_hex64(&alloc::format!("{}g", "a".repeat(63))));

    assert!(crate::is_hex40(lower_40));
    assert!(!crate::is_hex40(upper_40));
    assert!(!crate::is_hex40(&lower_64));
    assert!(!crate::is_hex40(&alloc::format!("{}g", "a".repeat(39))));

    assert!(crate::is_lowercase_hex_len("deadbeef", 8));
    assert!(!crate::is_lowercase_hex_len("DeadBeef", 8));
    assert!(!crate::is_lowercase_hex_len("deadbeef", 7));
    assert!(!crate::is_lowercase_hex_len("deadbee ", 8));
    assert!(crate::is_lowercase_hex_len("", 0));

    assert!(crate::is_lowercase_hex_in_range("abcd", 4, 8));
    assert!(crate::is_lowercase_hex_in_range("abcdef01", 4, 8));
    assert!(!crate::is_lowercase_hex_in_range("abc", 4, 8));
    assert!(!crate::is_lowercase_hex_in_range("abcdef012", 4, 8));
    assert!(!crate::is_lowercase_hex_in_range("ABCD", 4, 8));
    assert!(!crate::is_lowercase_hex_in_range("abcd", 8, 4));
    assert!(!crate::is_lowercase_hex_in_range("abcé", 4, 8));

    assert!(crate::is_ascii_hex_len(&lower_64, 64));
    assert!(crate::is_ascii_hex_len(&upper_64, 64));
    assert!(crate::is_ascii_hex_len("DeAdBeEf", 8));
    assert!(!crate::is_ascii_hex_len("DeAdBeEg", 8));
    assert!(!crate::is_ascii_hex_len("DeAdBeE", 8));
    assert!(crate::is_ascii_hex_len("", 0));

    assert!(crate::is_ascii_hex_in_range("AbCd", 4, 8));
    assert!(crate::is_ascii_hex_in_range("01234567", 4, 8));
    assert!(!crate::is_ascii_hex_in_range("AbC", 4, 8));
    assert!(!crate::is_ascii_hex_in_range("012345678", 4, 8));
    assert!(!crate::is_ascii_hex_in_range("0123g567", 4, 8));
    assert!(!crate::is_ascii_hex_in_range("AbCd", 8, 4));
}

#[test]
fn bounded_text_and_nonblank_validators_distinguish_whitespace_rules() {
    assert!(crate::bounded_text(" ", 4));
    assert!(crate::bounded_text(" ok ", 4));
    assert!(!crate::bounded_text("", 4));
    assert!(!crate::bounded_text("12345", 4));
    assert!(!crate::bounded_text("a\nb", 8));

    assert!(!crate::bounded_nonblank_text(" ", 4));
    assert!(crate::bounded_nonblank_text(" ok ", 4));
    assert!(!crate::bounded_nonblank_text("", 4));
    assert!(!crate::bounded_nonblank_text("12345", 4));
    assert!(!crate::bounded_nonblank_text("a\tb", 8));

    assert!(!crate::bounded_line(" ", 4));
    assert!(!crate::bounded_line(" ok ", 4));
    assert!(crate::bounded_line("ok", 4));
}

#[test]
fn sort_and_bound_diagnostics_orders_dedups_and_truncates() {
    let input = alloc::vec![
        crate::Diagnostic::new("b", "f2", "m2"),
        crate::Diagnostic::new("a", "f1", "m1"),
        crate::Diagnostic::new("a", "f1", "m1"),
        crate::Diagnostic::new("c", "f3", "m3"),
    ];
    let sorted = crate::sort_and_bound_diagnostics(input, 2);
    assert_eq!(sorted.len(), 3);
    assert_eq!(sorted.first().map(|d| d.code.as_str()), Some("a"));
    assert_eq!(sorted.get(1).map(|d| d.code.as_str()), Some("b"));
    assert_eq!(
        sorted.get(2).map(|d| d.code.as_str()),
        Some("diagnostics_truncated")
    );
}
