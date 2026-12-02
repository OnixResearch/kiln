const DEFLATE_WINDOW_SIZE: usize = 32_768;
const DEFLATE_MIN_MATCH: usize = 3;
const DEFLATE_MAX_MATCH: usize = 258;
const DEFLATE_HASH_BITS: usize = 14;
const DEFLATE_HASH_SIZE: usize = 1 << DEFLATE_HASH_BITS;
const DEFLATE_MAX_CHAIN: usize = 16;

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                0xedb8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

struct BitWriter {
    buf: Vec<u8>,
    bit_buf: u64,
    bit_count: u8,
}

impl BitWriter {
    fn new(capacity: usize) -> Self {
        Self {
            buf: Vec::with_capacity(capacity),
            bit_buf: 0,
            bit_count: 0,
        }
    }

    fn write_bits_lsb(&mut self, value: u32, count: u8) {
        self.bit_buf |= u64::from(value) << self.bit_count;
        self.bit_count += count;
        while self.bit_count >= 8 {
            self.buf.push(self.bit_buf.to_le_bytes()[0]);
            self.bit_buf >>= 8;
            self.bit_count -= 8;
        }
    }

    fn write_bits_msb(&mut self, code: u16, len: u8) {
        let rev = code.reverse_bits() >> (16 - len);
        self.write_bits_lsb(u32::from(rev), len);
    }

    fn flush_byte(&mut self) {
        if self.bit_count > 0 {
            self.buf.push(self.bit_buf.to_le_bytes()[0]);
            self.bit_buf = 0;
            self.bit_count = 0;
        }
    }
}

fn write_fixed_lit_len(writer: &mut BitWriter, sym: u16) {
    match sym {
        0..=143 => writer.write_bits_msb(0x30 + sym, 8),
        144..=255 => writer.write_bits_msb(0x190 + (sym - 144), 9),
        256..=279 => writer.write_bits_msb(sym - 256, 7),
        280..=287 => writer.write_bits_msb(0xc0 + (sym - 280), 8),
        _ => {}
    }
}

fn write_match_length(writer: &mut BitWriter, length: usize) {
    if length == DEFLATE_MAX_MATCH {
        write_fixed_lit_len(writer, 285);
        return;
    }
    let Ok(len) = u16::try_from(length) else {
        return;
    };
    let idx = super::tables::LEN_BASES
        .partition_point(|&(base, _)| base <= len)
        .saturating_sub(1);
    let Some(&(base, extra_bits)) = super::tables::LEN_BASES.get(idx) else {
        return;
    };
    let Ok(offset) = u16::try_from(idx) else {
        return;
    };
    write_fixed_lit_len(writer, 257 + offset);
    if extra_bits > 0 {
        writer.write_bits_lsb(u32::from(len - base), extra_bits);
    }
}

fn write_match_distance(writer: &mut BitWriter, distance: usize) {
    let Ok(dist) = u16::try_from(distance) else {
        return;
    };
    let d_idx = super::tables::DIST_BASES
        .partition_point(|&(base, _)| base <= dist)
        .saturating_sub(1);
    let Some(&(d_base, d_extra)) = super::tables::DIST_BASES.get(d_idx) else {
        return;
    };
    let Ok(code) = u16::try_from(d_idx) else {
        return;
    };
    writer.write_bits_msb(code, 5);
    if d_extra > 0 {
        writer.write_bits_lsb(u32::from(dist - d_base), d_extra);
    }
}

fn write_match(writer: &mut BitWriter, length: usize, distance: usize) {
    write_match_length(writer, length);
    write_match_distance(writer, distance);
}

fn hash3(bytes: &[u8], pos: usize) -> Option<usize> {
    let [a, b, c]: [u8; 3] = bytes.get(pos..pos.checked_add(3)?)?.try_into().ok()?;
    Some(
        ((usize::from(a) << 10) ^ (usize::from(b) << 5) ^ usize::from(c)) & (DEFLATE_HASH_SIZE - 1),
    )
}

