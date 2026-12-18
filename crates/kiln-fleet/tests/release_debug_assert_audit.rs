//! Release-safety regression audit ensuring production `debug_assert!`,
//! `debug_assert_eq!`, and `debug_assert_ne!` invocations contain no mutating
//! side effects that would silently disappear in `--release` builds.
//!
//! Motivation: the P0 `bounded-cache` deadlock caused by
//! `debug_assert!(guard.unlink_from_bucket(idx))` compiling out under release
//! profiles.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Explicit audit opt-out marker requiring a non-empty justification after the colon.
const PURE_OPT_OUT_MARKER: &str = "debug-assert-pure-ok:";

/// Method / associated-function name prefixes treated as mutating side effects.
const MUTATING_METHOD_PREFIXES: &[&str] = &[
    "unlink",
    "remove",
    "insert",
    "push",
    "pop",
    "swap",
    "clear",
    "drain",
    "retain",
    "truncate",
    "append",
    "extend",
    "write",
    "set_",
    "fetch_",
    "get_or_insert",
    "resize_",
    "sort_",
    "dedup_",
    "as_mut_",
];

/// Exact method / associated-function names treated as mutating side effects.
const MUTATING_METHOD_EXACT: &[&str] = &[
    "store",
    "take",
    "replace",
    "entry",
    "compare_exchange",
    "compare_exchange_weak",
    "borrow_mut",
    "get_mut",
    "as_mut",
    "resize",
    "sort",
    "dedup",
    "splice",
    "split_off",
];

