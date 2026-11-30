//! Opt-in `iroh-blobs 0.105` NAR transfer pilot (`iroh-blobs-pilot`).
//!
//! Bridges `bao-tree` verified NAR outboards with `iroh_blobs::Hash`,
//! `BlobFormat`, `HashSeq`, and `GetRequest` descriptors without enabling
//! `iroh-blobs/fs-store` (`redb 4.x`).

use std::io::{Cursor, Read, Write};
use std::ops::Range;

use bao_tree::io::BaoContentItem;
use bao_tree::io::outboard::PreOrderMemOutboard;
use bao_tree::io::sync::{DecodeResponseIter, ReadAt, Size, encode_ranges_validated, outboard};
use bao_tree::{BaoTree, BlockSize, ChunkNum, ChunkRanges};
use iroh::EndpointAddr;
use iroh_blobs::hashseq::HashSeq;
use iroh_blobs::protocol::{ChunkRangesExt, GetRequest};
use iroh_blobs::store::IROH_BLOCK_SIZE;
use iroh_blobs::ticket::BlobTicket;
use iroh_blobs::{BlobFormat, Hash, HashAndFormat};
use kiln_core::types::{ContentId, Diagnostic, validate_bounded_line};

use crate::bao_stream::{
    BaoNarOutboard, CountingWriter, MAX_NAR_BAO_BYTES, content_id_from_blake3, map_decode_error,
    map_encode_error, validate_chunk_range, validate_nar_size,
};
use crate::cache::{MAX_CACHE_PRODUCTS, MAX_CACHE_TEXT_BYTES};
use crate::diagnostic;

/// Hard upper bound on a single NAR handled by the `iroh-blobs` pilot (16 GiB).
pub const MAX_PILOT_NAR_BYTES: u64 = MAX_NAR_BAO_BYTES;

/// Hard upper bound on NAR blobs in one `HashSeq` closure bundle.
pub const MAX_PILOT_CLOSURE_BLOBS: usize = MAX_CACHE_PRODUCTS;

/// Block size used by `iroh-blobs` on the wire (16 KiB chunk groups).
pub const PILOT_BLOCK_SIZE: BlockSize = IROH_BLOCK_SIZE;

const BLAKE3_CHUNK_BYTES: u64 = 1024;

/// Verified export descriptor binding a Nix store path to an `iroh_blobs::Hash`
/// and pre-order `bao-tree` outboard.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IrohNarExportDescriptor {
    pub store_path: String,
    pub blob_hash: Hash,
    pub content_id: ContentId,
    pub format: BlobFormat,
    pub nar_size: u64,
    pub block_size: BlockSize,
    pub outboard_bytes: Vec<u8>,
}

impl IrohNarExportDescriptor {
    /// Return the `(Hash, BlobFormat)` pair for this NAR blob.
    #[must_use]
    pub fn hash_and_format(&self) -> HashAndFormat {
        HashAndFormat {
            hash: self.blob_hash,
            format: self.format,
        }
    }

    /// Build a full-blob `iroh-blobs` `GetRequest` for this NAR.
    #[must_use]
    pub fn to_get_request(&self) -> GetRequest {
        GetRequest::blob(self.blob_hash)
    }

    /// Build a chunk-range `iroh-blobs` `GetRequest` for resumable NAR transfer.
    pub fn to_range_get_request(&self, chunk_range: Range<u64>) -> Result<GetRequest, Diagnostic> {
        validate_chunk_range(self.nar_size, &chunk_range)?;
        let ranges = ChunkRanges::chunks(chunk_range.start..chunk_range.end);
        Ok(GetRequest::builder().root(ranges).build(self.blob_hash))
    }

    /// Build a `BlobTicket` targeting `addr` for this NAR blob.
    #[must_use]
    pub fn to_ticket(&self, addr: EndpointAddr) -> BlobTicket {
        BlobTicket::new(addr, self.blob_hash, self.format)
    }