fn match_length_at(input: &[u8], cand_pos: usize, pos: usize, max_l: usize) -> usize {
    let (Some(cand), Some(curr)) = (
        input.get(cand_pos..cand_pos.saturating_add(max_l)),
        input.get(pos..pos.saturating_add(max_l)),
    ) else {
        return 0;
    };
    cand.iter()
        .zip(curr.iter())
        .take_while(|(a, b)| a == b)
        .count()
}

fn find_best_match(
    input: &[u8],
    pos: usize,
    head: &mut [Option<usize>],
    prev: &mut [Option<usize>],
) -> (usize, usize) {
    let len = input.len();
    if pos + DEFLATE_MIN_MATCH > len {
        return (0, 0);
    }
    let Some(h) = hash3(input, pos) else {
        return (0, 0);
    };
    let mut candidate = head.get(h).copied().flatten();
    if let Some(slot) = prev.get_mut(pos) {
        *slot = candidate;
    }
    if let Some(slot) = head.get_mut(h) {
        *slot = Some(pos);
    }
    let mut best_len = 0usize;
    let mut best_dist = 0usize;
    let max_l = (len - pos).min(DEFLATE_MAX_MATCH);
    let mut chain = 0usize;
    while let Some(cand_pos) = candidate {
        if chain >= DEFLATE_MAX_CHAIN {
            break;
        }
        let dist = pos - cand_pos;
        if dist == 0 || dist > DEFLATE_WINDOW_SIZE {
            break;
        }
        let probe = best_len.min(max_l - 1);
        if input.get(cand_pos + probe) == input.get(pos + probe) {
            let match_len = match_length_at(input, cand_pos, pos, max_l);
            if match_len >= DEFLATE_MIN_MATCH && match_len > best_len {
                best_len = match_len;
                best_dist = dist;
                if best_len == DEFLATE_MAX_MATCH {
                    break;
                }
            }
        }
        candidate = prev.get(cand_pos).copied().flatten();
        chain += 1;
    }
    (best_len, best_dist)
}

fn encode_body(input: &[u8], writer: &mut BitWriter) {
    let len = input.len();
    if len == 0 {
        return;
    }
    let mut head = vec![None::<usize>; DEFLATE_HASH_SIZE];
    let mut prev = vec![None::<usize>; len];
    let mut pos = 0usize;
    while pos < len {
        let (best_len, best_dist) = find_best_match(input, pos, &mut head, &mut prev);
        if best_len >= DEFLATE_MIN_MATCH {
            write_match(writer, best_len, best_dist);
            let advance_end = (pos + best_len).min(len);
            for (skip, prev_slot) in prev.iter_mut().enumerate().take(advance_end).skip(pos + 1) {
                if let Some(h) = hash3(input, skip)
                    && let Some(head_slot) = head.get_mut(h)
                {
                    *prev_slot = *head_slot;
                    *head_slot = Some(skip);
                }
            }
            pos += best_len;
        } else {
            if let Some(&byte) = input.get(pos) {
                write_fixed_lit_len(writer, u16::from(byte));
            }
            pos += 1;
        }
    }
}

/// Pure-Rust deterministic RFC 1952 gzip encoder using RFC 1951 fixed Huffman + LZ77.
pub(crate) fn encode(input: &[u8]) -> Vec<u8> {
    let mut writer = BitWriter::new(input.len() / 2 + 32);
    // RFC 1952 header: ID1=0x1f, ID2=0x8b, CM=8 (DEFLATE), FLG=0, MTIME=0, XFL=0, OS=3 (Unix).
    writer
        .buf
        .extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03]);
    // Single final DEFLATE block with fixed Huffman codes: BFINAL=1, BTYPE=01.
    writer.write_bits_lsb(1, 1);
    writer.write_bits_lsb(1, 2);
    encode_body(input, &mut writer);
    write_fixed_lit_len(&mut writer, 256);
    writer.flush_byte();
    writer.buf.extend_from_slice(&crc32(input).to_le_bytes());
    let isize_le = input.len().to_le_bytes();
    if let Some(lo) = isize_le.get(..4) {
        writer.buf.extend_from_slice(lo);
    }
    writer.buf
}
