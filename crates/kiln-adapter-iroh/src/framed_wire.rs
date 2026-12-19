//! Shared bounded length-prefixed QUIC framing and canonical lowercase hex
//! digest helpers for Iroh mesh protocols (`verify_dispatch`, `fleet_state_sync`,
//! `p2p_pool_transport`, and `tree_cache`).

use iroh::endpoint::{RecvStream, SendStream};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Canonical lowercase hex length of a 32-byte BLAKE3 / Ed25519 digest.
pub const BLAKE3_HEX_LEN: usize = 64;
/// Four-byte big-endian length prefix shared by framed QUIC mesh protocols.
pub(crate) const FRAME_LEN_HEADER_BYTES: usize = 4;
/// Initial per-frame allocation ceiling (64 KiB) to prevent eager OOM pre-allocation
/// from spoofed large wire length headers.
pub(crate) const INITIAL_FRAME_ALLOC_CAP_BYTES: usize = 64 * 1024;
/// Incremental read chunk size (8 KiB).
const FRAME_READ_CHUNK_BYTES: usize = 8 * 1024;

/// Returns `true` iff `value` is a canonical lowercase 64-character hex BLAKE3 digest.
#[must_use]
pub fn is_canonical_blake3_hex(value: &str) -> bool {
    value.len() == BLAKE3_HEX_LEN
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Decode a single lowercase ASCII hex nibble (`0-9`, `a-f`).
#[must_use]
pub(crate) fn hex_nibble_lower(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

/// Decode a canonical 64-character lowercase hex string into 32 raw bytes.
#[must_use]
pub(crate) fn decode_hex_32_lower(hex: &str) -> Option<[u8; 32]> {
    if !is_canonical_blake3_hex(hex) {
        return None;
    }
    let mut out = [0u8; 32];
    let bytes = hex.as_bytes();
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi_idx = idx.checked_mul(2)?;
        let lo_idx = hi_idx.checked_add(1)?;
        let hi = hex_nibble_lower(*bytes.get(hi_idx)?)?;
        let lo = hex_nibble_lower(*bytes.get(lo_idx)?)?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

/// Errors returned by shared bounded QUIC framing helpers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum FramedWireError {
    Serialize(String),
    Deserialize(String),
    FrameTooLarge { len: u64, max: u64 },
    Transport(String),
    Protocol(String),
}

/// Read exactly `expected_len` bytes incrementally from `recv`, capping initial
/// `Vec` allocation at [`INITIAL_FRAME_ALLOC_CAP_BYTES`] (64 KiB) to prevent
/// memory exhaustion from unverified length prefixes.
pub(crate) async fn read_exact_incremental(
    recv: &mut RecvStream,
    expected_len: u64,
) -> Result<Vec<u8>, FramedWireError> {
    let expected = usize::try_from(expected_len).map_err(|_| FramedWireError::FrameTooLarge {
        len: expected_len,
        max: u64::from(u32::MAX),
    })?;
    let mut out = Vec::with_capacity(expected.min(INITIAL_FRAME_ALLOC_CAP_BYTES));
    let mut chunk = [0u8; FRAME_READ_CHUNK_BYTES];
    while out.len() < expected {
        let remaining = expected.saturating_sub(out.len());
        let to_read = remaining.min(chunk.len());
        let Some(slice) = chunk.get_mut(..to_read) else {
            return Err(FramedWireError::Protocol(
                "chunk slice calculation failed".to_owned(),
            ));
        };
        let Some(n) = recv
            .read(slice)
            .await
            .map_err(|err| FramedWireError::Transport(err.to_string()))?
        else {
            return Err(FramedWireError::Transport(format!(
                "unexpected EOF after {} of {expected} frame bytes",
                out.len()
            )));
        };
        if n == 0 {
            return Err(FramedWireError::Transport(
                "zero-byte read before frame completion".to_owned(),
            ));
        }
        let Some(filled) = slice.get(..n) else {
            return Err(FramedWireError::Protocol(
                "read length exceeded chunk buffer".to_owned(),
            ));
        };
        out.extend_from_slice(filled);
    }
    Ok(out)
}

/// Read a 4-byte big-endian length prefix and bounded frame body incrementally,
/// returning `Ok(None)` iff the stream closed cleanly before byte 0 of the header.
pub(crate) async fn read_bounded_frame_bytes_optional(
    recv: &mut RecvStream,
    max_frame_bytes: u64,
) -> Result<Option<Vec<u8>>, FramedWireError> {
    let mut header = [0u8; FRAME_LEN_HEADER_BYTES];
    let mut filled = 0usize;
    while filled < FRAME_LEN_HEADER_BYTES {
        let Some(slice) = header.get_mut(filled..) else {
            return Err(FramedWireError::Protocol(
                "internal frame header slice error".to_owned(),
            ));
        };
        match recv.read(slice).await {
            Ok(Some(0)) => {
                return Err(FramedWireError::Transport(
                    "unexpected zero-byte QUIC read in frame header".to_owned(),
                ));
            }
            Ok(Some(n)) => {
                filled = filled.saturating_add(n);
            }
            Ok(None) => {
                if filled == 0 {
                    return Ok(None);
                }
                return Err(FramedWireError::Transport(
                    "unexpected EOF mid frame header".to_owned(),
                ));
            }
            Err(err) => {
                return Err(FramedWireError::Transport(format!(
                    "read frame header failed: {err}"
                )));
            }
        }
    }

    let payload_len = u64::from(u32::from_be_bytes(header));
    if payload_len == 0 || payload_len > max_frame_bytes {
        return Err(FramedWireError::FrameTooLarge {
            len: payload_len,
            max: max_frame_bytes,
        });
    }
    let body = read_exact_incremental(recv, payload_len).await?;
    Ok(Some(body))
}

/// Read a required length-prefixed frame body incrementally with strict bounds.
pub(crate) async fn read_bounded_frame_bytes(
    recv: &mut RecvStream,
    max_frame_bytes: u64,
) -> Result<Vec<u8>, FramedWireError> {
    read_bounded_frame_bytes_optional(recv, max_frame_bytes)
        .await?
        .ok_or_else(|| {
            FramedWireError::Transport("unexpected EOF before frame length header".to_owned())
        })
}

/// Read and deserialize a bounded length-prefixed JSON frame.
pub(crate) async fn read_bounded_json_frame<T: DeserializeOwned>(
    recv: &mut RecvStream,
    max_frame_bytes: u64,
) -> Result<T, FramedWireError> {
    let body = read_bounded_frame_bytes(recv, max_frame_bytes).await?;
    serde_json::from_slice(&body).map_err(|err| FramedWireError::Deserialize(err.to_string()))
}

/// Read and deserialize an optional bounded length-prefixed JSON frame (`Ok(None)` on clean EOF).
pub(crate) async fn read_bounded_json_frame_optional<T: DeserializeOwned>(
    recv: &mut RecvStream,
    max_frame_bytes: u64,
) -> Result<Option<T>, FramedWireError> {
    let Some(body) = read_bounded_frame_bytes_optional(recv, max_frame_bytes).await? else {
        return Ok(None);
    };
    let parsed = serde_json::from_slice(&body)
        .map_err(|err| FramedWireError::Deserialize(err.to_string()))?;
    Ok(Some(parsed))
}

/// Write a 4-byte big-endian length-prefixed byte payload onto `send` after
/// enforcing `max_frame_bytes`.
pub(crate) async fn write_framed_bytes(
    send: &mut SendStream,
    payload: &[u8],
    max_frame_bytes: u64,
) -> Result<(), FramedWireError> {
    let payload_len = u64::try_from(payload.len()).map_err(|_| FramedWireError::FrameTooLarge {
        len: u64::MAX,
        max: max_frame_bytes,
    })?;
    if payload_len > max_frame_bytes {
        return Err(FramedWireError::FrameTooLarge {
            len: payload_len,
            max: max_frame_bytes,
        });
    }
    let len_u32 = u32::try_from(payload_len).map_err(|_| FramedWireError::FrameTooLarge {
        len: payload_len,
        max: max_frame_bytes,
    })?;
    send.write_all(&len_u32.to_be_bytes())
        .await
        .map_err(|err| FramedWireError::Transport(err.to_string()))?;
    if !payload.is_empty() {
        send.write_all(payload)
            .await
            .map_err(|err| FramedWireError::Transport(err.to_string()))?;
    }
    Ok(())
}

/// Serialize `message` as JSON and write it as a bounded length-prefixed frame.
pub(crate) async fn write_framed_json<T: Serialize>(
    send: &mut SendStream,
    message: &T,
    max_frame_bytes: u64,
) -> Result<(), FramedWireError> {
    let payload =
        serde_json::to_vec(message).map_err(|err| FramedWireError::Serialize(err.to_string()))?;
    write_framed_bytes(send, &payload, max_frame_bytes).await
}

/// Reset both halves of a QUIC bidirectional stream during teardown/rejection.
pub(crate) fn reset_bidi_stream(send: &mut SendStream, recv: &mut RecvStream) {
    if let Err(_already_closed) = send.reset(0u32.into()) {}
    if let Err(_already_closed) = recv.stop(0u32.into()) {}
}