#[derive(Clone, Debug, Eq, PartialEq)]
enum TokenKind {
    Ident(String),
    Lifetime,
    Literal,
    OpenDelim(char),
    CloseDelim(char),
    Dot,
    Comma,
    Semi,
    Bang,
    Hash,
    ColonColon,
    Assign,
    CompoundAssign(&'static str),
    NonAssignOp,
    Other(char),
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Token {
    kind: TokenKind,
    line: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct LexedFile {
    tokens: Vec<Token>,
    /// Line-number -> line-comment body text (excluding leading `//`).
    line_comments: BTreeMap<usize, Vec<String>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Violation {
    file: PathBuf,
    line: usize,
    macro_name: String,
    reason: String,
}

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{}: {}! contains potential release-dropped side effect: {}",
            self.file.display(),
            self.line,
            self.macro_name,
            self.reason
        )
    }
}

struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos.saturating_add(offset)).copied()
    }

    fn bump_byte(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos = self.pos.saturating_add(1);
        if byte == b'\n' {
            self.line = self.line.saturating_add(1);
        }
        Some(byte)
    }

    fn bump_char(&mut self) -> Option<char> {
        let rest = self.src.get(self.pos..)?;
        let ch = rest.chars().next()?;
        self.pos = self.pos.saturating_add(ch.len_utf8());
        if ch == '\n' {
            self.line = self.line.saturating_add(1);
        }
        Some(ch)
    }

    fn lex(mut self) -> LexedFile {
        let mut tokens = Vec::new();
        let mut line_comments: BTreeMap<usize, Vec<String>> = BTreeMap::new();

        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace() {
                let _ = self.bump_byte();
                continue;
            }

            // Line comment `//...`
            if b == b'/' && self.peek_at(1) == Some(b'/') {
                let comment_line = self.line;
                let _ = self.bump_byte();
                let _ = self.bump_byte();
                let start = self.pos;
                while let Some(cur) = self.peek() {
                    if cur == b'\n' {
                        break;
                    }
                    let _ = self.bump_byte();
                }
                if let Some(body) = self.src.get(start..self.pos) {
                    line_comments
                        .entry(comment_line)
                        .or_default()
                        .push(body.to_owned());
                }
                continue;
            }

            // Nested block comment `/* ... */`
            if b == b'/' && self.peek_at(1) == Some(b'*') {
                let _ = self.bump_byte();
                let _ = self.bump_byte();
                let mut depth: usize = 1;
                while depth > 0 {
                    match (self.peek(), self.peek_at(1)) {
                        (Some(b'/'), Some(b'*')) => {
                            let _ = self.bump_byte();
                            let _ = self.bump_byte();
                            depth = depth.saturating_add(1);
                        }
                        (Some(b'*'), Some(b'/')) => {
                            let _ = self.bump_byte();
                            let _ = self.bump_byte();
                            depth = depth.saturating_sub(1);
                        }
                        (Some(_), _) => {
                            let _ = self.bump_byte();
                        }
                        (None, _) => break,
                    }
                }
                continue;
            }

            let tok_line = self.line;

            // Raw string literals: `r"..."`, `r#"..."#`, `br#"..."#`, `cr#"..."#`
            if self.try_lex_raw_string() {
                tokens.push(Token {
                    kind: TokenKind::Literal,
                    line: tok_line,
                });
                continue;
            }

            // Byte/C normal string literals `b"..."`, `c"..."` and byte char literal `b'...'`
            if (b == b'b' || b == b'c') && self.peek_at(1) == Some(b'"') {
                let _ = self.bump_byte();
                self.consume_quoted_string();
                tokens.push(Token {
                    kind: TokenKind::Literal,
                    line: tok_line,
                });
                continue;
            }
            if b == b'b' && self.peek_at(1) == Some(b'\'') {
                let _ = self.bump_byte();
                self.consume_char_literal();
                tokens.push(Token {
                    kind: TokenKind::Literal,
                    line: tok_line,
                });
                continue;
            }

            // Normal string literal `"..."`
            if b == b'"' {
                self.consume_quoted_string();
                tokens.push(Token {
                    kind: TokenKind::Literal,
                    line: tok_line,
                });
                continue;
            }

            // Character literal vs lifetime/label (`'a` vs `'x'` vs `'\''`)
            if b == b'\'' {
                if self.is_char_literal_start() {
                    self.consume_char_literal();
                    tokens.push(Token {
                        kind: TokenKind::Literal,
                        line: tok_line,
                    });
                } else {
                    let _ = self.bump_byte();
                    while let Some(next) = self.peek() {
                        if is_ident_continue_ascii(next) || !next.is_ascii() {
                            let _ = self.bump_char();
                        } else {
                            break;
                        }
                    }
                    tokens.push(Token {
                        kind: TokenKind::Lifetime,
                        line: tok_line,
                    });
                }
                continue;
            }

            // Raw identifier `r#ident`
            if b == b'r'
                && self.peek_at(1) == Some(b'#')
                && self
                    .peek_at(2)
                    .is_some_and(|ch| is_ident_start_ascii(ch) || !ch.is_ascii())
            {
                let _ = self.bump_byte();
                let _ = self.bump_byte();
                let ident = self.consume_ident();
                tokens.push(Token {
                    kind: TokenKind::Ident(ident),
                    line: tok_line,
                });
                continue;
            }

            // Identifier
            if is_ident_start_ascii(b) || !b.is_ascii() {
                let ident = self.consume_ident();
                tokens.push(Token {
                    kind: TokenKind::Ident(ident),
                    line: tok_line,
                });
                continue;
            }

            // Numeric literal (consume digits/letters/underscores so `1_u64` stays one token)
            if b.is_ascii_digit() {
                while let Some(next) = self.peek() {
                    if next.is_ascii_alphanumeric() || next == b'_' {
                        let _ = self.bump_byte();
                    } else {
                        break;
                    }
                }
                tokens.push(Token {
                    kind: TokenKind::Literal,
                    line: tok_line,
                });
                continue;
            }

            // Multi-character operators and punctuation
            if let Some(kind) = self.try_lex_multi_punct() {
                tokens.push(Token {
                    kind,
                    line: tok_line,
                });
                continue;
            }

            let Some(ch) = self.bump_char() else {
                break;
            };
            let kind = match ch {
                '(' | '[' | '{' => TokenKind::OpenDelim(ch),
                ')' | ']' | '}' => TokenKind::CloseDelim(ch),
                '.' => TokenKind::Dot,
                ',' => TokenKind::Comma,
                ';' => TokenKind::Semi,
                '!' => TokenKind::Bang,
                '#' => TokenKind::Hash,
                '=' => TokenKind::Assign,
                other => TokenKind::Other(other),
            };
            tokens.push(Token {
                kind,
                line: tok_line,
            });
        }

        LexedFile {
            tokens,
            line_comments,
        }
    }

    fn try_lex_raw_string(&mut self) -> bool {
        let prefix_len = match (self.peek(), self.peek_at(1)) {
            (Some(b'r'), _) => 1usize,
            (Some(b'b' | b'c'), Some(b'r')) => 2usize,
            _ => return false,
        };
        let mut hashes: usize = 0;
        while self.peek_at(prefix_len.saturating_add(hashes)) == Some(b'#') {
            hashes = hashes.saturating_add(1);
        }
        if self.peek_at(prefix_len.saturating_add(hashes)) != Some(b'"') {
            return false;
        }
        // Consume prefix + opening hashes + opening quote.
        for _ in 0..prefix_len.saturating_add(hashes).saturating_add(1) {
            let _ = self.bump_byte();
        }
        while let Some(byte) = self.bump_byte() {
            if byte == b'"' {
                let mut matched = true;
                for h in 0..hashes {
                    if self.peek_at(h) != Some(b'#') {
                        matched = false;
                        break;
                    }
                }
                if matched {
                    for _ in 0..hashes {
                        let _ = self.bump_byte();
                    }
                    return true;
                }
            }
        }
        true
    }

    fn consume_quoted_string(&mut self) {
        let _ = self.bump_byte(); // opening '"'
        while let Some(byte) = self.bump_byte() {
            match byte {
                b'\\' => {
                    let _ = self.bump_byte();
                }
                b'"' => break,
                _ => {}
            }
        }
    }

    fn is_char_literal_start(&self) -> bool {
        // Must currently sit on '\''.
        let Some(after_quote) = self.src.get(self.pos.saturating_add(1)..) else {
            return false;
        };
        let mut chars = after_quote.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        if first == '\\' {
            return true;
        }
        if first == '\'' || first == '\n' {
            return false;
        }
        chars.next() == Some('\'')
    }

    fn consume_char_literal(&mut self) {
        let _ = self.bump_byte(); // opening '\''
        while let Some(byte) = self.bump_byte() {
            match byte {
                b'\\' => {
                    let _ = self.bump_byte();
                }
                b'\'' | b'\n' => break,
                _ => {}
            }
        }
    }

    fn consume_ident(&mut self) -> String {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if is_ident_continue_ascii(b) || !b.is_ascii() {
                let _ = self.bump_char();
            } else {
                break;
            }
        }
        self.src.get(start..self.pos).unwrap_or("").to_owned()
    }

    fn try_lex_multi_punct(&mut self) -> Option<TokenKind> {
        let b0 = self.peek()?;
        let b1 = self.peek_at(1);
        let b2 = self.peek_at(2);

        // 3-character operators: inclusive range `..=` and shift-assign `<<=`, `>>=`.
        match (b0, b1, b2) {
            (b'.', Some(b'.'), Some(b'=')) => {
                let _ = self.bump_byte();
                let _ = self.bump_byte();
                let _ = self.bump_byte();
                return Some(TokenKind::NonAssignOp);
            }
            (b'<', Some(b'<'), Some(b'=')) => {
                let _ = self.bump_byte();
                let _ = self.bump_byte();
                let _ = self.bump_byte();
                return Some(TokenKind::CompoundAssign("<<="));
            }
            (b'>', Some(b'>'), Some(b'=')) => {
                let _ = self.bump_byte();
                let _ = self.bump_byte();
                let _ = self.bump_byte();
                return Some(TokenKind::CompoundAssign(">>="));
            }
            _ => {}
        }

        // 2-character operators
        let two = match (b0, b1) {
            (b':', Some(b':')) => Some(TokenKind::ColonColon),
            (b'=', Some(b'='))
            | (b'!', Some(b'='))
            | (b'<', Some(b'='))
            | (b'>', Some(b'='))
            | (b'=', Some(b'>')) => Some(TokenKind::NonAssignOp),
            (b'+', Some(b'=')) => Some(TokenKind::CompoundAssign("+=")),
            (b'-', Some(b'=')) => Some(TokenKind::CompoundAssign("-=")),
            (b'*', Some(b'=')) => Some(TokenKind::CompoundAssign("*=")),
            (b'/', Some(b'=')) => Some(TokenKind::CompoundAssign("/=")),
            (b'%', Some(b'=')) => Some(TokenKind::CompoundAssign("%=")),
            (b'&', Some(b'=')) => Some(TokenKind::CompoundAssign("&=")),
            (b'|', Some(b'=')) => Some(TokenKind::CompoundAssign("|=")),
            (b'^', Some(b'=')) => Some(TokenKind::CompoundAssign("^=")),
            _ => None,
        };
        if two.is_some() {
            let _ = self.bump_byte();
            let _ = self.bump_byte();
        }
        two
    }
}

