//! Bounded `#![no_std]` JSON scanner and recursive-descent parser.

pub(super) fn parse_root(raw: &str) -> Result<super::JsonValue, ()> {
    let mut parser = JsonParser {
        bytes: raw.as_bytes(),
        pos: 0,
    };
    let value = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.peek().is_some() {
        return Err(());
    }
    Ok(value)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl JsonParser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos = self.pos.saturating_add(1);
        Some(b)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                self.pos = self.pos.saturating_add(1);
            } else {
                break;
            }
        }
    }

    fn expect_literal(&mut self, lit: &[u8]) -> Result<(), ()> {
        for &expected in lit {
            if self.bump() != Some(expected) {
                return Err(());
            }
        }
        Ok(())
    }

    fn parse_value(&mut self, depth: usize) -> Result<super::JsonValue, ()> {
        if depth >= super::MAX_JSON_DEPTH {
            return Err(());
        }
        self.skip_ws();
        match self.peek().ok_or(())? {
            b'n' => {
                self.expect_literal(b"null")?;
                Ok(super::JsonValue::Null)
            }
            b't' => {
                self.expect_literal(b"true")?;
                Ok(super::JsonValue::Bool(true))
            }
            b'f' => {
                self.expect_literal(b"false")?;
                Ok(super::JsonValue::Bool(false))
            }
            b'"' => self.parse_string().map(super::JsonValue::Str),
            b'[' => self.parse_array(depth + 1),
            b'{' => self.parse_object(depth + 1),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(()),
        }
    }

    fn parse_escape(&mut self) -> Result<char, ()> {
        match self.bump().ok_or(())? {
            b'"' => Ok('"'),
            b'\\' => Ok('\\'),
            b'/' => Ok('/'),
            b'b' => Ok('\x08'),
            b'f' => Ok('\x0C'),
            b'n' => Ok('\n'),
            b'r' => Ok('\r'),
            b't' => Ok('\t'),
            b'u' => self.parse_unicode_escape(),
            _ => Err(()),
        }
    }

    fn parse_unicode_escape(&mut self) -> Result<char, ()> {
        let code = self.parse_hex4()?;
        if (0xD800..=0xDBFF).contains(&code) {
            if self.bump() != Some(b'\\') || self.bump() != Some(b'u') {
                return Err(());
            }
            let low = self.parse_hex4()?;
            if !(0xDC00..=0xDFFF).contains(&low) {
                return Err(());
            }
            let combined = 0x10000 + ((u32::from(code) - 0xD800) << 10) + (u32::from(low) - 0xDC00);
            char::from_u32(combined).ok_or(())
        } else if (0xDC00..=0xDFFF).contains(&code) {
            Err(())
        } else {
            char::from_u32(u32::from(code)).ok_or(())
        }
    }

    fn parse_string(&mut self) -> Result<alloc::string::String, ()> {
        if self.bump() != Some(b'"') {
            return Err(());
        }
        let mut out = alloc::string::String::new();
        loop {
            let b = self.peek().ok_or(())?;
            if b == b'"' {
                self.pos = self.pos.saturating_add(1);
                return Ok(out);
            }
            if b == b'\\' {
                self.pos = self.pos.saturating_add(1);
                out.push(self.parse_escape()?);
                continue;
            }
            if b < 0x20 {
                return Err(());
            }
            if b < 0x80 {
                self.pos = self.pos.saturating_add(1);
                out.push(b as char);
            } else {
                let tail = self.bytes.get(self.pos..).ok_or(())?;
                let s = core::str::from_utf8(tail).map_err(|_| ())?;
                let ch = s.chars().next().ok_or(())?;
                self.pos = self.pos.saturating_add(ch.len_utf8());
                out.push(ch);
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, ()> {
        let mut val: u16 = 0;
        for _ in 0..4 {
            let b = self.bump().ok_or(())?;
            let nibble = match b {
                b'0'..=b'9' => u16::from(b - b'0'),
                b'a'..=b'f' => u16::from(b - b'a' + 10),
                b'A'..=b'F' => u16::from(b - b'A' + 10),
                _ => return Err(()),
            };
            val = (val << 4) | nibble;
        }
        Ok(val)
    }

    fn consume_digits(&mut self) {
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos = self.pos.saturating_add(1);
        }
    }

    fn parse_number(&mut self) -> Result<super::JsonValue, ()> {
        let start = self.pos;
        let mut is_nonneg_int = true;
        if self.peek() == Some(b'-') {
            is_nonneg_int = false;
            self.pos = self.pos.saturating_add(1);
        }
        match self.peek() {
            Some(b'0') => {
                self.pos = self.pos.saturating_add(1);
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(());
                }
            }
            Some(b'1'..=b'9') => self.consume_digits(),
            _ => return Err(()),
        }
        if self.peek() == Some(b'.') {
            is_nonneg_int = false;
            self.pos = self.pos.saturating_add(1);
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(());
            }
            self.consume_digits();
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_nonneg_int = false;
            self.pos = self.pos.saturating_add(1);
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos = self.pos.saturating_add(1);
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(());
            }
            self.consume_digits();
        }
        if !is_nonneg_int {
            return Ok(super::JsonValue::OtherNumber);
        }
        let slice = self.bytes.get(start..self.pos).ok_or(())?;
        let text = core::str::from_utf8(slice).map_err(|_| ())?;
        Ok(match text.parse::<u64>() {
            Ok(n) => super::JsonValue::U64(n),
            Err(_) => super::JsonValue::OtherNumber,
        })
    }

    fn parse_array(&mut self, depth: usize) -> Result<super::JsonValue, ()> {
        if self.bump() != Some(b'[') {
            return Err(());
        }
        let mut items = alloc::vec::Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos = self.pos.saturating_add(1);
            return Ok(super::JsonValue::Array(items));
        }
        loop {
            if items.len() >= super::MAX_JSON_CONTAINER_ENTRIES {
                return Err(());
            }
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.bump().ok_or(())? {
                b',' => continue,
                b']' => return Ok(super::JsonValue::Array(items)),
                _ => return Err(()),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<super::JsonValue, ()> {
        if self.bump() != Some(b'{') {
            return Err(());
        }
        let mut map = alloc::collections::BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos = self.pos.saturating_add(1);
            return Ok(super::JsonValue::Object(map));
        }
        loop {
            if map.len() >= super::MAX_JSON_CONTAINER_ENTRIES {
                return Err(());
            }
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bump() != Some(b':') {
                return Err(());
            }
            let val = self.parse_value(depth)?;
            map.insert(key, val);
            self.skip_ws();
            match self.bump().ok_or(())? {
                b',' => continue,
                b'}' => return Ok(super::JsonValue::Object(map)),
                _ => return Err(()),
            }
        }
    }
}
