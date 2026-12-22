//! Injected host capabilities (wall/monotonic clock, CSPRNG entropy, and
//! process environment snapshot) plus explicit serde default constructors.
//!
//! The `kiln-fleet` binary composition root (`src/main.rs`) installs live OS
//! handles once at startup via [`install_host_context`]. Library code and
//! tests read time, randomness, and environment exclusively through this module.

static HOST_CONTEXT: std::sync::OnceLock<HostContext> = std::sync::OnceLock::new();
static FALLBACK_EPOCH_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1_770_000_000_000);
static FALLBACK_MONOTONIC_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static FALLBACK_ENTROPY_COUNTER: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

/// Live OS capabilities injected once by the binary composition root.
#[derive(Clone)]
pub struct HostContext {
    now_epoch_ms: fn() -> u64,
    now_monotonic_ms: fn() -> u64,
    fill_random: fn(&mut [u8]) -> Result<(), String>,
    env: std::sync::Arc<std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>>,
}

impl std::fmt::Debug for HostContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostContext")
            .field("env_len", &self.env.len())
            .finish()
    }
}

impl HostContext {
    /// Constructs a host context from explicit capability callbacks and env snapshot.
    pub fn new(
        now_epoch_ms: fn() -> u64,
        now_monotonic_ms: fn() -> u64,
        fill_random: fn(&mut [u8]) -> Result<(), String>,
        env: std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>,
    ) -> Self {
        Self {
            now_epoch_ms,
            now_monotonic_ms,
            fill_random,
            env: std::sync::Arc::new(env),
        }
    }
}

/// Installs the process-wide host context from the binary composition root.
pub fn install_host_context(context: HostContext) {
    if HOST_CONTEXT.set(context).is_err() {
        // Already installed; keep the original composition-root handles.
    }
}