    /// Validate bounds, store path, block size, identity parity, and outboard length.
    pub fn validate(&self) -> Result<(), Diagnostic> {
        validate_store_path(&self.store_path)?;
        validate_nar_size(self.nar_size)?;
        if self.format != BlobFormat::Raw {
            return Err(diagnostic(
                "nix_blobs_pilot_format",
                "nix.blobs_pilot.format",
                "NAR export descriptor must use BlobFormat::Raw",
            ));
        }
        if self.block_size != PILOT_BLOCK_SIZE {
            return Err(diagnostic(
                "nix_blobs_pilot_block_size",
                "nix.blobs_pilot.block_size",
                "NAR export descriptor block size must match PILOT_BLOCK_SIZE",
            ));
        }
        let tree = BaoTree::new(self.nar_size, self.block_size);
        let actual_len = u64::try_from(self.outboard_bytes.len()).map_err(|_| {
            diagnostic(
                "nix_blobs_pilot_outboard",
                "nix.blobs_pilot.outboard",
                "outboard length overflows u64",
            )
        })?;
        if actual_len != tree.outboard_size() {
            return Err(diagnostic(
                "nix_blobs_pilot_outboard_size",
                "nix.blobs_pilot.outboard",
                "pilot outboard length does not match BaoTree outboard size",
            ));
        }
        let expected_id = content_id_from_blake3(&blake3::Hash::from(self.blob_hash))?;
        if self.content_id != expected_id {
            return Err(diagnostic(
                "nix_blobs_pilot_identity",
                "nix.blobs_pilot.content_id",
                "pilot ContentId does not match iroh_blobs::Hash",
            ));
        }
        Ok(())
    }
}

/// Verified import expectation binding an incoming `iroh-blobs` stream to an
/// exact BLAKE3 root hash, `ContentId`, and NAR byte size.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IrohNarImportDescriptor {
    pub store_path: String,
    pub expected_hash: Hash,
    pub expected_content_id: ContentId,
    pub expected_nar_size: u64,
    pub format: BlobFormat,
}

impl IrohNarImportDescriptor {
    /// Construct and validate an import expectation for one raw NAR blob.
    pub fn new(
        store_path: impl Into<String>,
        expected_hash: Hash,
        expected_nar_size: u64,
    ) -> Result<Self, Diagnostic> {
        let expected_content_id = content_id_from_blake3(&blake3::Hash::from(expected_hash))?;
        let descriptor = Self {
            store_path: store_path.into(),
            expected_hash,
            expected_content_id,
            expected_nar_size,
            format: BlobFormat::Raw,
        };
        descriptor.validate()?;
        Ok(descriptor)
    }

    /// Derive an import expectation from an export descriptor.
    pub fn from_export(export: &IrohNarExportDescriptor) -> Result<Self, Diagnostic> {
        export.validate()?;
        Self::new(
            export.store_path.clone(),
            export.blob_hash,
            export.nar_size,
        )
    }

    /// Validate store path, size bound, format, and `ContentId` parity.
    pub fn validate(&self) -> Result<(), Diagnostic> {
        validate_store_path(&self.store_path)?;
        validate_nar_size(self.expected_nar_size)?;
        if self.format != BlobFormat::Raw {
            return Err(diagnostic(
                "nix_blobs_pilot_format",
                "nix.blobs_pilot.format",
                "NAR import descriptor requires BlobFormat::Raw",
            ));
        }
        let expected_id = content_id_from_blake3(&blake3::Hash::from(self.expected_hash))?;
        if self.expected_content_id != expected_id {
            return Err(diagnostic(
                "nix_blobs_pilot_identity",
                "nix.blobs_pilot.content_id",
                "import ContentId does not match expected iroh_blobs::Hash",
            ));
        }
        Ok(())
    }
}

/// Bounded `iroh_blobs::HashSeq` closure descriptor over multiple Nix NAR exports.
#[derive(Clone, Debug)]
pub struct IrohNarClosureBundle {
    pub seq_hash: Hash,
    pub content_id: ContentId,
    pub hash_seq: HashSeq,
    pub entries: Vec<IrohNarExportDescriptor>,
}

impl PartialEq for IrohNarClosureBundle {
    fn eq(&self, other: &Self) -> bool {
        self.seq_hash == other.seq_hash
            && self.content_id == other.content_id
            && self.entries == other.entries
            && self.hash_seq.clone().into_inner() == other.hash_seq.clone().into_inner()
    }
}

impl Eq for IrohNarClosureBundle {}

