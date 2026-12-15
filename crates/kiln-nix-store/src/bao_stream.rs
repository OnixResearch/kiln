//! `bao-tree` verified BLAKE3 chunk streaming and range proofs for Nix NARs.
//!
//! Uses `bao-tree 0.17.0` with 1 KiB BLAKE3 leaf chunks (`BlockSize::ZERO`) so
//! every chunk can be verified incrementally and fail-closed without waiting
//! for a full NAR transfer to complete.

use std::io::{self, Cursor, Read, Write};
use std::ops::Range;

use bao_tree::io::BaoContentItem;
use bao_tree::io::DecodeError;
use bao_tree::io::EncodeError;
use bao_tree::io::outboard::PreOrderMemOutboard;
use bao_tree::io::sync::{DecodeResponseIter, ReadAt, Size, encode_ranges_validated, outboard};
use bao_tree::{BaoTree, BlockSize, ChunkNum, ChunkRanges};
use kiln_types::{ContentId, Diagnostic};

use crate::diagnostic;

/// Canonical `bao-tree` leaf granularity for NAR verification (1 KiB BLAKE3 chunks).
pub const NAR_BAO_BLOCK_SIZE: BlockSize = BlockSize::ZERO;

/// Hard upper bound on a single NAR payload processed by `bao-tree` streaming (16 GiB).
pub const MAX_NAR_BAO_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// Hard upper bound on chunks requested in a single range operation (1 GiB at 1 KiB/chunk).
pub const MAX_NAR_RANGE_CHUNKS: u64 = 1_048_576;

/// Hard upper bound on pre-order outboard size corresponding to [`MAX_NAR_BAO_BYTES`].
pub const MAX_NAR_OUTBOARD_BYTES: u64 =
    ((MAX_NAR_BAO_BYTES / BLAKE3_CHUNK_BYTES) - 1) * HASH_PAIR_BYTES;

const BLAKE3_CHUNK_BYTES: u64 = 1024;
const HASH_PAIR_BYTES: u64 = 64;

/// Verified pre-order `bao-tree` outboard and canonical BLAKE3 root for one NAR payload.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BaoNarOutboard {
    /// Canonical BLAKE3 root digest (identical to `blake3::hash(nar_bytes)`).
    pub root: blake3::Hash,
    /// Canonical Kiln content identity matching `root`.
    pub content_id: ContentId,
    /// Exact byte length of the NAR payload.
    pub nar_size: u64,
    /// Block size used to construct the outboard tree.
    pub block_size: BlockSize,
    /// Pre-order outboard hash pairs without a length prefix.
    pub outboard_bytes: Vec<u8>,
}

impl BaoNarOutboard {
    /// Construct and validate a [`BaoNarOutboard`] from explicit parts.
    pub fn from_parts(
        root: blake3::Hash,
        nar_size: u64,
        block_size: BlockSize,
        outboard_bytes: Vec<u8>,
    ) -> Result<Self, Diagnostic> {
        let content_id = content_id_from_blake3(&root)?;
        let outboard = Self {
            root,
            content_id,
            nar_size,
            block_size,
            outboard_bytes,
        };
        outboard.validate()?;
        Ok(outboard)
    }

    /// Return the [`BaoTree`] geometry for this NAR outboard.
    #[must_use]
    pub fn tree(&self) -> BaoTree {
        BaoTree::new(self.nar_size, self.block_size)
    }

    /// Return the lowercase hexadecimal representation of the BLAKE3 root digest.
    #[must_use]
    pub fn root_hex(&self) -> String {
        self.root.to_hex().to_string()
    }

