//! Unit tests for workflow-template bundle verification and manifest parsing.

#[test]
fn parse_nickel_literal_enforces_max_nesting_depth() {
    let ok_array = format!(
        "{}{}",
        "[".repeat(super::MAX_NICKEL_DEPTH),
        "]".repeat(super::MAX_NICKEL_DEPTH)
    );
    assert!(super::grammar::parse_nickel_literal(&ok_array).is_ok());

    let err_array = format!(
        "{}{}",
        "[".repeat(super::MAX_NICKEL_DEPTH + 1),
        "]".repeat(super::MAX_NICKEL_DEPTH + 1)
    );
    assert!(super::grammar::parse_nickel_literal(&err_array).is_err());

    let ok_record = format!(
        "{}1{}",
        "{ a = ".repeat(super::MAX_NICKEL_DEPTH),
        " }".repeat(super::MAX_NICKEL_DEPTH)
    );
    assert!(super::grammar::parse_nickel_literal(&ok_record).is_ok());

    let err_record = format!(
        "{}1{}",
        "{ a = ".repeat(super::MAX_NICKEL_DEPTH + 1),
        " }".repeat(super::MAX_NICKEL_DEPTH + 1)
    );
    assert!(super::grammar::parse_nickel_literal(&err_record).is_err());
}
