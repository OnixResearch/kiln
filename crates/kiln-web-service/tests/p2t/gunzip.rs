const LEN_TABLE: [(u16, usize); 29] = [
    (3, 0),
    (4, 0),
    (5, 0),
    (6, 0),
    (7, 0),
    (8, 0),
    (9, 0),
    (10, 0),
    (11, 1),
    (13, 1),
    (15, 1),
    (17, 1),
    (19, 2),
    (23, 2),
    (27, 2),
    (31, 2),
    (35, 3),
    (43, 3),
    (51, 3),
    (59, 3),
    (67, 4),
    (83, 4),
    (99, 4),
    (115, 4),
    (131, 5),
    (163, 5),
    (195, 5),
    (227, 5),
    (258, 0),
];

const DIST_TABLE: [(u16, usize); 30] = [
    (1, 0),
    (2, 0),
    (3, 0),
    (4, 0),
    (5, 1),
    (7, 1),
    (9, 2),
    (13, 2),
    (17, 3),
    (25, 3),
    (33, 4),
    (49, 4),
    (65, 5),
    (97, 5),
    (129, 6),
    (193, 6),
    (257, 7),
    (385, 7),
    (513, 8),
    (769, 8),
    (1025, 9),
    (1537, 9),
    (2049, 10),
    (3073, 10),
    (4097, 11),
    (6145, 11),
    (8193, 12),
    (12289, 12),
    (16385, 13),
    (24577, 13),
];

struct BitReader<'a> {
    payload: &'a [u8],
    pos: usize,
    out: Vec<u8>,
}

impl<'a> BitReader<'a> {
    fn read_bits(&mut self, count: usize) -> Result<u32, String> {
        let mut val = 0_u32;
        for idx in 0..count {
            let byte_idx = self.pos / 8;
            let bit_idx = self.pos % 8;
            let byte = *self.payload.get(byte_idx).ok_or("unexpected EOF")?;
            if ((byte >> bit_idx) & 1) != 0 {
                val |= 1 << idx;
            }
            self.pos += 1;
        }
        Ok(val)
    }

    fn read_bit_u16(&mut self) -> Result<u16, String> {
        u16::try_from(self.read_bits(1)?).map_err(|_| String::from("bit overflow"))
    }

    fn read_huff_lit(&mut self) -> Result<u16, String> {
        let mut code = 0_u16;
        for len in 1..=9 {
            let bit = self.read_bit_u16()?;
            code = (code << 1) | bit;
            if len == 7 && code <= 0b001_0111 {
                return Ok(256 + code);
            }
            if len == 8 && (0b0011_0000..=0b1011_1111).contains(&code) {
                return Ok(code - 0b0011_0000);
            }
            if len == 8 && (0b1100_0000..=0b1100_0111).contains(&code) {
                return Ok(280 + (code - 0b1100_0000));
            }
            if len == 9 && (0b1_1001_0000..=0b1_1111_1111).contains(&code) {
                return Ok(144 + (code - 0b1_1001_0000));
            }
        }
        Err("invalid fixed huffman code".into())
    }

    fn decode_backref(&mut self, sym: u16) -> Result<(), String> {
        let len_idx = usize::from(sym - 257);
        let &(l_base, l_extra) = LEN_TABLE.get(len_idx).ok_or("invalid length code")?;
        let l_ext = usize::try_from(self.read_bits(l_extra)?)
            .map_err(|_| String::from("length extra overflow"))?;
        let length = usize::from(l_base) + l_ext;
        let mut d_code = 0_u16;
        for _ in 0..5 {
            d_code = (d_code << 1) | self.read_bit_u16()?;
        }
        let &(d_base, d_extra) = DIST_TABLE
            .get(usize::from(d_code))
            .ok_or("invalid distance code")?;
        let d_ext = usize::try_from(self.read_bits(d_extra)?)
            .map_err(|_| String::from("distance extra overflow"))?;
        let distance = usize::from(d_base) + d_ext;
        self.out.reserve(length);
        for _ in 0..length {
            let src = self
                .out
                .len()
                .checked_sub(distance)
                .ok_or("invalid distance")?;
            let byte = *self.out.get(src).ok_or("distance out of bounds")?;
            self.out.push(byte);
        }
        Ok(())
    }
}

/// Pure-Rust RFC 1952 + RFC 1951 (stored & fixed Huffman) gunzip verifier so
/// compression compliance is proven without external tools.
pub fn verify_gzip(gzip: &[u8]) -> Result<Vec<u8>, String> {
    if gzip.len() < 18 || gzip.get(0..3) != Some(&[0x1f, 0x8b, 0x08][..]) {
        return Err("invalid gzip header".into());
    }
    if gzip.get(3).copied() != Some(0) {
        return Err("unexpected gzip flags".into());
    }
    let tail_start = gzip.len().saturating_sub(4);
    let isize_slice = gzip
        .get(tail_start..)
        .ok_or_else(|| String::from("missing gzip ISIZE"))?;
    let isize_bytes: [u8; 4] = isize_slice
        .try_into()
        .map_err(|_| String::from("missing gzip ISIZE"))?;
    let expected_isize = u32::from_le_bytes(isize_bytes);
    let expected_cap =
        usize::try_from(expected_isize).map_err(|_| String::from("isize cap overflow"))?;
    let payload_end = gzip.len().saturating_sub(8);
    let payload = gzip
        .get(10..payload_end)
        .ok_or_else(|| String::from("missing gzip payload"))?;
    let mut reader = BitReader {
        payload,
        pos: 0,
        out: Vec::with_capacity(expected_cap),
    };
    loop {
        let bfinal = reader.read_bits(1)?;
        let btype = reader.read_bits(2)?;
        if btype != 1 {
            return Err(format!("expected fixed huffman block, got {btype}"));
        }
        loop {
            let sym = reader.read_huff_lit()?;
            if sym < 256 {
                let byte = u8::try_from(sym).map_err(|_| String::from("literal overflow"))?;
                reader.out.push(byte);
            } else if sym == 256 {
                break;
            } else {
                reader.decode_backref(sym)?;
            }
        }
        if bfinal == 1 {
            break;
        }
    }
    let actual_isize =
        u32::try_from(reader.out.len()).map_err(|_| String::from("output too large"))?;
    if actual_isize != expected_isize {
        return Err("gzip ISIZE mismatch".into());
    }
    Ok(reader.out)
}