    /// Validate bounds, block size, identity parity, and exact outboard byte length.
    pub fn validate(&self) -> Result<(), Diagnostic> {
        validate_nar_size(self.nar_size)?;
        if self.block_size != NAR_BAO_BLOCK_SIZE {
            return Err(diagnostic(
                "nix_bao_block_size",
                "nix.bao.block_size",
                "NAR outboard block size must equal NAR_BAO_BLOCK_SIZE",
            ));
        }
        let expected_outboard_bytes = self.tree().outboard_size();
        if expected_outboard_bytes > MAX_NAR_OUTBOARD_BYTES {
            return Err(diagnostic(
                "nix_bao_outboard_bound",
                "nix.bao.outboard",
                "NAR outboard exceeds MAX_NAR_OUTBOARD_BYTES",
            ));
        }
        let actual_outboard_bytes = u64::try_from(self.outboard_bytes.len()).map_err(|_| {
            diagnostic(
                "nix_bao_outboard_bound",
                "nix.bao.outboard",
                "NAR outboard length overflows u64",
            )
        })?;
        if actual_outboard_bytes != expected_outboard_bytes {
            return Err(diagnostic(
                "nix_bao_outboard_size",
                "nix.bao.outboard",
                "NAR outboard length does not match expected BaoTree outboard size",
            ));
        }
        let expected_id = content_id_from_blake3(&self.root)?;
        if self.content_id != expected_id {
            return Err(diagnostic(
                "nix_bao_identity_mismatch",
                "nix.bao.content_id",
                "NAR ContentId does not match BLAKE3 root digest",
            ));
        }
        Ok(())
    }
}

/// Compute a pre-order [`BaoNarOutboard`] and BLAKE3 root digest for an in-memory NAR.
pub fn compute_nar_outboard(nar_bytes: &[u8]) -> Result<BaoNarOutboard, Diagnostic> {
    let nar_size = u64::try_from(nar_bytes.len()).map_err(|_| {
        diagnostic(
            "nix_bao_size_overflow",
            "nix.bao.size",
            "NAR payload length overflows u64",
        )
    })?;
    compute_nar_outboard_from_reader(Cursor::new(nar_bytes), nar_size)
}

/// Compute a pre-order [`BaoNarOutboard`] from a reader of known exact length `nar_size`.
pub fn compute_nar_outboard_from_reader(
    reader: impl Read,
    nar_size: u64,
) -> Result<BaoNarOutboard, Diagnostic> {
    validate_nar_size(nar_size)?;
    let tree = BaoTree::new(nar_size, NAR_BAO_BLOCK_SIZE);
    let expected_outboard_bytes = tree.outboard_size();
    if expected_outboard_bytes > MAX_NAR_OUTBOARD_BYTES {
        return Err(diagnostic(
            "nix_bao_outboard_bound",
            "nix.bao.outboard",
            "NAR outboard exceeds MAX_NAR_OUTBOARD_BYTES",
        ));
    }
    let outboard_len = usize::try_from(expected_outboard_bytes).map_err(|_| {
        diagnostic(
            "nix_bao_outboard_bound",
            "nix.bao.outboard",
            "NAR outboard exceeds platform memory limits",
        )
    })?;
    let mut mem_outboard = PreOrderMemOutboard {
        root: blake3::Hash::from([0u8; 32]),
        tree,
        data: vec![0u8; outboard_len],
    };
    let mut limited = reader.take(nar_size);
    let root = outboard(&mut limited, tree, &mut mem_outboard).map_err(|_| {
        diagnostic(
            "nix_bao_outboard_io",
            "nix.bao.input",
            "failed reading NAR payload during outboard generation",
        )
    })?;
    let mut trailing = [0u8; 1];
    let extra = limited.into_inner().read(&mut trailing).map_err(|_| {
        diagnostic(
            "nix_bao_outboard_io",
            "nix.bao.input",
            "failed verifying EOF after declared NAR byte length",
        )
    })?;
    if extra != 0 {
        return Err(diagnostic(
            "nix_bao_size_mismatch",
            "nix.bao.size",
            "NAR stream contained more bytes than declared nar_size",
        ));
    }
    BaoNarOutboard::from_parts(root, nar_size, NAR_BAO_BLOCK_SIZE, mem_outboard.data)
}

/// Encode an entire verified `bao-tree` NAR stream into `writer`.
pub fn encode_nar_stream(
    nar_data: impl ReadAt + Size,
    outboard: &BaoNarOutboard,
    writer: impl Write,
) -> Result<u64, Diagnostic> {
    outboard.validate()?;
    verify_size(&nar_data, outboard.nar_size, BAO_SIZE_DIAGNOSTICS)?;
    let mem_outboard = PreOrderMemOutboard {
        root: outboard.root,
        tree: outboard.tree(),
        data: outboard.outboard_bytes.as_slice(),
    };
    let mut counter = CountingWriter {
        inner: writer,
        written: 0,
    };
    encode_ranges_validated(nar_data, &mem_outboard, &ChunkRanges::all(), &mut counter)
        .map_err(map_encode_error)?;
    counter.flush().map_err(|_| {
        diagnostic(
            "nix_bao_encode_io",
            "nix.bao.output",
            "failed flushing encoded NAR stream",
        )
    })?;
    Ok(counter.written)
}