/// Thin, bounded adapter bridging `kiln-nix-store` NAR streaming with
/// `iroh-blobs` descriptors without requiring `fs-store` (`redb 4.x`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IrohBlobsNarPilot {
    max_nar_bytes: u64,
    max_closure_blobs: usize,
}

impl Default for IrohBlobsNarPilot {
    fn default() -> Self {
        Self {
            max_nar_bytes: MAX_PILOT_NAR_BYTES,
            max_closure_blobs: MAX_PILOT_CLOSURE_BLOBS,
        }
    }
}

impl IrohBlobsNarPilot {
    /// Construct a bounded `IrohBlobsNarPilot` adapter.
    pub fn new(max_nar_bytes: u64, max_closure_blobs: usize) -> Result<Self, Diagnostic> {
        if max_nar_bytes == 0 || max_nar_bytes > MAX_PILOT_NAR_BYTES {
            return Err(diagnostic(
                "nix_blobs_pilot_bound",
                "nix.blobs_pilot.max_nar_bytes",
                "max_nar_bytes must be within 1..=MAX_PILOT_NAR_BYTES",
            ));
        }
        if max_closure_blobs == 0 || max_closure_blobs > MAX_PILOT_CLOSURE_BLOBS {
            return Err(diagnostic(
                "nix_blobs_pilot_bound",
                "nix.blobs_pilot.max_closure_blobs",
                "max_closure_blobs must be within 1..=MAX_PILOT_CLOSURE_BLOBS",
            ));
        }
        Ok(Self {
            max_nar_bytes,
            max_closure_blobs,
        })
    }

    /// Return the configured per-NAR byte bound.
    #[must_use]
    pub const fn max_nar_bytes(&self) -> u64 {
        self.max_nar_bytes
    }

    /// Return the configured closure blob count bound.
    #[must_use]
    pub const fn max_closure_blobs(&self) -> usize {
        self.max_closure_blobs
    }

    /// Build a verified [`IrohNarExportDescriptor`] from an in-memory NAR payload.
    pub fn prepare_export(
        &self,
        store_path: &str,
        nar_bytes: &[u8],
    ) -> Result<IrohNarExportDescriptor, Diagnostic> {
        validate_store_path(store_path)?;
        let nar_size = u64::try_from(nar_bytes.len()).map_err(|_| {
            diagnostic(
                "nix_blobs_pilot_bound",
                "nix.blobs_pilot.size",
                "NAR length overflows u64",
            )
        })?;
        if nar_size > self.max_nar_bytes {
            return Err(diagnostic(
                "nix_blobs_pilot_bound",
                "nix.blobs_pilot.size",
                "NAR exceeds IrohBlobsNarPilot max_nar_bytes",
            ));
        }
        let tree = BaoTree::new(nar_size, PILOT_BLOCK_SIZE);
        let outboard_len = usize::try_from(tree.outboard_size()).map_err(|_| {
            diagnostic(
                "nix_blobs_pilot_bound",
                "nix.blobs_pilot.outboard",
                "pilot outboard exceeds platform memory limits",
            )
        })?;
        let mut mem_outboard = PreOrderMemOutboard {
            root: blake3::Hash::from([0u8; 32]),
            tree,
            data: vec![0u8; outboard_len],
        };
        let root = outboard(Cursor::new(nar_bytes), tree, &mut mem_outboard).map_err(|_| {
            diagnostic(
                "nix_blobs_pilot_io",
                "nix.blobs_pilot.input",
                "failed building iroh-blobs outboard from NAR",
            )
        })?;
        let blob_hash = Hash::from(root);
        let expected_hash = Hash::new(nar_bytes);
        if blob_hash != expected_hash {
            return Err(diagnostic(
                "nix_blobs_pilot_hash_mismatch",
                "nix.blobs_pilot.hash",
                "outboard root hash disagreed with iroh_blobs::Hash::new",
            ));
        }
        let content_id = content_id_from_blake3(&root)?;
        let descriptor = IrohNarExportDescriptor {
            store_path: store_path.to_owned(),
            blob_hash,
            content_id,
            format: BlobFormat::Raw,
            nar_size,
            block_size: PILOT_BLOCK_SIZE,
            outboard_bytes: mem_outboard.data,
        };
        descriptor.validate()?;
        Ok(descriptor)
    }

