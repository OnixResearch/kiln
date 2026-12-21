//! Bounded iterative CPython-compatible canonical JSON serialization
//! (`ensure_ascii=True`, `separators=(",", ":")`, `sort_keys=True`, including
//! `0x7f` DEL escaping, UTF-16 surrogate pairs, and exact CPython `float.__repr__`
//! formatting) and canonical receipt BLAKE3.
//!
//! # Precision notes
//!
//! - Integers outside the signed/unsigned 64-bit range (`i64`/`u64`) are
//!   unsupported because `serde_json` (without `arbitrary_precision`) represents
//!   out-of-range JSON integers as `f64` (e.g., `1.8446744073709552e+19`).
//! - `serde_json`'s `float_roundtrip` feature is enabled so `f64` JSON parsing
//!   matches IEEE-754 round-trip precision. Known rare limitation: on exact
//!   decimal midpoint ties (e.g. `1063102783414874.25`), CPython's `dtoa` breaks
//!   ties to even (`1063102783414874.2`) whereas Rust's `{:e}` formatter can
//!   select the other shortest round-trip digit (`.3`).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::hex::blake3_hash_hex;

/// Maximum JSON container nesting depth admitted by [`try_canonical_python_json_string`]
/// and [`compute_canonical_receipt_blake3`].
pub const MAX_CANONICAL_JSON_DEPTH: u64 = 128;

const MAX_CANONICAL_JSON_DEPTH_USIZE: usize = 128;
const MAX_F64_SIGNIFICANT_DIGITS: usize = 32;

/// Fail-closed error type for canonical Python JSON serialization and receipt hashing.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanonicalJsonError {
    InvalidJson { detail: String },
    NotJsonObject,
    NestingLimitExceeded { max_depth: u64 },
}

impl fmt::Display for CanonicalJsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson { detail } => write!(f, "receipt_json is not valid JSON: {detail}"),
            Self::NotJsonObject => write!(f, "receipt_json must be a top-level JSON object"),
            Self::NestingLimitExceeded { max_depth } => {
                write!(f, "JSON nesting depth exceeds maximum {max_depth}")
            }
        }
    }
}

impl core::error::Error for CanonicalJsonError {}

enum CanonFrame<'a> {
    Array {
        iter: core::slice::Iter<'a, Value>,
        first: bool,
    },
    Object {
        iter: alloc::vec::IntoIter<(&'a str, &'a Value)>,
        first: bool,
    },
}

enum Descent<'a> {
    ScalarWritten,
    Array(&'a [Value]),
    Object(&'a Map<String, Value>),
}

/// Serialize a JSON value with exact CPython
/// `json.dumps(obj, separators=(",", ":"), sort_keys=True, ensure_ascii=True)`
/// byte parity using a strictly bounded iterative stack (zero recursion).
///
/// Escapes control characters (`0x00..=0x1f`), `0x7f` (DEL -> `\u007f`),
/// BMP non-ASCII (`\uXXXX`), and supplementary-plane Unicode via UTF-16
/// surrogate pairs, and formats `f64` values with CPython `float.__repr__`
/// rules. Integers outside `i64`/`u64` are unsupported (`serde_json` parses
/// them as `f64`).
///
/// # Errors
/// Returns [`CanonicalJsonError::NestingLimitExceeded`] if JSON nesting exceeds
/// [`MAX_CANONICAL_JSON_DEPTH`].
pub fn try_canonical_python_json_string(value: &Value) -> Result<String, CanonicalJsonError> {
    let mut out = String::new();
    let mut stack: Vec<CanonFrame<'_>> = Vec::with_capacity(16);

    push_bounded(
        emit_scalar_or_classify(value, &mut out),
        &mut out,
        &mut stack,
    )?;

    while let Some(next_val) = next_from_top(&mut stack, &mut out) {
        push_bounded(
            emit_scalar_or_classify(next_val, &mut out),
            &mut out,
            &mut stack,
        )?;
    }

    Ok(out)
}

/// Serialize a JSON value with exact CPython
/// `json.dumps(obj, separators=(",", ":"), sort_keys=True, ensure_ascii=True)`
/// byte parity using an iterative stack (zero recursion, no depth truncation).
///
/// Because `value` is already finite in memory, this infallible variant always
/// renders the complete value without truncating or returning a sentinel string.
/// For untrusted JSON inputs where a strict nesting ceiling is required, use
/// [`try_canonical_python_json_string`] or [`compute_canonical_receipt_blake3`].
/// Integers outside `i64`/`u64` are unsupported (`serde_json` parses them as `f64`).
#[must_use]
pub fn canonical_python_json_string(value: &Value) -> String {
    let mut out = String::new();
    let mut stack: Vec<CanonFrame<'_>> = Vec::with_capacity(16);

    push_unbounded(
        emit_scalar_or_classify(value, &mut out),
        &mut out,
        &mut stack,
    );

    while let Some(next_val) = next_from_top(&mut stack, &mut out) {
        push_unbounded(
            emit_scalar_or_classify(next_val, &mut out),
            &mut out,
            &mut stack,
        );
    }

    out
}

fn next_from_top<'a>(stack: &mut Vec<CanonFrame<'a>>, out: &mut String) -> Option<&'a Value> {
    while let Some(top) = stack.last_mut() {
        match top {
            CanonFrame::Array { iter, first } => {
                if let Some(next_item) = iter.next() {
                    if !*first {
                        out.push(',');
                    }
                    *first = false;
                    return Some(next_item);
                }
                let _popped = stack.pop();
                out.push(']');
            }
            CanonFrame::Object { iter, first } => {
                if let Some((key, next_val)) = iter.next() {
                    if !*first {
                        out.push(',');
                    }
                    *first = false;
                    write_python_escaped_json_string(out, key);
                    out.push(':');
                    return Some(next_val);
                }
                let _popped = stack.pop();
                out.push('}');
            }
        }
    }
    None
}