/// Encode a verified `bao-tree` chunk range `[start..end)` from `nar_data` into `writer`.
pub fn encode_nar_range(
    nar_data: impl ReadAt + Size,
    outboard: &BaoNarOutboard,
    chunk_range: Range<u64>,
    writer: impl Write,
) -> Result<u64, Diagnostic> {
    outboard.validate()?;
    validate_chunk_range(outboard.nar_size, &chunk_range)?;
    verify_size(&nar_data, outboard.nar_size, BAO_SIZE_DIAGNOSTICS)?;
    let mem_outboard = PreOrderMemOutboard {
        root: outboard.root,
        tree: outboard.tree(),
        data: outboard.outboard_bytes.as_slice(),
    };
    let ranges = ChunkRanges::from(ChunkNum(chunk_range.start)..ChunkNum(chunk_range.end));
    let mut counter = CountingWriter {
        inner: writer,
        written: 0,
    };
    encode_ranges_validated(nar_data, &mem_outboard, &ranges, &mut counter)
        .map_err(map_encode_error)?;
    counter.flush().map_err(|_| {
        diagnostic(
            "nix_bao_encode_io",
            "nix.bao.output",
            "failed flushing encoded NAR chunk range",
        )
    })?;
    Ok(counter.written)
}

/// Stream-verify a full `bao-tree` encoded NAR against `root` and `nar_size`,
/// writing only verified chunks into `output` and failing immediately on the
/// first corrupted parent or leaf chunk.
pub fn verify_nar_stream(
    root: blake3::Hash,
    nar_size: u64,
    encoded: impl Read,
    mut output: impl Write,
) -> Result<u64, Diagnostic> {
    validate_nar_size(nar_size)?;
    let tree = BaoTree::new(nar_size, NAR_BAO_BLOCK_SIZE);
    let ranges = ChunkRanges::all();
    let iter = DecodeResponseIter::new(root, tree, encoded, &ranges);
    let mut written: u64 = 0;
    for item in iter {
        let item = item.map_err(map_decode_error)?;
        if let BaoContentItem::Leaf(leaf) = item {
            if leaf.offset != written {
                return Err(diagnostic(
                    "nix_bao_offset_mismatch",
                    "nix.bao.stream",
                    "decoded NAR chunk offset did not advance contiguously",
                ));
            }
            output.write_all(&leaf.data).map_err(|_| {
                diagnostic(
                    "nix_bao_verify_io",
                    "nix.bao.output",
                    "failed writing verified NAR chunk",
                )
            })?;
            let chunk_len = u64::try_from(leaf.data.len()).map_err(|_| {
                diagnostic(
                    "nix_bao_size_overflow",
                    "nix.bao.stream",
                    "verified NAR chunk length overflows u64",
                )
            })?;
            written = written.checked_add(chunk_len).ok_or_else(|| {
                diagnostic(
                    "nix_bao_size_overflow",
                    "nix.bao.size",
                    "verified NAR byte count overflowed u64",
                )
            })?;
        }
    }
    if written != nar_size {
        return Err(diagnostic(
            "nix_bao_size_mismatch",
            "nix.bao.size",
            "verified NAR stream byte count does not match declared nar_size",
        ));
    }
    output.flush().map_err(|_| {
        diagnostic(
            "nix_bao_verify_io",
            "nix.bao.output",
            "failed flushing verified NAR output",
        )
    })?;
    Ok(written)
}

/// Stream-verify a full `bao-tree` encoded NAR and return the complete verified bytes.
pub fn verify_nar_stream_bytes(
    root: blake3::Hash,
    nar_size: u64,
    encoded: impl Read,
) -> Result<Vec<u8>, Diagnostic> {
    validate_nar_size(nar_size)?;
    let capacity = usize::try_from(nar_size).map_err(|_| {
        diagnostic(
            "nix_bao_size_overflow",
            "nix.bao.size",
            "NAR payload exceeds platform memory limits",
        )
    })?;
    let mut verified = Vec::with_capacity(capacity);
    verify_nar_stream(root, nar_size, encoded, &mut verified)?;
    Ok(verified)
}