    /// Bridge a [`BaoNarOutboard`] into an [`IrohNarExportDescriptor`] while
    /// enforcing exact BLAKE3 root digest and `ContentId` parity.
    pub fn from_bao_outboard(
        &self,
        store_path: &str,
        bao_outboard: &BaoNarOutboard,
        nar_bytes: &[u8],
    ) -> Result<IrohNarExportDescriptor, Diagnostic> {
        bao_outboard.validate()?;
        let descriptor = self.prepare_export(store_path, nar_bytes)?;
        if blake3::Hash::from(descriptor.blob_hash) != bao_outboard.root
            || descriptor.content_id != bao_outboard.content_id
            || descriptor.nar_size != bao_outboard.nar_size
        {
            return Err(diagnostic(
                "nix_blobs_pilot_parity_mismatch",
                "nix.blobs_pilot.outboard",
                "BaoNarOutboard root or size does not match iroh-blobs descriptor",
            ));
        }
        Ok(descriptor)
    }

    /// Encode a verified `iroh-blobs`-compatible `bao-tree` stream for the full NAR.
    pub fn export_verified_stream(
        &self,
        descriptor: &IrohNarExportDescriptor,
        nar_data: impl ReadAt + Size,
        writer: impl Write,
    ) -> Result<u64, Diagnostic> {
        self.check_descriptor_bounds(descriptor.nar_size)?;
        descriptor.validate()?;
        verify_input_size(&nar_data, descriptor.nar_size)?;
        let tree = BaoTree::new(descriptor.nar_size, descriptor.block_size);
        let mem_outboard = PreOrderMemOutboard {
            root: blake3::Hash::from(descriptor.blob_hash),
            tree,
            data: descriptor.outboard_bytes.as_slice(),
        };
        let mut counter = CountingWriter {
            inner: writer,
            written: 0,
        };
        encode_ranges_validated(nar_data, &mem_outboard, &ChunkRanges::all(), &mut counter)
            .map_err(map_encode_error)?;
        counter.flush().map_err(|_| {
            diagnostic(
                "nix_blobs_pilot_io",
                "nix.blobs_pilot.output",
                "failed flushing pilot NAR export stream",
            )
        })?;
        Ok(counter.written)
    }