fn emit_scalar_or_classify<'a>(value: &'a Value, out: &mut String) -> Descent<'a> {
    match value {
        Value::Null => {
            out.push_str("null");
            Descent::ScalarWritten
        }
        Value::Bool(true) => {
            out.push_str("true");
            Descent::ScalarWritten
        }
        Value::Bool(false) => {
            out.push_str("false");
            Descent::ScalarWritten
        }
        Value::Number(num) => {
            if num.is_i64() || num.is_u64() {
                out.push_str(&num.to_string());
            } else if let Some(f) = num.as_f64() {
                write_cpython_f64(out, f);
            } else {
                out.push_str(&num.to_string());
            }
            Descent::ScalarWritten
        }
        Value::String(s) => {
            write_python_escaped_json_string(out, s);
            Descent::ScalarWritten
        }
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                Descent::ScalarWritten
            } else {
                Descent::Array(items.as_slice())
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                Descent::ScalarWritten
            } else {
                Descent::Object(map)
            }
        }
    }
}

fn build_frame<'a>(descent: Descent<'a>, out: &mut String) -> Option<CanonFrame<'a>> {
    match descent {
        Descent::ScalarWritten => None,
        Descent::Array(items) => {
            out.push('[');
            Some(CanonFrame::Array {
                iter: items.iter(),
                first: true,
            })
        }
        Descent::Object(map) => {
            let cap = map.len();
            let mut entries: Vec<(&'a str, &'a Value)> = Vec::with_capacity(cap);
            for (k, v) in map {
                if entries.len() < cap {
                    entries.push((k.as_str(), v));
                }
            }
            entries.sort_unstable_by_key(|(k, _)| *k);
            out.push('{');
            Some(CanonFrame::Object {
                iter: entries.into_iter(),
                first: true,
            })
        }
    }
}

fn push_bounded<'a>(
    descent: Descent<'a>,
    out: &mut String,
    stack: &mut Vec<CanonFrame<'a>>,
) -> Result<(), CanonicalJsonError> {
    if matches!(descent, Descent::ScalarWritten) {
        return Ok(());
    }
    if stack.len() >= MAX_CANONICAL_JSON_DEPTH_USIZE {
        return Err(CanonicalJsonError::NestingLimitExceeded {
            max_depth: MAX_CANONICAL_JSON_DEPTH,
        });
    }
    if let Some(frame) = build_frame(descent, out) {
        stack.push(frame);
    }
    Ok(())
}

fn push_unbounded<'a>(descent: Descent<'a>, out: &mut String, stack: &mut Vec<CanonFrame<'a>>) {
    if let Some(frame) = build_frame(descent, out) {
        stack.push(frame);
    }
}

fn write_cpython_f64(out: &mut String, value: f64) {
    if value == 0.0 {
        if value.is_sign_negative() {
            out.push_str("-0.0");
        } else {
            out.push_str("0.0");
        }
        return;
    }

    let negative = value.is_sign_negative();
    let abs_val = value.abs();
    let sci = format!("{abs_val:e}");
    let Some((mantissa, exp_str)) = sci.split_once('e') else {
        out.push_str(&sci);
        return;
    };
    let Ok(exp) = exp_str.parse::<i32>() else {
        out.push_str(&sci);
        return;
    };

    let mut digits = String::with_capacity(mantissa.len());
    for ch in mantissa.chars() {
        if ch != '.' && digits.len() < MAX_F64_SIGNIFICANT_DIGITS {
            digits.push(ch);
        }
    }

    if negative {
        out.push('-');
    }

    if (-4..16).contains(&exp) {
        write_cpython_f64_fixed(out, &digits, exp);
    } else {
        write_cpython_f64_scientific(out, &digits, exp);
    }
}