const fn is_ident_start_ascii(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

const fn is_ident_continue_ascii(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

const fn matching_close_delim(open: char) -> char {
    match open {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        other => other,
    }
}

fn find_matching_delim(tokens: &[Token], open_idx: usize) -> Option<usize> {
    let open = match tokens.get(open_idx)?.kind {
        TokenKind::OpenDelim(ch) => ch,
        _ => return None,
    };
    let close = matching_close_delim(open);
    let mut stack = vec![close];
    let mut idx = open_idx.saturating_add(1);
    while let Some(tok) = tokens.get(idx) {
        match tok.kind {
            TokenKind::OpenDelim(ch) => stack.push(matching_close_delim(ch)),
            TokenKind::CloseDelim(ch) => {
                if stack.last().copied() == Some(ch) {
                    let _ = stack.pop();
                    if stack.is_empty() {
                        return Some(idx);
                    }
                } else {
                    return None;
                }
            }
            _ => {}
        }
        idx = idx.saturating_add(1);
    }
    None
}

fn is_item_introducer_keyword(word: &str) -> bool {
    matches!(
        word,
        "mod"
            | "fn"
            | "async"
            | "unsafe"
            | "extern"
            | "const"
            | "struct"
            | "enum"
            | "union"
            | "trait"
            | "impl"
            | "type"
            | "static"
            | "use"
            | "macro_rules"
    )
}

/// Detect `#[cfg(test)]` attribute starting at `hash_idx` (`#`) and return the
/// index immediately after the annotated item, struct field, enum variant, or
/// match arm so test-only code is skipped without swallowing enclosing blocks.
fn skip_cfg_test_item(tokens: &[Token], hash_idx: usize) -> Option<usize> {
    if !matches!(tokens.get(hash_idx).map(|t| &t.kind), Some(TokenKind::Hash)) {
        return None;
    }
    let open_attr = hash_idx.saturating_add(1);
    if !matches!(
        tokens.get(open_attr).map(|t| &t.kind),
        Some(TokenKind::OpenDelim('['))
    ) {
        return None;
    }
    let close_attr = find_matching_delim(tokens, open_attr)?;
    let attr_inner = tokens.get(open_attr.saturating_add(1)..close_attr)?;
    let is_cfg_test = matches!(
        attr_inner,
        [
            Token {
                kind: TokenKind::Ident(cfg),
                ..
            },
            Token {
                kind: TokenKind::OpenDelim('('),
                ..
            },
            Token {
                kind: TokenKind::Ident(test),
                ..
            },
            Token {
                kind: TokenKind::CloseDelim(')'),
                ..
            }
        ] if cfg == "cfg" && test == "test"
    );
    if !is_cfg_test {
        return None;
    }

    // Advance past any additional outer attributes (`#[...]`) stacked on the same item.
    let mut idx = close_attr.saturating_add(1);
    while matches!(tokens.get(idx).map(|t| &t.kind), Some(TokenKind::Hash))
        && matches!(
            tokens.get(idx.saturating_add(1)).map(|t| &t.kind),
            Some(TokenKind::OpenDelim('['))
        )
    {
        idx = find_matching_delim(tokens, idx.saturating_add(1))?.saturating_add(1);
    }

    // Peek past optional visibility (`pub` or `pub(...)`) to classify whether this
    // attribute annotates a standalone item (always terminated by `;` or `{ ... }`)
    // versus a comma-delimited field, enum variant, or match arm.
    let mut head_idx = idx;
    if matches!(
        tokens.get(head_idx).map(|t| &t.kind),
        Some(TokenKind::Ident(word)) if word == "pub"
    ) {
        head_idx = head_idx.saturating_add(1);
        if matches!(
            tokens.get(head_idx).map(|t| &t.kind),
            Some(TokenKind::OpenDelim('('))
        ) {
            head_idx = find_matching_delim(tokens, head_idx)?.saturating_add(1);
        }
    }
    let is_standalone_item = matches!(
        tokens.get(head_idx).map(|t| &t.kind),
        Some(TokenKind::Ident(word)) if is_item_introducer_keyword(word)
    );

    while let Some(tok) = tokens.get(idx) {
        match tok.kind {
            TokenKind::OpenDelim('{') => {
                let close = find_matching_delim(tokens, idx)?;
                return Some(close.saturating_add(1));
            }
            TokenKind::OpenDelim('(' | '[') => {
                let close = find_matching_delim(tokens, idx)?;
                idx = close.saturating_add(1);
            }
            TokenKind::Semi => return Some(idx.saturating_add(1)),
            TokenKind::Comma if !is_standalone_item => return Some(idx.saturating_add(1)),
            // Never swallow the enclosing delimiter (e.g. final `#[cfg(test)]` field before `}`).
            TokenKind::CloseDelim(_) => return Some(idx),
            _ => idx = idx.saturating_add(1),
        }
    }
    Some(tokens.len())
}

fn is_debug_assert_macro(name: &str) -> Option<usize> {
    match name {
        "debug_assert" => Some(1),
        "debug_assert_eq" | "debug_assert_ne" => Some(2),
        _ => None,
    }
}

fn has_valid_pure_opt_out(
    line_comments: &BTreeMap<usize, Vec<String>>,
    start_line: usize,
    end_line: usize,
) -> bool {
    let check_line = |line_no: usize| -> bool {
        line_comments.get(&line_no).is_some_and(|comments| {
            comments.iter().any(|body| {
                body.find(PURE_OPT_OUT_MARKER)
                    .and_then(|offset| body.get(offset.saturating_add(PURE_OPT_OUT_MARKER.len())..))
                    .is_some_and(|reason| !reason.trim().is_empty())
            })
        })
    };

    if start_line > 1 && check_line(start_line.saturating_sub(1)) {
        return true;
    }
    for line_no in start_line..=end_line {
        if check_line(line_no) {
            return true;
        }
    }
    false
}

/// Split macro interior tokens into top-level comma-separated argument slices.
fn split_top_level_args(inner: &[Token]) -> Vec<&[Token]> {
    let mut args = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    for (idx, tok) in inner.iter().enumerate() {
        match tok.kind {
            TokenKind::OpenDelim(_) => depth = depth.saturating_add(1),
            TokenKind::CloseDelim(_) => depth = depth.saturating_sub(1),
            TokenKind::Comma if depth == 0 => {
                if let Some(slice) = inner.get(start..idx) {
                    args.push(slice);
                }
                start = idx.saturating_add(1);
            }
            _ => {}
        }
    }
    if let Some(tail) = inner.get(start..)
        && !tail.is_empty()
    {
        args.push(tail);
    }
    args
}

fn is_mutating_callable_name(name: &str) -> bool {
    MUTATING_METHOD_EXACT.contains(&name)
        || MUTATING_METHOD_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// Returns `true` if `tokens[name_idx]` is followed by call syntax `(` or `::<...>(`.
fn has_call_parens_after(tokens: &[Token], name_idx: usize) -> bool {
    let mut after_name = name_idx.saturating_add(1);
    if matches!(
        tokens.get(after_name).map(|t| &t.kind),
        Some(TokenKind::ColonColon)
    ) && matches!(
        tokens.get(after_name.saturating_add(1)).map(|t| &t.kind),
        Some(TokenKind::Other('<'))
    ) {
        let mut angle_depth: usize = 0;
        let mut scan = after_name.saturating_add(1);
        while let Some(tok) = tokens.get(scan) {
            match tok.kind {
                TokenKind::Other('<') => angle_depth = angle_depth.saturating_add(1),
                TokenKind::Other('>') => {
                    angle_depth = angle_depth.saturating_sub(1);
                    if angle_depth == 0 {
                        after_name = scan.saturating_add(1);
                        break;
                    }
                }
                _ => {}
            }
            scan = scan.saturating_add(1);
        }
    }
    matches!(
        tokens.get(after_name).map(|t| &t.kind),
        Some(TokenKind::OpenDelim('('))
    )
}

/// Check if `tokens[dot_idx]` (`.`) is followed by a mutating method call
/// (e.g. `.remove(...)` or `.remove::<T>(...)`).
fn detect_mutating_method_call(tokens: &[Token], dot_idx: usize) -> Option<String> {
    let name_idx = dot_idx.saturating_add(1);
    let TokenKind::Ident(method_name) = &tokens.get(name_idx)?.kind else {
        return None;
    };
    if is_mutating_callable_name(method_name) && has_call_parens_after(tokens, name_idx) {
        Some(format!("mutating method call `.{method_name}(...)`"))
    } else {
        None
    }
}

/// Check if `tokens[cc_idx]` (`::`) is followed by a mutating associated/path
/// function call (e.g. `std::mem::swap(...)`, `mem::replace(...)`, `Vec::push(...)`).
fn detect_mutating_path_call(tokens: &[Token], cc_idx: usize) -> Option<String> {
    let name_idx = cc_idx.saturating_add(1);
    let TokenKind::Ident(fn_name) = &tokens.get(name_idx)?.kind else {
        return None;
    };
    if is_mutating_callable_name(fn_name) && has_call_parens_after(tokens, name_idx) {
        Some(format!("mutating function call `::{fn_name}(...)`"))
    } else {
        None
    }
}

/// Check if `tokens[amp_idx]` (`&`) introduces a mutable borrow `&mut` or `&'a mut`.
fn is_mutable_borrow(tokens: &[Token], amp_idx: usize) -> bool {
    let mut next_idx = amp_idx.saturating_add(1);
    if matches!(
        tokens.get(next_idx).map(|t| &t.kind),
        Some(TokenKind::Lifetime)
    ) {
        next_idx = next_idx.saturating_add(1);
    }
    matches!(
        tokens.get(next_idx).map(|t| &t.kind),
        Some(TokenKind::Ident(word)) if word == "mut"
    )
}

fn inspect_argument_tokens(
    arg_tokens: &[Token],
    allow_named_format_eq: bool,
) -> Option<(usize, String)> {
    // Track whether a `let` binding is active in the current statement/expression so
    // `if let Some(x) = opt` or `let Foo { a } = foo;` is not flagged as assignment.
    let mut in_let_binding = false;
    let mut is_named_format_prefix = false;
    if allow_named_format_eq
        && matches!(
            arg_tokens.first().map(|t| &t.kind),
            Some(TokenKind::Ident(_))
        )
        && matches!(arg_tokens.get(1).map(|t| &t.kind), Some(TokenKind::Assign))
    {
        is_named_format_prefix = true;
    }

    for (idx, tok) in arg_tokens.iter().enumerate() {
        match &tok.kind {
            TokenKind::Ident(word) if word == "let" => {
                in_let_binding = true;
            }
            TokenKind::Semi => {
                in_let_binding = false;
            }
            TokenKind::CompoundAssign(op) => {
                return Some((tok.line, format!("compound assignment operator `{op}`")));
            }
            TokenKind::Assign => {
                if is_named_format_prefix && idx == 1 {
                    continue;
                }
                if in_let_binding {
                    in_let_binding = false;
                    continue;
                }
                return Some((tok.line, "assignment operator `=`".to_owned()));
            }
            TokenKind::Other('&') if is_mutable_borrow(arg_tokens, idx) => {
                return Some((tok.line, "mutable borrow `&mut`".to_owned()));
            }
            TokenKind::Dot => {
                if let Some(reason) = detect_mutating_method_call(arg_tokens, idx) {
                    return Some((tok.line, reason));
                }
            }
            TokenKind::ColonColon => {
                if let Some(reason) = detect_mutating_path_call(arg_tokens, idx) {
                    return Some((tok.line, reason));
                }
            }
            TokenKind::Ident(word)
                if word.starts_with("unlink")
                    && has_call_parens_after(arg_tokens, idx)
                    && !matches!(
                        idx.checked_sub(1)
                            .and_then(|prev| arg_tokens.get(prev))
                            .map(|t| &t.kind),
                        Some(TokenKind::Dot | TokenKind::ColonColon)
                    ) =>
            {
                return Some((
                    tok.line,
                    format!("mutating free function call `{word}(...)`"),
                ));
            }
            _ => {}
        }
    }
    None
}

fn scan_rust_source(path: &Path, source: &str) -> Vec<Violation> {
    let lexed = Lexer::new(source).lex();
    let tokens = &lexed.tokens;
    let mut violations = Vec::new();
    let mut idx = 0usize;

    while let Some(tok) = tokens.get(idx) {
        // Skip `#[cfg(test)]` items cleanly so test-only assertions are not flagged.
        if matches!(tok.kind, TokenKind::Hash)
            && let Some(next_idx) = skip_cfg_test_item(tokens, idx)
        {
            idx = next_idx;
            continue;
        }

        if let TokenKind::Ident(ref name) = tok.kind
            && let Some(expr_arg_count) = is_debug_assert_macro(name)
            && matches!(
                tokens.get(idx.saturating_add(1)).map(|t| &t.kind),
                Some(TokenKind::Bang)
            )
            && matches!(
                tokens.get(idx.saturating_add(2)).map(|t| &t.kind),
                Some(TokenKind::OpenDelim(_))
            )
        {
            // Ignore `macro_rules! debug_assert` definitions if any ever existed.
            let is_macro_def = idx > 0
                && matches!(
                    tokens.get(idx.saturating_sub(1)).map(|t| &t.kind),
                    Some(TokenKind::Bang)
                );
            if !is_macro_def
                && let Some(close_idx) = find_matching_delim(tokens, idx.saturating_add(2))
            {
                let start_line = tok.line;
                let end_line = tokens
                    .get(close_idx)
                    .map_or(start_line, |close_tok| close_tok.line);
                if !has_valid_pure_opt_out(&lexed.line_comments, start_line, end_line)
                    && let Some(inner) = tokens.get(idx.saturating_add(3)..close_idx)
                {
                    let args = split_top_level_args(inner);
                    for (arg_idx, arg_tokens) in args.iter().enumerate() {
                        let allow_named_format_eq = arg_idx >= expr_arg_count;
                        if let Some((v_line, reason)) =
                            inspect_argument_tokens(arg_tokens, allow_named_format_eq)
                        {
                            violations.push(Violation {
                                file: path.to_path_buf(),
                                line: v_line,
                                macro_name: name.clone(),
                                reason,
                            });
                            break;
                        }
                    }
                }
                idx = close_idx.saturating_add(1);
                continue;
            }
        }

        idx = idx.saturating_add(1);
    }

    violations
}

fn should_skip_dir_name(name: &str) -> bool {
    matches!(name, "tests" | "benches" | "examples" | "fuzz" | "target")
}

fn collect_production_rs_files(root: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(root)
        .map_err(|err| format!("cannot read directory {}: {err}", root.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("directory entry error: {err}"))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("cannot inspect file type {}: {err}", path.display()))?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && should_skip_dir_name(name)
            {
                continue;
            }
            collect_production_rs_files(&path, out)?;
        } else if file_type.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("rs")
        {
            out.push(path);
        }
    }
    Ok(())
}

fn workspace_root() -> Result<PathBuf, String> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| {
            format!(
                "cannot resolve workspace root from CARGO_MANIFEST_DIR={}",
                manifest_dir.display()
            )
        })?;
    if !root.join("Cargo.toml").is_file() {
        return Err(format!(
            "resolved workspace root {} does not contain Cargo.toml",
            root.display()
        ));
    }
    Ok(root.to_path_buf())
}