/// Returns current wall-clock Unix epoch milliseconds.
pub fn now_epoch_ms() -> u64 {
    if let Some(context) = HOST_CONTEXT.get() {
        return (context.now_epoch_ms)();
    }
    FALLBACK_EPOCH_MS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Returns a monotonically non-decreasing millisecond timestamp.
pub fn now_monotonic_ms() -> u64 {
    if let Some(context) = HOST_CONTEXT.get() {
        return (context.now_monotonic_ms)();
    }
    FALLBACK_MONOTONIC_MS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Fills `dest` with CSPRNG bytes in production, or deterministic BLAKE3 bytes in tests.
pub fn fill_random(dest: &mut [u8]) -> Result<(), String> {
    if let Some(context) = HOST_CONTEXT.get() {
        return (context.fill_random)(dest);
    }
    for chunk in dest.chunks_mut(blake3::OUT_LEN) {
        let counter = FALLBACK_ENTROPY_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let hash = blake3::hash(&counter.to_le_bytes());
        if let Some(src_slice) = hash.as_bytes().get(..chunk.len()) {
            chunk.copy_from_slice(src_slice);
        }
    }
    Ok(())
}

/// Reads an environment variable as UTF-8 from the captured process environment.
pub fn env_var(key: &str) -> Option<String> {
    env_var_os(key).and_then(|value| value.into_string().ok())
}

/// Hermetic fallback `PATH` used only when `HOST_CONTEXT` has not been installed.
/// Never captures the build host's compile-time `PATH` (`option_env!("PATH")`),
/// which would leak `/nix/store/*` toolchain paths and user home directories into
/// release binary `.rodata` and poison runtime closure scans.
const HERMETIC_FALLBACK_PATH: &str = "/run/current-system/sw/bin:/usr/bin:/bin";

/// Reads an environment variable as `OsString` from the captured process environment.
pub fn env_var_os(key: &str) -> Option<std::ffi::OsString> {
    if let Some(context) = HOST_CONTEXT.get() {
        return context.env.get(std::ffi::OsStr::new(key)).cloned();
    }
    if key == "PATH" {
        return Some(std::ffi::OsString::from(HERMETIC_FALLBACK_PATH));
    }
    None
}

/// Explicit serde default returning `false`.
pub const fn default_false() -> bool {
    false
}

/// Explicit serde default returning `true`.
pub const fn default_true() -> bool {
    true
}

/// Explicit serde default returning `0u16`.
pub const fn default_zero_u16() -> u16 {
    0
}

/// Explicit serde default returning `0u32`.
pub const fn default_zero_u32() -> u32 {
    0
}

/// Explicit serde default returning `0u64`.
pub const fn default_zero_u64() -> u64 {
    0
}

/// Explicit serde default returning `None`.
pub const fn default_none<T>() -> Option<T> {
    None
}

/// Explicit serde default returning an empty `String`.
pub const fn default_empty_string() -> String {
    String::new()
}

/// Explicit serde default returning an empty `Vec`.
pub const fn default_empty_vec<T>() -> Vec<T> {
    Vec::new()
}

/// Explicit serde default returning an empty `BTreeMap`.
pub const fn default_empty_map<K, V>() -> std::collections::BTreeMap<K, V> {
    std::collections::BTreeMap::new()
}

/// Explicit serde default returning an empty `BTreeSet`.
pub const fn default_empty_set<T>() -> std::collections::BTreeSet<T> {
    std::collections::BTreeSet::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    const FORBIDDEN_PROD_COMPILE_ENV_KEYS: &[&str] =
        &["PATH", "HOME", "CARGO_MANIFEST_DIR", "KILN_WORKSPACE_ROOT"];

    const FORBIDDEN_BUILD_RS_PATTERNS: &[&str] = &[
        "KILN_WORKSPACE_ROOT",
        "CARGO_MANIFEST_DIR",
        "cargo:rustc-env=PATH=",
        "cargo::rustc-env=PATH=",
        "cargo:rustc-env=HOME=",
        "cargo::rustc-env=HOME=",
        "/home/",
        "/nix/store/",
        "/mantle/store/",
    ];

    #[derive(Clone, Debug, Eq, PartialEq)]
    enum TokenKind {
        Ident(String),
        StrLit(String),
        Literal,
        Lifetime,
        OpenDelim(char),
        CloseDelim(char),
        Hash,
        Bang,
        Semi,
        Comma,
        Other(char),
    }

    #[derive(Clone, Debug, Eq, PartialEq)]
    struct Token {
        kind: TokenKind,
        line: usize,
    }

    struct RustLexer<'a> {
        src: &'a str,
        bytes: &'a [u8],
        pos: usize,
        line: usize,
    }

    impl<'a> RustLexer<'a> {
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

        fn lex(mut self) -> Vec<Token> {
            let mut tokens = Vec::new();
            while let Some(b) = self.peek() {
                if b.is_ascii_whitespace() {
                    let _ = self.bump_byte();
                    continue;
                }
                // Line comment `//...`
                if b == b'/' && self.peek_at(1) == Some(b'/') {
                    let _ = self.bump_byte();
                    let _ = self.bump_byte();
                    while let Some(cur) = self.peek() {
                        if cur == b'\n' {
                            break;
                        }
                        let _ = self.bump_byte();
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
                if let Some((is_plain_str, body)) = self.try_lex_raw_string() {
                    let kind = if is_plain_str {
                        TokenKind::StrLit(body)
                    } else {
                        TokenKind::Literal
                    };
                    tokens.push(Token {
                        kind,
                        line: tok_line,
                    });
                    continue;
                }

                // Byte/C normal string literals `b"..."`, `c"..."` and byte char literal `b'...'`
                if (b == b'b' || b == b'c') && self.peek_at(1) == Some(b'"') {
                    let _ = self.bump_byte();
                    let _ = self.consume_quoted_string();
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
                    let body = self.consume_quoted_string();
                    tokens.push(Token {
                        kind: TokenKind::StrLit(body),
                        line: tok_line,
                    });
                    continue;
                }

                // Character literal vs lifetime/label (`'a` vs `'{'` vs `'\''`)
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

                // Numeric literal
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

                let Some(ch) = self.bump_char() else {
                    break;
                };
                let kind = match ch {
                    '(' | '[' | '{' => TokenKind::OpenDelim(ch),
                    ')' | ']' | '}' => TokenKind::CloseDelim(ch),
                    '#' => TokenKind::Hash,
                    '!' => TokenKind::Bang,
                    ';' => TokenKind::Semi,
                    ',' => TokenKind::Comma,
                    other => TokenKind::Other(other),
                };
                tokens.push(Token {
                    kind,
                    line: tok_line,
                });
            }
            tokens
        }

        fn try_lex_raw_string(&mut self) -> Option<(bool, String)> {
            let (prefix_len, is_plain_str) = match (self.peek(), self.peek_at(1)) {
                (Some(b'r'), _) => (1usize, true),
                (Some(b'b' | b'c'), Some(b'r')) => (2usize, false),
                _ => return None,
            };
            let mut hashes: usize = 0;
            while self.peek_at(prefix_len.saturating_add(hashes)) == Some(b'#') {
                hashes = hashes.saturating_add(1);
            }
            if self.peek_at(prefix_len.saturating_add(hashes)) != Some(b'"') {
                return None;
            }
            for _ in 0..prefix_len.saturating_add(hashes).saturating_add(1) {
                let _ = self.bump_byte();
            }
            let body_start = self.pos;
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
                        let body_end = self.pos.saturating_sub(1);
                        for _ in 0..hashes {
                            let _ = self.bump_byte();
                        }
                        let body = self.src.get(body_start..body_end).unwrap_or("").to_owned();
                        return Some((is_plain_str, body));
                    }
                }
            }
            let body = self.src.get(body_start..self.pos).unwrap_or("").to_owned();
            Some((is_plain_str, body))
        }

        fn consume_quoted_string(&mut self) -> String {
            let _ = self.bump_byte(); // opening '"'
            let mut out = String::new();
            while let Some(ch) = self.bump_char() {
                match ch {
                    '\\' => {
                        if let Some(escaped) = self.bump_char() {
                            match escaped {
                                '\n' => {
                                    while self
                                        .peek()
                                        .is_some_and(|b| b == b' ' || b == b'\t' || b == b'\r')
                                    {
                                        let _ = self.bump_byte();
                                    }
                                }
                                'n' => out.push('\n'),
                                'r' => out.push('\r'),
                                't' => out.push('\t'),
                                '\\' => out.push('\\'),
                                '"' => out.push('"'),
                                other => out.push(other),
                            }
                        }
                    }
                    '"' => break,
                    other => out.push(other),
                }
            }
            out
        }

        fn is_char_literal_start(&self) -> bool {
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

    fn verify_balanced_delimiters(tokens: &[Token]) -> Result<(), String> {
        let mut stack: Vec<(char, usize)> = Vec::new();
        for tok in tokens {
            match tok.kind {
                TokenKind::OpenDelim(ch) => stack.push((matching_close_delim(ch), tok.line)),
                TokenKind::CloseDelim(ch) => match stack.pop() {
                    Some((expected, _)) if expected == ch => {}
                    Some((expected, open_line)) => {
                        return Err(format!(
                            "mismatched delimiter `{ch}` at line {} (expected `{expected}` opened at line {open_line})",
                            tok.line
                        ));
                    }
                    None => {
                        return Err(format!("unexpected closing `{ch}` at line {}", tok.line));
                    }
                },
                _ => {}
            }
        }
        if let Some((expected, open_line)) = stack.last() {
            return Err(format!(
                "unclosed delimiter (expected `{expected}` opened at line {open_line}, depth={})",
                stack.len()
            ));
        }
        Ok(())
    }

    fn find_matching_delim(tokens: &[Token], open_idx: usize) -> Option<usize> {
        let open = match tokens.get(open_idx)?.kind {
            TokenKind::OpenDelim(ch) => ch,
            _ => return None,
        };
        let mut stack = vec![matching_close_delim(open)];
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

    /// Returns `true` when `pred_tokens` is `test` or `all(..., test, ...)` at top level
    /// (never matching `not(test)`).
    fn cfg_predicate_requires_test(pred_tokens: &[Token]) -> bool {
        if matches!(
            pred_tokens,
            [Token {
                kind: TokenKind::Ident(word),
                ..
            }] if word == "test"
        ) {
            return true;
        }
        let is_all = matches!(
            pred_tokens.first().map(|t| &t.kind),
            Some(TokenKind::Ident(word)) if word == "all"
        ) && matches!(
            pred_tokens.get(1).map(|t| &t.kind),
            Some(TokenKind::OpenDelim('('))
        );
        if !is_all {
            return false;
        }
        let Some(close) = find_matching_delim(pred_tokens, 1) else {
            return false;
        };
        if close.saturating_add(1) != pred_tokens.len() {
            return false;
        }
        let inner = pred_tokens.get(2..close).unwrap_or(&[]);
        // Split top-level comma-separated predicates inside `all(...)`.
        let mut depth: usize = 0;
        let mut seg_start: usize = 0;
        for (i, tok) in inner.iter().enumerate() {
            match tok.kind {
                TokenKind::OpenDelim(_) => depth = depth.saturating_add(1),
                TokenKind::CloseDelim(_) => depth = depth.saturating_sub(1),
                TokenKind::Comma if depth == 0 => {
                    if cfg_predicate_requires_test(inner.get(seg_start..i).unwrap_or(&[])) {
                        return true;
                    }
                    seg_start = i.saturating_add(1);
                }
                _ => {}
            }
        }
        cfg_predicate_requires_test(inner.get(seg_start..).unwrap_or(&[]))
    }

    fn is_cfg_test_attr_inner(attr_inner: &[Token]) -> bool {
        let is_cfg = matches!(
            attr_inner.first().map(|t| &t.kind),
            Some(TokenKind::Ident(word)) if word == "cfg"
        ) && matches!(
            attr_inner.get(1).map(|t| &t.kind),
            Some(TokenKind::OpenDelim('('))
        );
        if !is_cfg {
            return false;
        }
        let Some(close) = find_matching_delim(attr_inner, 1) else {
            return false;
        };
        if close.saturating_add(1) != attr_inner.len() {
            return false;
        }
        let pred = attr_inner.get(2..close).unwrap_or(&[]);
        cfg_predicate_requires_test(pred)
    }

    /// Detects `#[cfg(test)]` / `#[cfg(all(test, ...))]` starting at `hash_idx` (`#`)
    /// (or inner `#![cfg(test)]` which skips the remainder of the current block/file)
    /// and returns the token index immediately after the test-only item/field/arm.
    fn skip_cfg_test_item(tokens: &[Token], hash_idx: usize) -> Option<usize> {
        if !matches!(tokens.get(hash_idx).map(|t| &t.kind), Some(TokenKind::Hash)) {
            return None;
        }
        let is_inner_attr = matches!(
            tokens.get(hash_idx.saturating_add(1)).map(|t| &t.kind),
            Some(TokenKind::Bang)
        );
        let open_attr = if is_inner_attr {
            hash_idx.saturating_add(2)
        } else {
            hash_idx.saturating_add(1)
        };
        if !matches!(
            tokens.get(open_attr).map(|t| &t.kind),
            Some(TokenKind::OpenDelim('['))
        ) {
            return None;
        }
        let close_attr = find_matching_delim(tokens, open_attr)?;
        let attr_inner = tokens.get(open_attr.saturating_add(1)..close_attr)?;
        if !is_cfg_test_attr_inner(attr_inner) {
            return None;
        }
        if is_inner_attr {
            return Some(tokens.len());
        }

        // Advance past stacked outer attributes (`#[...]`) on the same item.
        let mut idx = close_attr.saturating_add(1);
        while matches!(tokens.get(idx).map(|t| &t.kind), Some(TokenKind::Hash))
            && matches!(
                tokens.get(idx.saturating_add(1)).map(|t| &t.kind),
                Some(TokenKind::OpenDelim('['))
            )
        {
            idx = find_matching_delim(tokens, idx.saturating_add(1))?.saturating_add(1);
        }

        // Peek past optional visibility (`pub` or `pub(...)`) to distinguish standalone
        // items (terminated by `;` or `{ ... }`) from comma-terminated fields/arms.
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

    fn is_test_only_src_path(path: &Path) -> bool {
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && (name == "tests.rs" || name.ends_with("_tests.rs"))
        {
            return true;
        }
        path.components().any(|component| {
            component
                .as_os_str()
                .to_str()
                .is_some_and(|part| part == "tests" || part == "suite")
        })
    }

    fn scan_production_source_for_host_path_leaks(
        source: &str,
    ) -> Result<Vec<(usize, String)>, String> {
        let tokens = RustLexer::new(source).lex();
        verify_balanced_delimiters(&tokens)?;

        let mut findings = Vec::new();
        let mut idx: usize = 0;
        while let Some(tok) = tokens.get(idx) {
            if matches!(tok.kind, TokenKind::Hash)
                && let Some(next_idx) = skip_cfg_test_item(&tokens, idx)
            {
                idx = next_idx;
                continue;
            }
            if let TokenKind::Ident(ref macro_name) = tok.kind
                && matches!(macro_name.as_str(), "env" | "option_env")
                && matches!(
                    tokens.get(idx.saturating_add(1)).map(|t| &t.kind),
                    Some(TokenKind::Bang)
                )
                && matches!(
                    tokens.get(idx.saturating_add(2)).map(|t| &t.kind),
                    Some(TokenKind::OpenDelim('(' | '[' | '{'))
                )
                && let Some(close_idx) = find_matching_delim(&tokens, idx.saturating_add(2))
            {
                let args = tokens.get(idx.saturating_add(3)..close_idx).unwrap_or(&[]);
                if let Some(Token {
                    kind: TokenKind::StrLit(key),
                    ..
                }) = args.first()
                    && FORBIDDEN_PROD_COMPILE_ENV_KEYS.contains(&key.as_str())
                {
                    findings.push((tok.line, format!("{macro_name}!(\"{key}\")")));
                }
                idx = close_idx.saturating_add(1);
                continue;
            }
            idx = idx.saturating_add(1);
        }
        Ok(findings)
    }

    fn scan_build_rs_for_host_path_leaks(
        source: &str,
    ) -> Result<Vec<(usize, &'static str)>, String> {
        let tokens = RustLexer::new(source).lex();
        verify_balanced_delimiters(&tokens)?;

        let mut has_rustc_env = false;
        for tok in &tokens {
            if let TokenKind::StrLit(ref text) = tok.kind
                && (text.contains("cargo:rustc-env=") || text.contains("cargo::rustc-env="))
            {
                has_rustc_env = true;
                break;
            }
        }
        if !has_rustc_env {
            return Ok(Vec::new());
        }

        let mut findings = Vec::new();
        for tok in &tokens {
            if let TokenKind::StrLit(ref text) = tok.kind {
                for &pattern in FORBIDDEN_BUILD_RS_PATTERNS {
                    if text.contains(pattern) {
                        findings.push((tok.line, pattern));
                    }
                }
            }
        }
        Ok(findings)
    }

    fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
        let entries = std::fs::read_dir(dir)
            .map_err(|err| format!("failed to read {}: {err}", dir.display()))?;
        for entry in entries {
            let entry = entry
                .map_err(|err| format!("failed to read dir entry {}: {err}", dir.display()))?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|err| format!("failed to inspect {}: {err}", path.display()))?;
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                collect_rs_files(&path, out)?;
            } else if file_type.is_file()
                && path.extension().and_then(|ext| ext.to_str()) == Some("rs")
            {
                out.push(path);
            }
        }
        Ok(())
    }

    #[test]
    fn env_var_os_path_fallback_is_hermetic() {
        assert!(!HERMETIC_FALLBACK_PATH.contains("/nix/store/"));
        assert!(!HERMETIC_FALLBACK_PATH.contains("/mantle/store/"));
        assert!(!HERMETIC_FALLBACK_PATH.contains("/home/"));
        assert!(!HERMETIC_FALLBACK_PATH.contains("/Users/"));
        if HOST_CONTEXT.get().is_none() {
            let value = env_var_os("PATH").and_then(|os| os.into_string().ok());
            assert_eq!(value.as_deref(), Some(HERMETIC_FALLBACK_PATH));
            for key in ["HOME", "KILN_WORKSPACE_ROOT", "CARGO_MANIFEST_DIR"] {
                assert_eq!(
                    env_var_os(key),
                    None,
                    "uninstalled env_var_os({key}) must never leak host paths"
                );
            }
        }
    }

    #[test]
    fn hermetic_source_scanner_catches_all_bypass_and_cfg_test_edge_cases() -> Result<(), String> {
        // 1. Single-line `#[cfg(test)] mod tests;` and `#[cfg(test)] use ...;` must not swallow prod code.
        let single_line_cfg_test = r#"
#[cfg(test)] mod tests;
#[cfg(test)] use crate::foo::bar;

pub fn leaky_after_single_line() -> Option<&'static str> {
    option_env!("PATH")
}
"#;
        let findings = scan_production_source_for_host_path_leaks(single_line_cfg_test)?;
        assert_eq!(
            findings,
            vec![(6, "option_env!(\"PATH\")".to_owned())],
            "single-line #[cfg(test)] items must not swallow subsequent prod functions"
        );

        // 2. Comma-terminated `#[cfg(test)]` struct field must not bleed into subsequent prod impl/fn.
        let comma_field_cfg_test = r#"
pub struct Config {
    #[cfg(test)]
    debug_tag: &'static str,
    pub name: &'static str,
}

impl Config {
    pub fn leaky_after_field() -> &'static str {
        env!("HOME")
    }
}
"#;
        let findings = scan_production_source_for_host_path_leaks(comma_field_cfg_test)?;
        assert_eq!(
            findings,
            vec![(10, "env!(\"HOME\")".to_owned())],
            "comma-terminated #[cfg(test)] field must not bleed into subsequent prod items"
        );

        // 3. Unbalanced `{` inside string, raw-string, char literal, and comment in `#[cfg(test)]`
        //    must not drift delimiter depth or swallow subsequent prod code.
        let unbalanced_brace_in_test_literals = r####"
#[cfg(test)]
mod inline_tests {
    fn test_helper() -> &'static str {
        let _a = "{ unbalanced in string";
        let _b = r#"{{{ unbalanced in raw string"#;
        let _c = '{';
        // { unbalanced in line comment
        /* { nested /* { block comment */ } */
        env!("CARGO_MANIFEST_DIR")
    }
}

