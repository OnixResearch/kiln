//! Strict iterative parser for Nickel literal data values.
//!
//! Accepts `{ k = v }`, `[ ... ]`, `"..."`, integers, bools, `null`, and `#` comments.

const MAX_NICKEL_ITEMS: usize = 1024;
const MAX_NICKEL_STEPS: usize = 65_536;

enum Container {
    Array(Vec<serde_json::Value>),
    Record {
        map: serde_json::Map<String, serde_json::Value>,
        pending_key: String,
    },
}

struct FrameStack(Vec<Container>);

enum NextStep {
    Value(serde_json::Value),
    Descend,
}

pub(super) fn parse_nickel_literal(input: &str) -> Result<serde_json::Value, String> {
    let mut cursor = super::tokens::Cursor::new(input.as_bytes());
    let value = parse_root(&mut cursor)?;
    cursor.skip_ws_and_comments();
    if !cursor.is_at_end() {
        return Err("unexpected trailing tokens in manifest".into());
    }
    Ok(value)
}

fn parse_root(cursor: &mut super::tokens::Cursor<'_>) -> Result<serde_json::Value, String> {
    let mut stack = FrameStack(Vec::with_capacity(super::MAX_NICKEL_DEPTH));
    for _ in 0..MAX_NICKEL_STEPS {
        match step_value(cursor, &mut stack)? {
            NextStep::Descend => {}
            NextStep::Value(value) => {
                if let Some(root) = deliver_value(cursor, &mut stack, value)? {
                    return Ok(root);
                }
            }
        }
    }
    Err("manifest complexity limit exceeded".into())
}

fn step_value(
    cursor: &mut super::tokens::Cursor<'_>,
    stack: &mut FrameStack,
) -> Result<NextStep, String> {
    match cursor.peek() {
        Some(b'{') => open_record(cursor, stack),
        Some(b'[') => open_array(cursor, stack),
        Some(b'"') => cursor
            .parse_string()
            .map(serde_json::Value::String)
            .map(NextStep::Value),
        Some(b'-' | b'0'..=b'9') => cursor.parse_integer().map(NextStep::Value),
        Some(b't' | b'f' | b'n') => cursor.parse_keyword().map(NextStep::Value),
        Some(other) => Err(format!("unexpected byte 0x{other:02x}")),
        None => Err("unexpected EOF".into()),
    }
}

fn open_record(
    cursor: &mut super::tokens::Cursor<'_>,
    stack: &mut FrameStack,
) -> Result<NextStep, String> {
    if stack.0.len() >= super::MAX_NICKEL_DEPTH {
        return Err("manifest nesting depth exceeded".into());
    }
    cursor.advance(1);
    if cursor.peek() == Some(b'}') {
        cursor.advance(1);
        return Ok(NextStep::Value(serde_json::Value::Object(
            serde_json::Map::new(),
        )));
    }
    let pending_key = parse_record_key(cursor)?;
    cursor.expect_byte(b'=')?;
    stack.0.push(Container::Record {
        map: serde_json::Map::new(),
        pending_key,
    });
    Ok(NextStep::Descend)
}

fn open_array(
    cursor: &mut super::tokens::Cursor<'_>,
    stack: &mut FrameStack,
) -> Result<NextStep, String> {
    if stack.0.len() >= super::MAX_NICKEL_DEPTH {
        return Err("manifest nesting depth exceeded".into());
    }
    cursor.advance(1);
    if cursor.peek() == Some(b']') {
        cursor.advance(1);
        return Ok(NextStep::Value(serde_json::Value::Array(Vec::new())));
    }
    stack.0.push(Container::Array(Vec::new()));
    Ok(NextStep::Descend)
}

fn deliver_value(
    cursor: &mut super::tokens::Cursor<'_>,
    stack: &mut FrameStack,
    mut value: serde_json::Value,
) -> Result<Option<serde_json::Value>, String> {
    for _ in 0..=super::MAX_NICKEL_DEPTH {
        let Some(top) = stack.0.pop() else {
            return Ok(Some(value));
        };
        match top {
            Container::Array(items) => match finish_array_item(cursor, items, value)? {
                Ok(completed) => value = completed,
                Err(open) => {
                    stack.0.push(open);
                    return Ok(None);
                }
            },
            Container::Record { map, pending_key } => {
                match finish_record_field(cursor, map, pending_key, value)? {
                    Ok(completed) => value = completed,
                    Err(open) => {
                        stack.0.push(open);
                        return Ok(None);
                    }
                }
            }
        }
    }
    Err("manifest nesting depth exceeded".into())
}

fn finish_array_item(
    cursor: &mut super::tokens::Cursor<'_>,
    mut items: Vec<serde_json::Value>,
    value: serde_json::Value,
) -> Result<Result<serde_json::Value, Container>, String> {
    if items.len() >= MAX_NICKEL_ITEMS {
        return Err("manifest array item limit exceeded".into());
    }
    items.push(value);
    match cursor.peek() {
        Some(b',') => {
            cursor.advance(1);
            if cursor.peek() == Some(b']') {
                cursor.advance(1);
                Ok(Ok(serde_json::Value::Array(items)))
            } else {
                Ok(Err(Container::Array(items)))
            }
        }
        Some(b']') => {
            cursor.advance(1);
            Ok(Ok(serde_json::Value::Array(items)))
        }
        Some(_) | None => Err("expected ',' or ']' in array".into()),
    }
}

fn finish_record_field(
    cursor: &mut super::tokens::Cursor<'_>,
    mut map: serde_json::Map<String, serde_json::Value>,
    pending_key: String,
    value: serde_json::Value,
) -> Result<Result<serde_json::Value, Container>, String> {
    if map.len() >= MAX_NICKEL_ITEMS {
        return Err("manifest record field limit exceeded".into());
    }
    map.insert(pending_key, value);
    match cursor.peek() {
        Some(b',') => {
            cursor.advance(1);
            if cursor.peek() == Some(b'}') {
                cursor.advance(1);
                return Ok(Ok(serde_json::Value::Object(map)));
            }
            let next_key = parse_record_key(cursor)?;
            cursor.expect_byte(b'=')?;
            Ok(Err(Container::Record {
                map,
                pending_key: next_key,
            }))
        }
        Some(b'}') => {
            cursor.advance(1);
            Ok(Ok(serde_json::Value::Object(map)))
        }
        Some(_) | None => Err("expected ',' or '}' in record".into()),
    }
}

fn parse_record_key(cursor: &mut super::tokens::Cursor<'_>) -> Result<String, String> {
    match cursor.peek() {
        Some(b'"') => cursor.parse_string(),
        Some(byte) if byte.is_ascii_alphabetic() || byte == b'_' => cursor.parse_ident(),
        Some(_) | None => Err("expected record field or '}'".into()),
    }
}