fn write_cpython_f64_fixed(out: &mut String, digits: &str, exp: i32) {
    let point_pos = exp.saturating_add(1);
    if point_pos <= 0 {
        out.push_str("0.");
        for _ in 0..point_pos.unsigned_abs() {
            out.push('0');
        }
        out.push_str(digits);
        return;
    }

    let Ok(point_usize) = usize::try_from(point_pos) else {
        return;
    };
    if point_usize < digits.len() {
        if let Some((int_part, frac_part)) = digits.split_at_checked(point_usize) {
            out.push_str(int_part);
            out.push('.');
            out.push_str(frac_part);
        }
    } else {
        out.push_str(digits);
        for _ in digits.len()..point_usize {
            out.push('0');
        }
        out.push_str(".0");
    }
}

fn write_cpython_f64_scientific(out: &mut String, digits: &str, exp: i32) {
    let mut chars = digits.chars();
    if let Some(first) = chars.next() {
        out.push(first);
        let rest = chars.as_str();
        if !rest.is_empty() {
            out.push('.');
            out.push_str(rest);
        }
    }
    out.push('e');
    if exp >= 0 {
        out.push('+');
    } else {
        out.push('-');
    }
    let abs_exp = exp.unsigned_abs();
    if abs_exp < 10 {
        out.push('0');
    }
    out.push_str(&abs_exp.to_string());
}

fn push_unicode_escape_u16(out: &mut String, unit: u16) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push_str("\\u");
    for shift in [12u32, 8, 4, 0] {
        let nibble = usize::from((unit >> shift) & 0x0f);
        if let Some(&ch) = HEX.get(nibble) {
            out.push(char::from(ch));
        }
    }
}

fn write_python_escaped_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) >= 0x20 && u32::from(c) <= 0x7e => out.push(c),
            c => {
                // Covers 0x00..=0x1f (other control chars), 0x7f (DEL -> \u007f),
                // BMP non-ASCII (\uXXXX), and non-BMP UTF-16 surrogate pairs.
                let mut utf16 = [0u16; 2];
                for unit in c.encode_utf16(&mut utf16) {
                    push_unicode_escape_u16(out, *unit);
                }
            }
        }
    }
    out.push('"');
}