/// Stream-verify a `bao-tree` encoded chunk range `[start..end)` into `output`,
/// failing immediately on the first corrupted parent or leaf chunk.
pub fn verify_nar_range_into(
    root: blake3::Hash,
    nar_size: u64,
    chunk_range: Range<u64>,
    encoded: impl Read,
    mut output: impl Write,
) -> Result<u64, Diagnostic> {
    validate_nar_size(nar_size)?;
    validate_chunk_range(nar_size, &chunk_range)?;
    let (start_byte, expected_bytes) = expected_range_byte_span(nar_size, &chunk_range)?;
    let tree = BaoTree::new(nar_size, NAR_BAO_BLOCK_SIZE);
    let ranges = ChunkRanges::from(ChunkNum(chunk_range.start)..ChunkNum(chunk_range.end));
    let iter = DecodeResponseIter::new(root, tree, encoded, &ranges);
    let mut written: u64 = 0;
    for item in iter {
        let item = item.map_err(map_decode_error)?;
        if let BaoContentItem::Leaf(leaf) = item {
            let expected_offset = start_byte.checked_add(written).ok_or_else(|| {
                diagnostic(
                    "nix_bao_size_overflow",
                    "nix.bao.range",
                    "verified NAR range offset overflowed u64",
                )
            })?;
            if leaf.offset != expected_offset {
                return Err(diagnostic(
                    "nix_bao_offset_mismatch",
                    "nix.bao.range",
                    "decoded NAR range chunk offset did not match requested contiguous range",
                ));
            }
            output.write_all(&leaf.data).map_err(|_| {
                diagnostic(
                    "nix_bao_verify_io",
                    "nix.bao.output",
                    "failed writing verified NAR range chunk",
                )
            })?;
            let chunk_len = u64::try_from(leaf.data.len()).map_err(|_| {
                diagnostic(
                    "nix_bao_size_overflow",
                    "nix.bao.range",
                    "verified NAR range chunk length overflows u64",
                )
            })?;
            written = written.checked_add(chunk_len).ok_or_else(|| {
                diagnostic(
                    "nix_bao_size_overflow",
                    "nix.bao.range",
                    "verified NAR range byte count overflowed u64",
                )
            })?;
        }
    }
    if written != expected_bytes {
        return Err(diagnostic(
            "nix_bao_range_size_mismatch",
            "nix.bao.range",
            "verified NAR range byte count does not match requested chunk span",
        ));
    }
    output.flush().map_err(|_| {
        diagnostic(
            "nix_bao_verify_io",
            "nix.bao.output",
            "failed flushing verified NAR range output",
        )
    })?;
    Ok(written)
}

/// Stream-verify a `bao-tree` encoded chunk range `[start..end)` and return the verified slice.
pub fn verify_nar_range(
    root: blake3::Hash,
    nar_size: u64,
    chunk_range: Range<u64>,
    encoded: impl Read,
) -> Result<Vec<u8>, Diagnostic> {
    validate_nar_size(nar_size)?;
    validate_chunk_range(nar_size, &chunk_range)?;
    let (_, expected_bytes) = expected_range_byte_span(nar_size, &chunk_range)?;
    let capacity = usize::try_from(expected_bytes).map_err(|_| {
        diagnostic(
            "nix_bao_size_overflow",
            "nix.bao.range",
            "requested NAR range exceeds platform memory limits",
        )
    })?;
    let mut verified = Vec::with_capacity(capacity);
    verify_nar_range_into(root, nar_size, chunk_range, encoded, &mut verified)?;
    Ok(verified)
}

pub(crate) fn content_id_from_blake3(hash: &blake3::Hash) -> Result<ContentId, Diagnostic> {
    ContentId::from_blake3_hex(hash.to_hex().to_string()).map_err(|_| {
        diagnostic(
            "nix_bao_identity",
            "nix.bao.root",
            "BLAKE3 root digest is not a valid canonical ContentId",
        )
    })
}

pub(crate) fn validate_nar_size(nar_size: u64) -> Result<(), Diagnostic> {
    if nar_size > MAX_NAR_BAO_BYTES {
        return Err(diagnostic(
            "nix_bao_bound",
            "nix.bao.size",
            "NAR payload exceeds MAX_NAR_BAO_BYTES",
        ));
    }
    Ok(())
}

