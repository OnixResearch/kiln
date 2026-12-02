//! Lexical cursor and scalar readers for Nickel literal manifests.

const ASCII_CONTROL_LIMIT: u8 = 0x20;

pub(super) struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub(super) const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    pub(super) const fn is_at_end(&self) -> bool {
        self.pos == self.bytes.len()
    }

    pub(super) fn advance(&mut self, delta: usize) {
        self.pos = self.pos.saturating_add(delta);
    }

    pub(super) fn skip_ws_and_comments(&mut self) {
        while let Some(&byte) = self.bytes.get(self.pos) {
            if byte.is_ascii_whitespace() {
                self.pos += 1;
            } else if byte == b'#' {
                while self.bytes.get(self.pos).is_some_and(|&ch| ch != b'\n') {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    pub(super) fn peek(&mut self) -> Option<u8> {
        self.skip_ws_and_comments();
        self.bytes.get(self.pos).copied()
    }

    pub(super) fn expect_byte(&mut self, expected: u8) -> Result<(), String> {
        if self.peek() != Some(expected) {
            return Err(format!("expected '{}'", char::from(expected)));
        }
        self.pos += 1;
        Ok(())
    }

    pub(super) fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1;
        let mut out = String::new();
        while let Some(&byte) = self.bytes.get(self.pos) {
            self.pos += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    if out.len() >= super::MAX_BUNDLE_FILE_BYTES {
                        return Err("manifest string exceeds limit".into());
                    }
                    out.push(self.read_escape()?);
                }
                ch if ch < ASCII_CONTROL_LIMIT => return Err("control character in string".into()),
                _ => {
                    if out.len() >= super::MAX_BUNDLE_FILE_BYTES {
                        return Err("manifest string exceeds limit".into());
                    }
                    out.push(self.read_utf8_char()?);
                }
            }
        }
        Err("unterminated string".into())
    }

    fn read_escape(&mut self) -> Result<char, String> {
        let esc = *self
            .bytes
            .get(self.pos)
            .ok_or_else(|| "unterminated string escape".to_owned())?;
        self.pos += 1;
        match esc {
            b'"' => Ok('"'),
            b'\\' => Ok('\\'),
            b'n' => Ok('\n'),
            b'r' => Ok('\r'),
            b't' => Ok('\t'),
            _ => Err("unsupported escape sequence".into()),
        }
    }

    fn read_utf8_char(&mut self) -> Result<char, String> {
        self.pos -= 1;
        let slice = self
            .bytes
            .get(self.pos..)
            .ok_or_else(|| "unexpected EOF in string".to_owned())?;
        let rest = std::str::from_utf8(slice).map_err(|_| "invalid UTF-8 in string".to_owned())?;
        let ch = rest
            .chars()
            .next()
            .ok_or_else(|| "unexpected EOF in string".to_owned())?;
        self.pos += ch.len_utf8();
        Ok(ch)
    }

    pub(super) fn parse_ident(&mut self) -> Result<String, String> {
        let start = self.pos;
        while let Some(&byte) = self.bytes.get(self.pos) {
            if byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err("expected identifier".into());
        }
        let slice = self
            .bytes
            .get(start..self.pos)
            .ok_or_else(|| "identifier bounds invalid".to_owned())?;
        std::str::from_utf8(slice)
            .map(str::to_owned)
            .map_err(|_| "invalid UTF-8 identifier".into())
    }

    pub(super) fn parse_integer(&mut self) -> Result<serde_json::Value, String> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        let digits_start = self.pos;
        while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
            self.pos += 1;
        }
        if self.pos == digits_start {
            return Err("expected digits in integer".into());
        }
        let raw = self
            .bytes
            .get(start..self.pos)
            .ok_or_else(|| "integer bounds invalid".to_owned())?;
        let slice = std::str::from_utf8(raw).map_err(|_| "invalid integer".to_owned())?;
        let parsed = slice
            .parse::<i64>()
            .map_err(|_| "integer out of i64 range".to_owned())?;
        Ok(serde_json::Value::Number(parsed.into()))
    }

    pub(super) fn parse_keyword(&mut self) -> Result<serde_json::Value, String> {
        let rest = self.bytes.get(self.pos..).unwrap_or(&[]);
        for (word, value) in [
            (b"true".as_slice(), serde_json::Value::Bool(true)),
            (b"false".as_slice(), serde_json::Value::Bool(false)),
            (b"null".as_slice(), serde_json::Value::Null),
        ] {
            let is_boundary = !self
                .bytes
                .get(self.pos + word.len())
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_');
            if rest.starts_with(word) && is_boundary {
                self.pos += word.len();
                return Ok(value);
            }
        }
        Err("unexpected identifier value".into())
    }
}