/// Compute the canonical lowercase 64-hex BLAKE3 digest of a JSON receipt object
/// with exact `verify-host-boot-login.sh` `compute_receipt_b3` parity.
///
/// Requires `receipt_json` to parse as a JSON object, strips any top-level
/// `"receipt_blake3"` key, canonicalizes using
/// `json.dumps(obj, separators=(",", ":"), sort_keys=True, ensure_ascii=True)`
/// rules, and returns `blake3(canonical_bytes)`.
///
/// # Errors
/// Returns [`CanonicalJsonError`] if `receipt_json` is invalid JSON, not a
/// top-level JSON object, or exceeds [`MAX_CANONICAL_JSON_DEPTH`].
pub fn compute_canonical_receipt_blake3(receipt_json: &str) -> Result<String, CanonicalJsonError> {
    let parsed: Value =
        serde_json::from_str(receipt_json).map_err(|err| CanonicalJsonError::InvalidJson {
            detail: err.to_string(),
        })?;
    let Value::Object(mut obj) = parsed else {
        return Err(CanonicalJsonError::NotJsonObject);
    };
    let _removed = obj.remove("receipt_blake3");
    let canonical = try_canonical_python_json_string(&Value::Object(obj))?;
    Ok(blake3_hash_hex(canonical.as_bytes()))
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    #[test]
    fn matches_cpython_ensure_ascii_including_del_and_surrogates() -> Result<(), CanonicalJsonError>
    {
        let value = serde_json::json!({
            "z": 1,
            "a": "caf\u{00e9}",
            "del": "a\u{007f}b",
            "ctrl": "\u{0000}\u{0008}\u{000c}\n\r\t\u{001f}",
            "emoji": "\u{1f680}",
            "nested": { "b": [], "a": {} }
        });
        let rendered = try_canonical_python_json_string(&value)?;
        assert_eq!(
            rendered,
            r#"{"a":"caf\u00e9","ctrl":"\u0000\b\f\n\r\t\u001f","del":"a\u007fb","emoji":"\ud83d\ude80","nested":{"a":{},"b":[]},"z":1}"#
        );
        assert_eq!(canonical_python_json_string(&value), rendered);
        Ok(())
    }

    #[test]
    fn matches_cpython_float_repr_vectors() -> Result<(), CanonicalJsonError> {
        let cases: &[(&str, &str)] = &[
            ("1e-05", "1e-05"),
            ("0.00001", "1e-05"),
            ("1e-07", "1e-07"),
            ("0.0000001", "1e-07"),
            ("0.0001", "0.0001"),
            ("1e-4", "0.0001"),
            ("1e+16", "1e+16"),
            ("1e16", "1e+16"),
            ("1e+21", "1e+21"),
            ("1.5e+300", "1.5e+300"),
            ("2.5e-300", "2.5e-300"),
            ("1000000000000000.0", "1000000000000000.0"),
            ("-0.0", "-0.0"),
            ("0.0", "0.0"),
            ("123456.789", "123456.789"),
            ("-1e-05", "-1e-05"),
            ("-1.5e+300", "-1.5e+300"),
            ("1.0", "1.0"),
            ("0", "0"),
            ("-42", "-42"),
        ];

        for &(input_json, expected) in cases {
            let parsed: Value = serde_json::from_str(input_json).map_err(|err| {
                CanonicalJsonError::InvalidJson {
                    detail: err.to_string(),
                }
            })?;
            let rendered_try = try_canonical_python_json_string(&parsed)?;
            let rendered_infallible = canonical_python_json_string(&parsed);
            assert_eq!(
                rendered_try, expected,
                "try_canonical_python_json_string mismatch for {input_json}"
            );
            assert_eq!(
                rendered_infallible, expected,
                "canonical_python_json_string mismatch for {input_json}"
            );
        }
        Ok(())
    }

    #[test]
    fn receipt_blake3_strips_top_level_key_and_rejects_non_object() -> Result<(), CanonicalJsonError>
    {
        let base = serde_json::json!({
            "schema": "onixos.verify-receipt.v1",
            "passed": true,
            "generation_blake3": "a".repeat(64),
            "elapsed_sec": 0.00001_f64,
            "note": "ok\u{007f}"
        });
        let raw_base = base.to_string();
        let digest = compute_canonical_receipt_blake3(&raw_base)?;

        let with_field = serde_json::json!({
            "receipt_blake3": digest,
            "note": "ok\u{007f}",
            "elapsed_sec": 1e-5_f64,
            "generation_blake3": "a".repeat(64),
            "passed": true,
            "schema": "onixos.verify-receipt.v1"
        })
        .to_string();
        assert_eq!(compute_canonical_receipt_blake3(&with_field)?, digest);

        assert_eq!(
            compute_canonical_receipt_blake3("[1, 2, 3]"),
            Err(CanonicalJsonError::NotJsonObject)
        );
        assert!(matches!(
            compute_canonical_receipt_blake3("{not-json"),
            Err(CanonicalJsonError::InvalidJson { .. })
        ));
        Ok(())
    }

    #[test]
    fn try_fails_closed_at_depth_129_while_infallible_renders_complete_output() {
        let mut val = Value::Null;
        for _ in 0..=MAX_CANONICAL_JSON_DEPTH_USIZE {
            val = Value::Array(vec![val]);
        }
        assert_eq!(
            try_canonical_python_json_string(&val),
            Err(CanonicalJsonError::NestingLimitExceeded {
                max_depth: MAX_CANONICAL_JSON_DEPTH,
            })
        );

        let full = canonical_python_json_string(&val);
        let depth = MAX_CANONICAL_JSON_DEPTH_USIZE.saturating_add(1);
        let expected = format!("{}null{}", "[".repeat(depth), "]".repeat(depth));
        assert_eq!(full, expected);
    }

    #[test]
    fn float_roundtrip_preserves_exact_last_digit_parity_with_cpython()
    -> Result<(), CanonicalJsonError> {
        let input =
            r#"{"a":-0.0009147073522656007,"b":1.0058478004414415e+19,"c":5.889922715291085e-29}"#;
        let parsed: Value =
            serde_json::from_str(input).map_err(|err| CanonicalJsonError::InvalidJson {
                detail: err.to_string(),
            })?;
        assert_eq!(try_canonical_python_json_string(&parsed)?, input);
        assert_eq!(canonical_python_json_string(&parsed), input);
        Ok(())
    }
}