#[test]
fn scanner_catches_mutating_side_effects_in_debug_assert_macros() {
    let cases = [
        (
            "bounded-cache unlink regression",
            "fn evict() { debug_assert!(guard.unlink_from_bucket(idx)); }",
        ),
        (
            "compound assignment +=",
            "fn step(mut x: usize) { debug_assert!(x += 1); }",
        ),
        (
            "plain assignment =",
            "fn step(mut x: usize) { debug_assert!(x = 1); }",
        ),
        (
            "map.remove in debug_assert_eq",
            "fn check() { debug_assert_eq!(map.remove(&k), Some(v)); }",
        ),
        (
            "vec.push in debug_assert_ne",
            "fn check() { debug_assert_ne!(items.push(1), ()); }",
        ),
        (
            "atomic store",
            "fn check() { debug_assert!(flag.store(true, Ordering::Release) == ()); }",
        ),
        (
            "atomic fetch_add",
            "fn check() { debug_assert!(ctr.fetch_add(1, Ordering::Relaxed) > 0); }",
        ),
        (
            "option take",
            "fn check() { debug_assert!(slot.take().is_some()); }",
        ),
        (
            "cell replace",
            "fn check() { debug_assert_eq!(cell.replace(2), 1); }",
        ),
        (
            "entry mutation",
            "fn check() { debug_assert!(map.entry(k).or_insert(1) == &1); }",
        ),
        (
            "set_ prefix",
            "fn check() { debug_assert!(state.set_ready(true)); }",
        ),
        (
            "turbofish mutating method",
            "fn check() { debug_assert!(map.remove::<str>(\"k\").is_some()); }",
        ),
        (
            "mutating call inside format arg",
            "fn check() { debug_assert!(ok, \"removed {:?}\", map.remove(&k)); }",
        ),
        (
            "bare opt-out without justification is rejected",
            "// debug-assert-pure-ok:\nfn check() { debug_assert!(map.remove(&k).is_some()); }",
        ),
        (
            "mutable borrow &mut",
            "fn check(v: &mut Vec<u8>) { debug_assert!(helper(&mut *v)); }",
        ),
        (
            "std::mem::swap associated call",
            "fn check() { debug_assert!({ std::mem::swap(&mut a, &mut b); true }); }",
        ),
        (
            "mem::replace associated call",
            "fn check() { debug_assert_eq!(mem::replace(slot, 0), 1); }",
        ),
        (
            "mem::take associated call",
            "fn check() { debug_assert!(mem::take(slot) == 1); }",
        ),
        (
            "Vec::push associated call",
            "fn check() { debug_assert!({ Vec::push(&mut v, 1); true }); }",
        ),
        (
            "bare unlink free function",
            "fn check() { debug_assert!(unlink_from_bucket(idx)); }",
        ),
        (
            "compare_exchange atomic method",
            "fn check() { debug_assert!(a.compare_exchange(0, 1, Ordering::SeqCst, Ordering::Relaxed).is_ok()); }",
        ),
        (
            "borrow_mut RefCell method",
            "fn check() { debug_assert!(cell.borrow_mut().is_empty()); }",
        ),
        (
            "get_mut / as_mut / resize / sort / dedup / splice / split_off",
            "fn check() { debug_assert!(items.split_off(1).is_empty()); }",
        ),
        (
            "cfg(test) struct field must not swallow following production fn",
            "struct S { #[cfg(test)] pub test_only: u32 }\nfn prod() { debug_assert!(guard.unlink_from_bucket(idx)); }",
        ),
        (
            "cfg(test) struct field with comma must not swallow following production fn",
            "struct S { #[cfg(test)] test_only: u32, prod: u32 }\nfn prod() { debug_assert!(x += 1); }",
        ),
        (
            "cfg(test) enum variant must not swallow following production fn",
            "enum E { #[cfg(test)] TestOnly(u32), Prod }\nfn prod() { debug_assert!(map.remove(&k).is_some()); }",
        ),
        (
            "assignment after struct-destructuring let is still caught",
            "fn check(foo: Foo) { debug_assert!({ let Foo { a } = foo; x = a; x == a }); }",
        ),
    ];

    for (label, code) in cases {
        let violations = scan_rust_source(Path::new("synthetic.rs"), code);
        assert!(
            !violations.is_empty(),
            "expected scanner to catch side effect for case '{label}', code:\n{code}"
        );
    }
}