    /// Encode a verified chunk range `[start..end)` using the pilot descriptor.
    pub fn export_verified_range(
        &self,
        descriptor: &IrohNarExportDescriptor,
        nar_data: impl ReadAt + Size,
        chunk_range: Range<u64>,
        writer: impl Write,
    ) -> Result<u64, Diagnostic> {
        self.check_descriptor_bounds(descriptor.nar_size)?;
        descriptor.validate()?;
        validate_chunk_range(descriptor.nar_size, &chunk_range)?;
        verify_input_size(&nar_data, descriptor.nar_size)?;
        let tree = BaoTree::new(descriptor.nar_size, descriptor.block_size);
        let mem_outboard = PreOrderMemOutboard {
            root: blake3::Hash::from(descriptor.blob_hash),
            tree,
            data: descriptor.outboard_bytes.as_slice(),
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
                "nix_blobs_pilot_io",
                "nix.blobs_pilot.output",
                "failed flushing pilot NAR range export",
            )
        })?;
        Ok(counter.written)
    }

    /// Fail-closed streaming verification of an incoming `iroh-blobs` NAR stream.
    pub fn verify_import(
        &self,
        descriptor: &IrohNarImportDescriptor,
        encoded: impl Read,
        mut output: impl Write,
    ) -> Result<u64, Diagnostic> {
        descriptor.validate()?;
        self.check_descriptor_bounds(descriptor.expected_nar_size)?;
        let tree = BaoTree::new(descriptor.expected_nar_size, PILOT_BLOCK_SIZE);
        let root = blake3::Hash::from(descriptor.expected_hash);
        let ranges = ChunkRanges::all();
        let iter = DecodeResponseIter::new(root, tree, encoded, &ranges);
        let mut written: u64 = 0;
        for item in iter {
            let item = item.map_err(map_decode_error)?;
            if let BaoContentItem::Leaf(leaf) = item {
                if leaf.offset != written {
                    return Err(diagnostic(
                        "nix_blobs_pilot_offset",
                        "nix.blobs_pilot.stream",
                        "pilot NAR import leaf offset did not advance contiguously",
                    ));
                }
                output.write_all(&leaf.data).map_err(|_| {
                    diagnostic(
                        "nix_blobs_pilot_io",
                        "nix.blobs_pilot.output",
                        "failed writing verified pilot NAR bytes",
                    )
                })?;
                let chunk_len = u64::try_from(leaf.data.len()).map_err(|_| {
                    diagnostic(
                        "nix_blobs_pilot_bound",
                        "nix.blobs_pilot.stream",
                        "pilot NAR chunk length overflows u64",
                    )
                })?;
                written = written.checked_add(chunk_len).ok_or_else(|| {
                    diagnostic(
                        "nix_blobs_pilot_bound",
                        "nix.blobs_pilot.size",
                        "pilot NAR verified byte count overflowed u64",
                    )
                })?;
            }
        }
        if written != descriptor.expected_nar_size {
            return Err(diagnostic(
                "nix_blobs_pilot_size_mismatch",
                "nix.blobs_pilot.size",
                "verified pilot NAR byte count does not match expected_nar_size",
            ));
        }
        output.flush().map_err(|_| {
            diagnostic(
                "nix_blobs_pilot_io",
                "nix.blobs_pilot.output",
                "failed flushing verified pilot NAR output",
            )
        })?;
        Ok(written)
    }

    /// Fail-closed verification of a chunk range `[start..end)` from an `iroh-blobs` stream.
    pub fn verify_import_range(
        &self,
        descriptor: &IrohNarImportDescriptor,
        chunk_range: Range<u64>,
        encoded: impl Read,
    ) -> Result<Vec<u8>, Diagnostic> {
        descriptor.validate()?;
        self.check_descriptor_bounds(descriptor.expected_nar_size)?;
        validate_chunk_range(descriptor.expected_nar_size, &chunk_range)?;
        let start_byte = chunk_range
            .start
            .checked_mul(BLAKE3_CHUNK_BYTES)
            .ok_or_else(|| {
                diagnostic(
                    "nix_blobs_pilot_bound",
                    "nix.blobs_pilot.range",
                    "range start offset overflowed u64",
                )
            })?;
        let end_byte = chunk_range
            .end
            .saturating_mul(BLAKE3_CHUNK_BYTES)
            .min(descriptor.expected_nar_size);
        let expected_bytes = end_byte.checked_sub(start_byte).ok_or_else(|| {
            diagnostic(
                "nix_blobs_pilot_range",
                "nix.blobs_pilot.range",
                "range end precedes start",
            )
        })?;
        let capacity = usize::try_from(expected_bytes).map_err(|_| {
            diagnostic(
                "nix_blobs_pilot_bound",
                "nix.blobs_pilot.range",
                "range exceeds platform memory limits",
            )
        })?;
        let tree = BaoTree::new(descriptor.expected_nar_size, PILOT_BLOCK_SIZE);
        let root = blake3::Hash::from(descriptor.expected_hash);
        let ranges = ChunkRanges::from(ChunkNum(chunk_range.start)..ChunkNum(chunk_range.end));
        let iter = DecodeResponseIter::new(root, tree, encoded, &ranges);
        let mut verified = Vec::with_capacity(capacity);
        for item in iter {
            let item = item.map_err(map_decode_error)?;
            if let BaoContentItem::Leaf(leaf) = item {
                let expected_offset = start_byte
                    .checked_add(u64::try_from(verified.len()).unwrap_or(u64::MAX))
                    .ok_or_else(|| {
                        diagnostic(
                            "nix_blobs_pilot_bound",
                            "nix.blobs_pilot.range",
                            "verified range offset overflowed u64",
                        )
                    })?;
                if leaf.offset != expected_offset {
                    return Err(diagnostic(
                        "nix_blobs_pilot_offset",
                        "nix.blobs_pilot.range",
                        "pilot range chunk offset did not match contiguous expectation",
                    ));
                }
                verified.extend_from_slice(&leaf.data);
            }
        }
        if verified.len() as u64 != expected_bytes {
            return Err(diagnostic(
                "nix_blobs_pilot_range_size",
                "nix.blobs_pilot.range",
                "pilot range verified byte count did not match requested chunk span",
            ));
        }
        Ok(verified)
    }

    /// Assemble a bounded `iroh_blobs::HashSeq` closure bundle from NAR descriptors.
    pub fn build_closure_bundle(
        &self,
        entries: Vec<IrohNarExportDescriptor>,
    ) -> Result<IrohNarClosureBundle, Diagnostic> {
        if entries.is_empty() || entries.len() > self.max_closure_blobs {
            return Err(diagnostic(
                "nix_blobs_pilot_closure_bound",
                "nix.blobs_pilot.closure",
                "closure bundle must contain 1..=max_closure_blobs NAR descriptors",
            ));
        }
        for entry in &entries {
            self.check_descriptor_bounds(entry.nar_size)?;
            entry.validate()?;
        }
        let hash_seq: HashSeq = entries.iter().map(|entry| entry.blob_hash).collect();
        let seq_hash = Hash::new(hash_seq.clone().into_inner());
        let content_id = content_id_from_blake3(&blake3::Hash::from(seq_hash))?;
        let bundle = IrohNarClosureBundle {
            seq_hash,
            content_id,
            hash_seq,
            entries,
        };
        self.verify_closure_bundle(&bundle)?;
        Ok(bundle)
    }

    /// Verify bounds, hash sequence membership, and root digest of a closure bundle.
    pub fn verify_closure_bundle(&self, bundle: &IrohNarClosureBundle) -> Result<(), Diagnostic> {
        if bundle.entries.is_empty() || bundle.entries.len() > self.max_closure_blobs {
            return Err(diagnostic(
                "nix_blobs_pilot_closure_bound",
                "nix.blobs_pilot.closure",
                "closure bundle count is outside bounded limits",
            ));
        }
        if bundle.hash_seq.len() != bundle.entries.len() {
            return Err(diagnostic(
                "nix_blobs_pilot_closure_mismatch",
                "nix.blobs_pilot.closure",
                "HashSeq length does not match NAR entry count",
            ));
        }
        for (seq_hash, entry) in bundle.hash_seq.iter().zip(bundle.entries.iter()) {
            self.check_descriptor_bounds(entry.nar_size)?;
            entry.validate()?;
            if seq_hash != entry.blob_hash {
                return Err(diagnostic(
                    "nix_blobs_pilot_closure_mismatch",
                    "nix.blobs_pilot.closure",
                    "HashSeq entry does not match NAR export blob_hash",
                ));
            }
        }
        let recomputed = Hash::new(bundle.hash_seq.clone().into_inner());
        if recomputed != bundle.seq_hash {
            return Err(diagnostic(
                "nix_blobs_pilot_closure_hash",
                "nix.blobs_pilot.seq_hash",
                "closure HashSeq digest does not match seq_hash",
            ));
        }
        let expected_id = content_id_from_blake3(&blake3::Hash::from(bundle.seq_hash))?;
        if bundle.content_id != expected_id {
            return Err(diagnostic(
                "nix_blobs_pilot_identity",
                "nix.blobs_pilot.content_id",
                "closure ContentId does not match seq_hash",
            ));
        }
        Ok(())
    }

    fn check_descriptor_bounds(&self, nar_size: u64) -> Result<(), Diagnostic> {
        if nar_size > self.max_nar_bytes {
            return Err(diagnostic(
                "nix_blobs_pilot_bound",
                "nix.blobs_pilot.size",
                "NAR exceeds IrohBlobsNarPilot max_nar_bytes",
            ));
        }
        Ok(())
    }
}