pub(crate) fn validate_chunk_range(
    nar_size: u64,
    chunk_range: &Range<u64>,
) -> Result<(), Diagnostic> {
    if chunk_range.start >= chunk_range.end {
        return Err(diagnostic(
            "nix_bao_range_empty",
            "nix.bao.range",
            "NAR chunk range must be non-empty",
        ));
    }
    let requested_chunks = chunk_range.end.saturating_sub(chunk_range.start);
    if requested_chunks > MAX_NAR_RANGE_CHUNKS {
        return Err(diagnostic(
            "nix_bao_range_bound",
            "nix.bao.range",
            "NAR chunk range exceeds MAX_NAR_RANGE_CHUNKS",
        ));
    }
    let total_chunks = ChunkNum::chunks(nar_size).0;
    if chunk_range.end > total_chunks {
        return Err(diagnostic(
            "nix_bao_range_out_of_bounds",
            "nix.bao.range",
            "NAR chunk range exceeds total NAR chunks",
        ));
    }
    Ok(())
}

fn expected_range_byte_span(
    nar_size: u64,
    chunk_range: &Range<u64>,
) -> Result<(u64, u64), Diagnostic> {
    let start_byte = chunk_range
        .start
        .checked_mul(BLAKE3_CHUNK_BYTES)
        .ok_or_else(|| {
            diagnostic(
                "nix_bao_range_overflow",
                "nix.bao.range",
                "NAR range start byte offset overflowed u64",
            )
        })?;
    let end_byte = chunk_range
        .end
        .saturating_mul(BLAKE3_CHUNK_BYTES)
        .min(nar_size);
    let expected_bytes = end_byte.checked_sub(start_byte).ok_or_else(|| {
        diagnostic(
            "nix_bao_range_out_of_bounds",
            "nix.bao.range",
            "NAR range byte end precedes start",
        )
    })?;
    Ok((start_byte, expected_bytes))
}

#[derive(Clone, Copy)]
pub(crate) struct SizeDiagnostics {
    pub(crate) io_code: &'static str,
    pub(crate) io_field: &'static str,
    pub(crate) io_message: &'static str,
    pub(crate) mismatch_code: &'static str,
    pub(crate) mismatch_field: &'static str,
    pub(crate) mismatch_message: &'static str,
}

const BAO_SIZE_DIAGNOSTICS: SizeDiagnostics = SizeDiagnostics {
    io_code: "nix_bao_input_io",
    io_field: "nix.bao.input",
    io_message: "failed querying NAR input size",
    mismatch_code: "nix_bao_size_mismatch",
    mismatch_field: "nix.bao.size",
    mismatch_message: "NAR input size does not match outboard nar_size",
};

pub(crate) fn verify_size(
    nar_data: &impl Size,
    expected: u64,
    diag: SizeDiagnostics,
) -> Result<(), Diagnostic> {
    let actual = nar_data
        .size()
        .map_err(|_| diagnostic(diag.io_code, diag.io_field, diag.io_message))?;
    if let Some(actual_bytes) = actual
        && actual_bytes != expected
    {
        return Err(diagnostic(
            diag.mismatch_code,
            diag.mismatch_field,
            diag.mismatch_message,
        ));
    }
    Ok(())
}

pub(crate) fn map_encode_error(error: EncodeError) -> Diagnostic {
    match error {
        EncodeError::ParentHashMismatch(_) => diagnostic(
            "nix_bao_corrupt_outboard",
            "nix.bao.outboard",
            "outboard parent hash mismatch during NAR encoding",
        ),
        EncodeError::LeafHashMismatch(_) => diagnostic(
            "nix_bao_corrupt_chunk",
            "nix.bao.chunk",
            "NAR leaf chunk failed BLAKE3 verification during encoding",
        ),
        EncodeError::SizeMismatch => diagnostic(
            "nix_bao_size_mismatch",
            "nix.bao.size",
            "NAR input size did not match outboard tree",
        ),
        EncodeError::ParentWrite(_) | EncodeError::LeafWrite(_) | EncodeError::Io(_) => diagnostic(
            "nix_bao_encode_io",
            "nix.bao.stream",
            "I/O failure while encoding verified NAR stream",
        ),
    }
}