pub fn leaky_after_test_mod() -> &'static str {
    env!("KILN_WORKSPACE_ROOT")
}
"####;
        let findings =
            scan_production_source_for_host_path_leaks(unbalanced_brace_in_test_literals)?;
        assert_eq!(
            findings,
            vec![(15, "env!(\"KILN_WORKSPACE_ROOT\")".to_owned())],
            "braces inside test literals/comments must not drift depth or hide prod leaks"
        );

        // 4. Multi-line, spaced, raw-string, and `[]`/`{}` delimited macro invocations must be caught,
        //    while `#[cfg(not(test))]` is scanned and comments/`#[cfg(all(test, unix))]` are ignored.
        let syntax_variants = r##"
// option_env!("PATH") in comment must be ignored
/* env!("HOME") in block comment must be ignored */
#[cfg(all(test, target_os = "linux"))]
fn linux_test_only() -> &'static str {
    env!("CARGO_MANIFEST_DIR")
}

#[cfg(not(test))]
pub fn prod_only_variants() {
    let _a = env!(
        "KILN_WORKSPACE_ROOT"
    );
    let _b = option_env!( "PATH" );
    let _c = env!["HOME"];
    let _d = env!{"CARGO_MANIFEST_DIR"};
    let _e = env!(r#"PATH"#);
}
"##;
        let findings = scan_production_source_for_host_path_leaks(syntax_variants)?;
        assert_eq!(
            findings,
            vec![
                (11, "env!(\"KILN_WORKSPACE_ROOT\")".to_owned()),
                (14, "option_env!(\"PATH\")".to_owned()),
                (15, "env!(\"HOME\")".to_owned()),
                (16, "env!(\"CARGO_MANIFEST_DIR\")".to_owned()),
                (17, "env!(\"PATH\")".to_owned()),
            ],
            "multi-line, spaced, bracket/brace, and raw-string env! variants must all be detected"
        );

        // 5. Both legacy `cargo:rustc-env=` and modern `cargo::rustc-env=` must be detected in build.rs.
        let legacy_build_rs = r#"
fn main() {
    let manifest = env!("CARGO_MANIFEST_DIR");
    println!("cargo:rustc-env=KILN_WORKSPACE_ROOT={manifest}");
}
"#;
        assert!(
            !scan_build_rs_for_host_path_leaks(legacy_build_rs)?.is_empty(),
            "legacy cargo:rustc-env= baking KILN_WORKSPACE_ROOT must be flagged"
        );

        let modern_build_rs = r#"
fn main() {
    println!("cargo::rustc-env=PATH=/home/builder/.cargo/bin:/nix/store/abc-bin");
}
"#;
        let modern_findings = scan_build_rs_for_host_path_leaks(modern_build_rs)?;
        assert!(
            modern_findings
                .iter()
                .any(|(_, pat)| *pat == "cargo::rustc-env=PATH="),
            "modern cargo::rustc-env= baking PATH must be flagged: {modern_findings:?}"
        );
        assert!(
            modern_findings.iter().any(|(_, pat)| *pat == "/home/"),
            "modern cargo::rustc-env= baking /home/ must be flagged: {modern_findings:?}"
        );

        let clean_build_rs = r#"
fn main() {
    // cargo::rustc-env=KILN_WORKSPACE_ROOT=/home/ignored-comment
    println!("cargo::rerun-if-changed=build.rs");
}
"#;
        assert!(
            scan_build_rs_for_host_path_leaks(clean_build_rs)?.is_empty(),
            "clean build.rs without rustc-env must not trigger"
        );
        Ok(())
    }

    #[test]
    fn workspace_production_sources_have_no_compile_time_host_path_leaks() -> Result<(), String> {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let workspace_root = manifest_dir
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| "cannot resolve workspace root from CARGO_MANIFEST_DIR".to_owned())?;
        let crates_dir = workspace_root.join("crates");
        let crate_entries = std::fs::read_dir(&crates_dir)
            .map_err(|err| format!("failed to read {}: {err}", crates_dir.display()))?;

        let mut violations = Vec::new();
        let mut scanned_files: usize = 0;
        for entry in crate_entries {
            let entry = entry.map_err(|err| format!("failed to read crate entry: {err}"))?;
            let crate_path = entry.path();
            if !crate_path.is_dir() {
                continue;
            }
            let build_rs = crate_path.join("build.rs");
            if build_rs.is_file() {
                let source = std::fs::read_to_string(&build_rs)
                    .map_err(|err| format!("failed to read {}: {err}", build_rs.display()))?;
                let findings = scan_build_rs_for_host_path_leaks(&source)
                    .map_err(|err| format!("{}: {err}", build_rs.display()))?;
                for (line_no, pattern) in findings {
                    violations.push(format!(
                        "{}:{line_no}: forbidden {pattern}",
                        build_rs.display()
                    ));
                }
            }
            let src_dir = crate_path.join("src");
            if !src_dir.is_dir() {
                continue;
            }
            let mut rs_files = Vec::new();
            collect_rs_files(&src_dir, &mut rs_files)?;
            for file in rs_files {
                if is_test_only_src_path(&file) {
                    continue;
                }
                scanned_files = scanned_files.saturating_add(1);
                let source = std::fs::read_to_string(&file)
                    .map_err(|err| format!("failed to read {}: {err}", file.display()))?;
                let findings = scan_production_source_for_host_path_leaks(&source)
                    .map_err(|err| format!("{}: {err}", file.display()))?;
                for (line_no, pattern) in findings {
                    violations.push(format!("{}:{line_no}: forbidden {pattern}", file.display()));
                }
            }
        }

        assert!(
            scanned_files > 100,
            "expected to scan >100 workspace production .rs files, scanned {scanned_files}"
        );
        assert!(
            violations.is_empty(),
            "production compile-time host path leaks detected:\n{}",
            violations.join("\n")
        );
        Ok(())
    }
}
