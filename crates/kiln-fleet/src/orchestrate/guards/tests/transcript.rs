//! Pane sanitization and ANSI bounding tests.

#[test]
fn pane_sanitization_strips_ansi_and_bounds_lines_and_bytes() {
    let raw = "\x1b[31merror:\x1b[0m line 1\r\n\x1b]0;title\x07line 2\x00bell\nline 3\nline 4\n";
    let pane = super::super::sanitize_pane_output(raw, 2, super::super::MAX_PANE_TEXT_BYTES);
    assert_eq!(pane.lines, vec!["line 3", "line 4"]);
    assert_eq!(pane.text, "line 3\nline 4");
    assert_eq!(pane.line_count, 2);
    assert!(pane.truncated);

    let all = super::super::sanitize_pane_output(raw, 10, super::super::MAX_PANE_TEXT_BYTES);
    assert_eq!(
        all.lines,
        vec!["error: line 1", "line 2 bell", "line 3", "line 4"]
    );
    assert!(!all.truncated);

    let tight = super::super::sanitize_pane_output("alpha\nbeta\ngamma\n", 10, 10);
    assert!(tight.truncated);
    assert!(tight.text.len() <= 10);
    assert_eq!(tight.lines, vec!["beta", "gamma"]);
}

#[test]
fn ansi_bounds_keep_escapes_and_trailing_rows_within_bytes() {
    let raw = "\x1b[31mone\x1b[0m\r\n\x1b]52;c;aGk=\x07two\r\n<script>three</script>";
    let all = super::super::bound_ansi_output(raw, 10, super::super::MAX_PANE_TEXT_BYTES);
    assert_eq!(all.text, raw, "escapes and markup pass through unchanged");
    assert_eq!(all.line_count, 3);
    assert!(!all.truncated);

    let tail = super::super::bound_ansi_output(raw, 2, super::super::MAX_PANE_TEXT_BYTES);
    assert_eq!(tail.text, "\x1b]52;c;aGk=\x07two\r\n<script>three</script>");
    assert!(tail.truncated);

    let tight = super::super::bound_ansi_output("alpha\r\nbeta\r\ngamma", 10, 11);
    assert_eq!(tight.text, "beta\r\ngamma");
    assert!(tight.truncated);
    let wide = super::super::bound_ansi_output(&"é".repeat(10), 10, 5);
    assert_eq!(wide.text, "éé");
    assert!(wide.truncated);

    // Single-line overflow keeps trailing content consistently with multi-line
    // overflow, and advances past any escape sequence split at the cut boundary.
    let single_plain = super::super::bound_ansi_output("prefix-middle-suffix", 10, 6);
    assert_eq!(single_plain.text, "suffix");
    assert!(single_plain.truncated);

    let single_ansi = super::super::bound_ansi_output("\x1b[31mhello\x1b[0m world", 10, 9);
    assert_eq!(single_ansi.text, " world");
    assert!(single_ansi.truncated);
}