pub(crate) fn map_decode_error(error: DecodeError) -> Diagnostic {
    match error {
        DecodeError::ParentHashMismatch(_) => diagnostic(
            "nix_bao_corrupt_parent",
            "nix.bao.stream",
            "BLAKE3 parent node mismatch detected mid-stream",
        ),
        DecodeError::LeafHashMismatch(_) => diagnostic(
            "nix_bao_corrupt_chunk",
            "nix.bao.stream",
            "BLAKE3 leaf chunk mismatch detected mid-stream",
        ),
        DecodeError::ParentNotFound(_) | DecodeError::LeafNotFound(_) => diagnostic(
            "nix_bao_truncated_stream",
            "nix.bao.stream",
            "encoded NAR stream ended unexpectedly before verification completed",
        ),
        DecodeError::Io(_) => diagnostic(
            "nix_bao_verify_io",
            "nix.bao.stream",
            "I/O failure while verifying NAR stream",
        ),
    }
}

pub(crate) struct CountingWriter<W> {
    pub(crate) inner: W,
    pub(crate) written: u64,
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        let n_u64 = u64::try_from(n).map_err(|_| io::Error::other("write count overflow"))?;
        self.written = self
            .written
            .checked_add(n_u64)
            .ok_or_else(|| io::Error::other("written byte count overflow"))?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nar::write_nar;
    use std::fs;

