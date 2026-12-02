//! Pure SSE payload formatting and RFC 4648 Base64 encoding for pane byte chunks.

/// Format one `event: chunk` SSE `data` JSON payload (`{"seq":N,"data_b64":"..."}`).
#[must_use]
pub fn format_chunk_sse_data(seq: u64, bytes: &[u8]) -> String {
    serde_json::json!({
        "seq": seq,
        "data_b64": encode_base64(bytes),
    })
    .to_string()
}

/// Format one `event: fallback` SSE `data` JSON payload (`{"reason":"..."}`).
#[must_use]
pub fn format_fallback_sse_data(reason: &str) -> String {
    serde_json::json!({ "reason": reason }).to_string()
}

/// Pure zero-dependency RFC 4648 standard Base64 encoder (zero indexing/panics).
#[must_use]
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3).saturating_mul(4));
    let mut chunks = input.chunks_exact(3);
    for triple in &mut chunks {
        let b0 = triple.first().copied().unwrap_or(0);
        let b1 = triple.get(1).copied().unwrap_or(0);
        let b2 = triple.get(2).copied().unwrap_or(0);
        let indices = [
            usize::from(b0 >> 2),
            usize::from(((b0 & 0x03) << 4) | (b1 >> 4)),
            usize::from(((b1 & 0x0f) << 2) | (b2 >> 6)),
            usize::from(b2 & 0x3f),
        ];
        for idx in indices {
            if let Some(&ch) = TABLE.get(idx) {
                out.push(char::from(ch));
            }
        }
    }
    match chunks.remainder() {
        [b0] => {
            for idx in [usize::from(*b0 >> 2), usize::from((*b0 & 0x03) << 4)] {
                if let Some(&ch) = TABLE.get(idx) {
                    out.push(char::from(ch));
                }
            }
            out.push_str("==");
        }
        [b0, b1] => {
            let indices = [
                usize::from(*b0 >> 2),
                usize::from(((*b0 & 0x03) << 4) | (*b1 >> 4)),
                usize::from((*b1 & 0x0f) << 2),
            ];
            for idx in indices {
                if let Some(&ch) = TABLE.get(idx) {
                    out.push(char::from(ch));
                }
            }
            out.push('=');
        }
        [] | [_, _, _, ..] => {}
    }
    out
}