#[test]
fn scanner_allows_pure_reads_strings_comments_opt_outs_and_cfg_test() {
    let pure_source = r####"
fn pure_checks<'a>(x: usize, y: usize, list: &[u8], obj: &Holder, foo: Foo) {
    debug_assert!(x == y);
    debug_assert!(x != y);
    debug_assert!(list.len() <= 16);
    debug_assert!(list.len() >= 0);
    debug_assert!((0..=10).contains(&x));
    debug_assert!(matches!(x, 0..=10));
    debug_assert_eq!(obj.store.len(), 1);
    debug_assert!(x == y, "remove(x) failed: x={val}", val = x);
    debug_assert!(matches!(Some(1), Some(v) if v == 1));
    debug_assert!({
        let Foo { a } = foo;
        let snapshot = list.len();
        a <= snapshot && snapshot <= 16
    });
    let _msg = "debug_assert!(guard.unlink_from_bucket(idx))";
    let _raw = r#"debug_assert!(x += 1); debug_assert_eq!(map.remove(&k), Some(v));"#;
    let _raw2 = r##"debug_assert!(a.push(1));"##;
    let _ch_quote = '"';
    let _ch_paren = '(';
    // debug_assert!(guard.unlink_from_bucket(idx));
    /* outer /* nested */ debug_assert!(x += 1); */
    // debug-assert-pure-ok: iterator take is a pure lazy adaptor
    debug_assert!(list.iter().take(2).count() <= 2);
    debug_assert!(list.iter().take(1).count() <= 1); // debug-assert-pure-ok: pure iterator adaptor
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_only_debug_assert_is_skipped() {
        let mut x = 0usize;
        debug_assert!({ x += 1; x == 1 });
    }
}
"####;

    let violations = scan_rust_source(Path::new("pure.rs"), pure_source);
    assert!(
        violations.is_empty(),
        "expected zero violations for pure code, got:\n{}",
        violations
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn workspace_and_bounded_cache_have_zero_mutating_debug_asserts() -> Result<(), String> {
    let root = workspace_root()?;
    let crates_dir = root.join("crates");
    let bounded_cache_crates_dir = root.join("vendor").join("bounded-cache").join("crates");

    let mut files = Vec::new();
    collect_production_rs_files(&crates_dir, &mut files)?;
    collect_production_rs_files(&bounded_cache_crates_dir, &mut files)?;
    files.sort();

    assert!(
        files.len() >= 100,
        "expected audit to scan at least 100 production .rs files, found {}",
        files.len()
    );
    let expected_bounded_cache_lib = bounded_cache_crates_dir
        .join("bounded-cache")
        .join("src")
        .join("lib.rs");
    assert!(
        files.contains(&expected_bounded_cache_lib),
        "expected audit to cover {}",
        expected_bounded_cache_lib.display()
    );

    let mut violations = Vec::new();
    for path in &files {
        let source = std::fs::read_to_string(path)
            .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        let rel = path.strip_prefix(&root).unwrap_or(path);
        violations.extend(scan_rust_source(rel, &source));
    }

    assert!(
        violations.is_empty(),
        "found {} release-unsafe debug_assert side effect(s):\n{}",
        violations.len(),
        violations
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok(())
}