fn validate_store_path(store_path: &str) -> Result<(), Diagnostic> {
    validate_bounded_line(store_path, MAX_CACHE_TEXT_BYTES, "nix.blobs_pilot.store_path")?;
    if !store_path.starts_with('/') {
        return Err(diagnostic(
            "nix_blobs_pilot_store_path",
            "nix.blobs_pilot.store_path",
            "store path must be an absolute path",
        ));
    }
    Ok(())
}

fn verify_input_size(nar_data: &impl Size, expected: u64) -> Result<(), Diagnostic> {
    let actual = nar_data.size().map_err(|_| {
        diagnostic(
            "nix_blobs_pilot_io",
            "nix.blobs_pilot.input",
            "failed querying pilot NAR input size",
        )
    })?;
    if let Some(actual_bytes) = actual
        && actual_bytes != expected
    {
        return Err(diagnostic(
            "nix_blobs_pilot_size_mismatch",
            "nix.blobs_pilot.size",
            "NAR input size does not match export descriptor nar_size",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bao_stream::compute_nar_outboard;
    use crate::nar::write_nar;
    use iroh::{PublicKey, SecretKey};
    use std::fs;
    use std::str::FromStr;

    fn build_nar_fixture(payload_len: usize, seed: u8) -> Result<Vec<u8>, Diagnostic> {
        let dir = tempfile::tempdir()
            .map_err(|_| diagnostic("test_fixture", "test", "failed creating tempdir"))?;
        let file = dir.path().join("artifact");
        let mut data = Vec::with_capacity(payload_len);
        for index in 0..payload_len {
            let byte = u8::try_from((index.wrapping_mul(17) + usize::from(seed)) % 253)
                .map_err(|_| diagnostic("test_fixture", "test", "byte cast failed"))?;
            data.push(byte);
        }
        fs::write(&file, &data)
            .map_err(|_| diagnostic("test_fixture", "test", "failed writing fixture file"))?;
        let mut nar = Vec::new();
        write_nar(&mut nar, &file, 64 * 1024 * 1024)?;
        Ok(nar)
    }

    fn flip_byte(bytes: &mut [u8], offset: usize) -> Result<(), Diagnostic> {
        let slot = bytes
            .get_mut(offset)
            .ok_or_else(|| diagnostic("test_fixture", "test", "flip offset out of range"))?;
        *slot ^= 0x01;
        Ok(())
    }

    // r[verify kiln.n0.bao_irpc.blobs_pilot]
    #[test]
    fn pilot_export_import_roundtrip_and_bao_parity() -> Result<(), Diagnostic> {
        let nar = build_nar_fixture(40_000, 3)?;
        let bao_outboard = compute_nar_outboard(&nar)?;
        let pilot = IrohBlobsNarPilot::default();

        let store_path = format!("/nix/store/{}-pilot-pkg", "a".repeat(32));
        let export = pilot.from_bao_outboard(&store_path, &bao_outboard, &nar)?;
        assert_eq!(export.blob_hash, Hash::new(&nar));
        assert_eq!(export.content_id, bao_outboard.content_id);
        assert_eq!(export.format, BlobFormat::Raw);

        // Verify GetRequest & BlobTicket construction.
        let req = export.to_get_request();
        assert_eq!(req.hash, export.blob_hash);
        let range_req = export.to_range_get_request(0..4)?;
        assert_eq!(range_req.hash, export.blob_hash);

        let peer: PublicKey = SecretKey::generate().public();
        let ticket = export.to_ticket(EndpointAddr::new(peer));
        let roundtrip = BlobTicket::from_str(&ticket.to_string()).map_err(|_| {
            diagnostic("test_ticket", "test", "BlobTicket roundtrip parse failed")
        })?;
        assert_eq!(roundtrip.hash(), export.blob_hash);
        assert_eq!(roundtrip.format(), BlobFormat::Raw);

        let mut encoded = Vec::new();
        pilot.export_verified_stream(&export, nar.as_slice(), &mut encoded)?;

        let import = IrohNarImportDescriptor::from_export(&export)?;
        let mut decoded = Vec::new();
        let verified_len = pilot.verify_import(&import, Cursor::new(&encoded), &mut decoded)?;
        assert_eq!(verified_len, nar.len() as u64);
        assert_eq!(decoded, nar);
        Ok(())
    }

    // r[verify kiln.n0.bao_irpc.blobs_pilot]
    #[test]
    fn pilot_range_resume_and_closure_bundle_roundtrip() -> Result<(), Diagnostic> {
        let nar_a = build_nar_fixture(36_000, 11)?;
        let nar_b = build_nar_fixture(8_000, 29)?;
        let pilot = IrohBlobsNarPilot::default();

        let desc_a =
            pilot.prepare_export(&format!("/nix/store/{}-dep-a", "b".repeat(32)), &nar_a)?;
        let desc_b =
            pilot.prepare_export(&format!("/nix/store/{}-dep-b", "c".repeat(32)), &nar_b)?;

        let total_chunks = ChunkNum::chunks(desc_a.nar_size).0;
        let split = 16;
        let mut enc_first = Vec::new();
        pilot.export_verified_range(&desc_a, nar_a.as_slice(), 0..split, &mut enc_first)?;
        let mut enc_second = Vec::new();
        pilot.export_verified_range(
            &desc_a,
            nar_a.as_slice(),
            split..total_chunks,
            &mut enc_second,
        )?;

        let import_a = IrohNarImportDescriptor::from_export(&desc_a)?;
        let part_first =
            pilot.verify_import_range(&import_a, 0..split, Cursor::new(&enc_first))?;
        let part_second = pilot.verify_import_range(
            &import_a,
            split..total_chunks,
            Cursor::new(&enc_second),
        )?;
        let mut combined = Vec::with_capacity(nar_a.len());
        combined.extend_from_slice(&part_first);
        combined.extend_from_slice(&part_second);
        assert_eq!(combined, nar_a);

        let bundle = pilot.build_closure_bundle(vec![desc_a, desc_b])?;
        assert_eq!(bundle.hash_seq.len(), 2);
        pilot.verify_closure_bundle(&bundle)?;
        Ok(())
    }

    // r[verify kiln.n0.bao_irpc.blobs_pilot.opt_in]
    #[test]
    fn pilot_manifest_excludes_fs_store_and_redb4() {
        let crate_manifest = include_str!("../Cargo.toml");
        let workspace_manifest = include_str!("../../../Cargo.toml");
        assert!(!crate_manifest.contains("fs-store"));
        assert!(!workspace_manifest.contains("fs-store"));
    }

    // r[verify kiln.n0.bao_irpc.blobs_pilot]
    #[test]
    fn pilot_rejects_corrupted_stream_and_bound_violations() -> Result<(), Diagnostic> {
        let nar = build_nar_fixture(24_000, 7)?;
        let pilot = IrohBlobsNarPilot::new(64 * 1024, 2)?;
        let store_path = format!("/nix/store/{}-corrupt", "d".repeat(32));
        let export = pilot.prepare_export(&store_path, &nar)?;
        let import = IrohNarImportDescriptor::from_export(&export)?;

        let mut encoded = Vec::new();
        pilot.export_verified_stream(&export, nar.as_slice(), &mut encoded)?;
        let corrupt_at = encoded.len() / 2;
        flip_byte(&mut encoded, corrupt_at)?;

        let mut sink = Vec::new();
        let corrupt_err = match pilot.verify_import(&import, Cursor::new(&encoded), &mut sink) {
            Ok(_) => {
                return Err(diagnostic(
                    "test_expected_error",
                    "test",
                    "corrupted pilot stream must be rejected",
                ));
            }
            Err(err) => err,
        };
        assert!(
            corrupt_err.code == "nix_bao_corrupt_chunk"
                || corrupt_err.code == "nix_bao_corrupt_parent"
        );

        // Oversized NAR rejected against pilot bound.
        let tight_pilot = IrohBlobsNarPilot::new(512, 1)?;
        assert!(tight_pilot.prepare_export(&store_path, &nar).is_err());

        // Relative or malformed store path rejected.
        assert!(pilot.prepare_export("relative/store/path", &nar).is_err());
        assert!(pilot.prepare_export("", &nar).is_err());

        // Mismatched ContentId or non-Raw format rejected.
        let mut bad_import = import.clone();
        bad_import.format = BlobFormat::HashSeq;
        assert!(bad_import.validate().is_err());

        // Tampered closure bundle rejected.
        let mut bundle = pilot.build_closure_bundle(vec![export.clone()])?;
        bundle.seq_hash = Hash::new(b"tampered");
        assert!(pilot.verify_closure_bundle(&bundle).is_err());

        // Closure exceeding max_closure_blobs (2) rejected.
        assert!(
            pilot
                .build_closure_bundle(vec![export.clone(), export.clone(), export])
                .is_err()
        );
        Ok(())
    }
}