    struct LimitedReadCounter<'a> {
        bytes: &'a [u8],
        pos: usize,
        fail_if_read_exceeds: usize,
    }

    impl Read for LimitedReadCounter<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let remaining = self.bytes.get(self.pos..).unwrap_or_default();
            if remaining.is_empty() || buf.is_empty() {
                return Ok(0);
            }
            let to_read = remaining.len().min(buf.len());
            let next_pos = self.pos + to_read;
            if next_pos > self.fail_if_read_exceeds {
                return Err(io::Error::other(
                    "decoder read past corrupted chunk instead of failing immediately",
                ));
            }
            let src = remaining.get(..to_read).ok_or_else(|| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "slice bounds mismatch")
            })?;
            let dst = buf.get_mut(..to_read).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "target buffer too small")
            })?;
            dst.copy_from_slice(src);
            self.pos = next_pos;
            Ok(to_read)
        }
    }

    fn build_fixture_nar(payload_bytes: usize) -> Result<Vec<u8>, Diagnostic> {
        let dir = tempfile::tempdir()
            .map_err(|_| diagnostic("test_fixture", "test", "failed creating tempdir"))?;
        let file = dir.path().join("payload.bin");
        let mut content = Vec::with_capacity(payload_bytes);
        for index in 0..payload_bytes {
            let byte = u8::try_from((index.wrapping_mul(31).wrapping_add(7)) % 251)
                .map_err(|_| diagnostic("test_fixture", "test", "byte cast failed"))?;
            content.push(byte);
        }
        fs::write(&file, &content)
            .map_err(|_| diagnostic("test_fixture", "test", "failed writing fixture file"))?;
        let mut nar = Vec::new();
        write_nar(&mut nar, &file, 64 * 1024 * 1024)?;
        Ok(nar)
    }

    fn flip_bit_in_vec(bytes: &mut [u8], offset: usize) -> Result<(), Diagnostic> {
        let slot = bytes
            .get_mut(offset)
            .ok_or_else(|| diagnostic("test_fixture", "test", "flip offset out of range"))?;
        *slot ^= 0x01;
        Ok(())
    }

    // r[verify kiln.n0.bao_irpc.bao_nar]
    #[test]
    fn full_nar_roundtrip_and_blake3_root_parity() -> Result<(), Diagnostic> {
        let nar = build_fixture_nar(10_500)?;
        let expected_hash = blake3::hash(&nar);

        let outboard = compute_nar_outboard(&nar)?;
        assert_eq!(outboard.root, expected_hash);
        assert_eq!(outboard.nar_size, nar.len() as u64);
        assert_eq!(
            outboard.content_id,
            ContentId::from_blake3_hex(expected_hash.to_hex().to_string())?
        );

        let mut encoded = Vec::new();
        let written = encode_nar_stream(nar.as_slice(), &outboard, &mut encoded)?;
        assert!(written >= nar.len() as u64);

        let verified =
            verify_nar_stream_bytes(outboard.root, outboard.nar_size, Cursor::new(&encoded))?;
        assert_eq!(verified, nar);
        Ok(())
    }

    // r[verify kiln.n0.bao_irpc.bao_nar]
    #[test]
    fn empty_nar_roundtrip_parity() -> Result<(), Diagnostic> {
        let empty = b"";
        let expected_hash = blake3::hash(empty);
        let outboard = compute_nar_outboard(empty)?;
        assert_eq!(outboard.root, expected_hash);
        assert!(outboard.outboard_bytes.is_empty());

        let mut encoded = Vec::new();
        let written = encode_nar_stream(empty.as_slice(), &outboard, &mut encoded)?;
        assert_eq!(written, 0);

        let verified = verify_nar_stream_bytes(outboard.root, 0, Cursor::new(&encoded))?;
        assert!(verified.is_empty());
        Ok(())
    }

    // r[verify kiln.n0.bao_irpc.bao_nar]
    #[test]
    fn multi_chunk_range_resume_reassembles_exact_nar() -> Result<(), Diagnostic> {
        let nar = build_fixture_nar(12_000)?;
        let outboard = compute_nar_outboard(&nar)?;
        let total_chunks = ChunkNum::chunks(outboard.nar_size).0;
        assert!(total_chunks >= 12);

        let split_a = 4;
        let split_b = 8;

        let mut enc_a = Vec::new();
        encode_nar_range(nar.as_slice(), &outboard, 0..split_a, &mut enc_a)?;
        let mut enc_b = Vec::new();
        encode_nar_range(nar.as_slice(), &outboard, split_a..split_b, &mut enc_b)?;
        let mut enc_c = Vec::new();
        encode_nar_range(nar.as_slice(), &outboard, split_b..total_chunks, &mut enc_c)?;

        let part_a = verify_nar_range(
            outboard.root,
            outboard.nar_size,
            0..split_a,
            Cursor::new(&enc_a),
        )?;
        let part_b = verify_nar_range(
            outboard.root,
            outboard.nar_size,
            split_a..split_b,
            Cursor::new(&enc_b),
        )?;
        let part_c = verify_nar_range(
            outboard.root,
            outboard.nar_size,
            split_b..total_chunks,
            Cursor::new(&enc_c),
        )?;

        let mut reassembled = Vec::with_capacity(nar.len());
        reassembled.extend_from_slice(&part_a);
        reassembled.extend_from_slice(&part_b);
        reassembled.extend_from_slice(&part_c);
        assert_eq!(reassembled, nar);
        Ok(())
    }

    // r[verify kiln.n0.bao_irpc.bao_nar.corrupt_chunk]
    #[test]
    fn single_bit_corrupted_chunk_rejected_immediately() -> Result<(), Diagnostic> {
        let nar = build_fixture_nar(16_384)?;
        let outboard = compute_nar_outboard(&nar)?;
        let mut encoded = Vec::new();
        encode_nar_stream(nar.as_slice(), &outboard, &mut encoded)?;

        // Flip 1 bit inside chunk 1 (right after the pre-order parent hashes and chunk 0).
        let corrupt_offset = encoded.len() / 4;
        flip_bit_in_vec(&mut encoded, corrupt_offset)?;

        // Ensure decoder fails strictly before reading the tail of the stream,
        // and never writes unverified bytes after the corruption point.
        let mut reader = LimitedReadCounter {
            bytes: &encoded,
            pos: 0,
            fail_if_read_exceeds: encoded.len().saturating_sub(2048),
        };
        let mut sink = Vec::new();
        let err = match verify_nar_stream(outboard.root, outboard.nar_size, &mut reader, &mut sink)
        {
            Ok(_) => {
                return Err(diagnostic(
                    "test_expected_error",
                    "test",
                    "corrupted stream should have been rejected",
                ));
            }
            Err(err) => err,
        };
        assert!(
            err.code == "nix_bao_corrupt_chunk" || err.code == "nix_bao_corrupt_parent",
            "unexpected diagnostic code: {}",
            err.code
        );
        assert!(
            reader.pos < encoded.len().saturating_sub(2048),
            "decoder should have stopped early at pos={} of {}",
            reader.pos,
            encoded.len()
        );
        assert!(
            sink.len() < nar.len(),
            "sink must not receive full unverified payload"
        );
        Ok(())
    }

    // r[verify kiln.n0.bao_irpc.bao_nar.corrupt_chunk]
    #[test]
    fn single_bit_corrupted_leaf_in_range_rejected_immediately() -> Result<(), Diagnostic> {
        let nar = build_fixture_nar(10_000)?;
        let outboard = compute_nar_outboard(&nar)?;
        let mut encoded = Vec::new();
        encode_nar_range(nar.as_slice(), &outboard, 0..4, &mut encoded)?;

        // Flip the very last byte of chunk 1 (which precedes chunks 2 and 3).
        let leaf1_offset = encoded.len().saturating_sub(2049);
        flip_bit_in_vec(&mut encoded, leaf1_offset)?;

        let mut reader = LimitedReadCounter {
            bytes: &encoded,
            pos: 0,
            fail_if_read_exceeds: encoded.len().saturating_sub(1024),
        };
        let mut sink = Vec::new();
        let err = match verify_nar_range_into(
            outboard.root,
            outboard.nar_size,
            0..4,
            &mut reader,
            &mut sink,
        ) {
            Ok(_) => {
                return Err(diagnostic(
                    "test_expected_error",
                    "test",
                    "corrupted range should have been rejected",
                ));
            }
            Err(err) => err,
        };
        assert!(
            err.code == "nix_bao_corrupt_chunk" || err.code == "nix_bao_corrupt_parent",
            "unexpected diagnostic code: {}",
            err.code
        );
        assert!(sink.len() <= 2048);
        Ok(())
    }

    // r[verify kiln.n0.bao_irpc.bao_nar]
    #[test]
    fn truncated_outboard_rejected_fail_closed() -> Result<(), Diagnostic> {
        let nar = build_fixture_nar(4_096)?;
        let mut outboard = compute_nar_outboard(&nar)?;
        assert!(!outboard.outboard_bytes.is_empty());
        outboard.outboard_bytes.pop();

        assert!(outboard.validate().is_err());
        let err = match encode_nar_stream(nar.as_slice(), &outboard, Vec::new()) {
            Ok(_) => {
                return Err(diagnostic(
                    "test_expected_error",
                    "test",
                    "truncated outboard should have been rejected",
                ));
            }
            Err(err) => err,
        };
        assert_eq!(err.code, "nix_bao_outboard_size");
        Ok(())
    }

    // r[verify kiln.n0.bao_irpc.bao_nar]
    #[test]
    fn oversized_nar_exceeding_max_bound_rejected_fail_closed() -> Result<(), Diagnostic> {
        let oversized = MAX_NAR_BAO_BYTES + 1;
        let err = match compute_nar_outboard_from_reader(io::repeat(0u8), oversized) {
            Ok(_) => {
                return Err(diagnostic(
                    "test_expected_error",
                    "test",
                    "oversized NAR should have been rejected",
                ));
            }
            Err(err) => err,
        };
        assert_eq!(err.code, "nix_bao_bound");

        let verify_err =
            match verify_nar_stream(blake3::hash(b""), oversized, io::empty(), io::sink()) {
                Ok(_) => {
                    return Err(diagnostic(
                        "test_expected_error",
                        "test",
                        "oversized verify_nar_stream should have been rejected",
                    ));
                }
                Err(err) => err,
            };
        assert_eq!(verify_err.code, "nix_bao_bound");
        Ok(())
    }

    // r[verify kiln.n0.bao_irpc.bao_nar]
    #[test]
    fn out_of_range_and_empty_chunk_requests_rejected() -> Result<(), Diagnostic> {
        let nar = build_fixture_nar(4_096)?;
        let outboard = compute_nar_outboard(&nar)?;
        let total_chunks = ChunkNum::chunks(outboard.nar_size).0;

        // Out-of-range end chunk
        let encode_oob =
            encode_nar_range(nar.as_slice(), &outboard, 0..(total_chunks + 1), Vec::new());
        assert!(encode_oob.is_err());

        let verify_oob = verify_nar_range(
            outboard.root,
            outboard.nar_size,
            total_chunks..(total_chunks + 1),
            io::empty(),
        );
        assert!(verify_oob.is_err());

        // Empty / inverted range
        let encode_empty = encode_nar_range(nar.as_slice(), &outboard, 2..2, Vec::new());
        assert!(encode_empty.is_err());

        // Exceeds MAX_NAR_RANGE_CHUNKS
        let encode_huge = encode_nar_range(
            nar.as_slice(),
            &outboard,
            0..(MAX_NAR_RANGE_CHUNKS + 1),
            Vec::new(),
        );
        assert!(encode_huge.is_err());
        Ok(())
    }
}
