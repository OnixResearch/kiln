//! Pure `#![no_std]` + `alloc`, zero-`unsafe` RFC 8032 strict Ed25519 signature verifier.
//!
//! Used by [`super::vein_gate`] to cryptographically verify Ed25519-signed Kamacite proof
//! receipts without requiring external crypto crate dependencies or `std`.

#![forbid(unsafe_code)]

/// Verify an RFC 8032 Ed25519 signature strictly:
/// - Rejects non-canonical `S >= L` (prevents signature malleability).
/// - Rejects non-canonical or off-curve public key `A` and commitment `R`.
/// - Rejects small-order public keys (`[8]A == identity`) and small-order commitments
///   (`[8]R == identity`), matching `ed25519-dalek::verify_strict`.
/// - Enforces strict equation `[S]B == R + [k]A`.
pub(crate) fn verify_strict(
    public_key: &[u8; 32],
    message: &[u8],
    signature: &[u8; 64],
) -> Result<(), &'static str> {
    let mut r_bytes = [0u8; 32];
    r_bytes.copy_from_slice(&signature[..32]);
    let mut s_bytes = [0u8; 32];
    s_bytes.copy_from_slice(&signature[32..]);

    if !is_canonical_scalar(&s_bytes) {
        return Err("non-canonical Ed25519 signature scalar S >= L");
    }

    let point_a = ExtPoint::from_bytes_canonical(public_key)
        .ok_or("invalid or non-canonical Ed25519 public key")?;
    if point_a.mul_by_cofactor().is_identity() {
        return Err("small-order Ed25519 public key rejected");
    }

    let point_r = ExtPoint::from_bytes_canonical(&r_bytes)
        .ok_or("invalid or non-canonical Ed25519 signature R point")?;
    if point_r.mul_by_cofactor().is_identity() {
        return Err("small-order Ed25519 signature R point rejected");
    }

    let mut sha = Sha512::new();
    sha.update(&r_bytes);
    sha.update(public_key);
    sha.update(message);
    let digest = sha.finalize();
    let k_bytes = reduce_scalar_mod_l(&digest);

    let lhs = ExtPoint::basepoint().scalar_mul(&s_bytes);
    let rhs = point_r.add(point_a.scalar_mul(&k_bytes));
    if lhs.to_bytes() == rhs.to_bytes() {
        Ok(())
    } else {
        Err("Ed25519 signature verification failed")
    }
}

// ---------------------------------------------------------------------------
// Order L = 2^252 + 27742317777372353535851937790883648493 (little-endian u64 limbs)
// ---------------------------------------------------------------------------

const L_LIMBS: [u64; 4] = [
    0x5812_631a_5cf5_d3ed,
    0x14de_f9de_a2f7_9cd6,
    0x0000_0000_0000_0000,
    0x1000_0000_0000_0000,
];

fn u256_from_le_bytes(bytes: &[u8; 32]) -> [u64; 4] {
    let mut limbs = [0u64; 4];
    for (i, limb) in limbs.iter_mut().enumerate() {
        let base = i * 8;
        *limb = u64::from_le_bytes([
            bytes[base],
            bytes[base + 1],
            bytes[base + 2],
            bytes[base + 3],
            bytes[base + 4],
            bytes[base + 5],
            bytes[base + 6],
            bytes[base + 7],
        ]);
    }
    limbs
}

fn u256_to_le_bytes(limbs: &[u64; 4]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, &limb) in limbs.iter().enumerate() {
        let b = limb.to_le_bytes();
        let base = i * 8;
        out[base..base + 8].copy_from_slice(&b);
    }
    out
}

fn u256_lt(a: &[u64; 4], b: &[u64; 4]) -> bool {
    for i in (0..4).rev() {
        if a[i] != b[i] {
            return a[i] < b[i];
        }
    }
    false
}

fn is_canonical_scalar(s: &[u8; 32]) -> bool {
    let limbs = u256_from_le_bytes(s);
    u256_lt(&limbs, &L_LIMBS)
}

fn u320_ge_l(acc: &[u64; 5]) -> bool {
    if acc[4] != 0 {
        return true;
    }
    for i in (0..4).rev() {
        if acc[i] != L_LIMBS[i] {
            return acc[i] > L_LIMBS[i];
        }
    }
    true
}

fn u320_sub_l(acc: &mut [u64; 5]) {
    let mut borrow = 0u128;
    for i in 0..4 {
        let ai = u128::from(acc[i]);
        let bi = u128::from(L_LIMBS[i]) + borrow;
        if ai >= bi {
            acc[i] = (ai - bi) as u64;
            borrow = 0;
        } else {
            acc[i] = ((1u128 << 64) + ai - bi) as u64;
            borrow = 1;
        }
    }
    acc[4] = acc[4].wrapping_sub(borrow as u64);
}

/// Reduce a 512-bit little-endian integer modulo Ed25519 group order `L`.
fn reduce_scalar_mod_l(hash: &[u8; 64]) -> [u8; 32] {
    let mut acc = [0u64; 5];
    for byte_idx in (0..64).rev() {
        let byte = hash[byte_idx];
        for bit_idx in (0..8).rev() {
            let bit = u64::from((byte >> bit_idx) & 1);
            let mut carry = bit;
            for limb in &mut acc {
                let next_carry = *limb >> 63;
                *limb = (*limb << 1) | carry;
                carry = next_carry;
            }
            if u320_ge_l(&acc) {
                u320_sub_l(&mut acc);
            }
        }
    }
    u256_to_le_bytes(&[acc[0], acc[1], acc[2], acc[3]])
}

// ---------------------------------------------------------------------------
// Field arithmetic modulo p = 2^255 - 19 using 5 limbs in radix 2^51
// ---------------------------------------------------------------------------

const MASK51: u64 = (1u64 << 51) - 1;
const MASK51_128: u128 = (1u128 << 51) - 1;

#[derive(Clone, Copy, Debug)]
struct Fe([u64; 5]);

impl Fe {
    const ZERO: Self = Self([0, 0, 0, 0, 0]);
    const ONE: Self = Self([1, 0, 0, 0, 0]);

    // d = -121665 / 121666 mod (2^255 - 19)
    const EDWARDS_D: Self = Self([
        929_955_233_495_203,
        466_365_720_129_213,
        1_662_059_464_998_953,
        2_033_849_074_728_123,
        1_442_794_654_840_575,
    ]);

    // 2 * d mod (2^255 - 19)
    const EDWARDS_D2: Self = Self([
        1_859_910_466_990_425,
        932_731_440_258_426,
        1_072_319_116_312_658,
        1_815_898_335_770_999,
        633_789_495_995_903,
    ]);

    // sqrt(-1) = 2^((p - 1) / 4) mod (2^255 - 19)
    const SQRT_M1: Self = Self([
        1_718_705_420_411_056,
        234_908_883_556_509,
        2_233_514_472_574_048,
        2_117_202_627_021_982,
        765_476_049_583_133,
    ]);

    // Basepoint X coordinate (RFC 8032 §5.1)
    const BASE_X: Self = Self([
        1_738_742_601_995_546,
        1_146_398_526_822_698,
        2_070_867_633_025_821,
        562_264_141_797_630,
        587_772_402_128_613,
    ]);

    // Basepoint Y = 4/5 mod (2^255 - 19)
    const BASE_Y: Self = Self([
        1_801_439_850_948_184,
        1_351_079_888_211_148,
        450_359_962_737_049,
        900_719_925_474_099,
        1_801_439_850_948_198,
    ]);

    fn reduce_limbs(mut h: [u64; 5]) -> Self {
        let c0 = h[0] >> 51;
        h[0] &= MASK51;
        h[1] += c0;
        let c1 = h[1] >> 51;
        h[1] &= MASK51;
        h[2] += c1;
        let c2 = h[2] >> 51;
        h[2] &= MASK51;
        h[3] += c2;
        let c3 = h[3] >> 51;
        h[3] &= MASK51;
        h[4] += c3;
        let c4 = h[4] >> 51;
        h[4] &= MASK51;
        h[0] += c4 * 19;
        let c0_2 = h[0] >> 51;
        h[0] &= MASK51;
        h[1] += c0_2;
        Self(h)
    }

    fn from_bytes_canonical(bytes: &[u8; 32]) -> Option<Self> {
        let mut masked = *bytes;
        masked[31] &= 0x7f;
        // Reject non-canonical y >= 2^255 - 19.
        let p_bytes: [u8; 32] = [
            0xed, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0x7f,
        ];
        let mut lt = false;
        for i in (0..32).rev() {
            if masked[i] != p_bytes[i] {
                lt = masked[i] < p_bytes[i];
                break;
            }
        }
        if !lt {
            return None;
        }
        let load8 = |offset: usize| -> u64 {
            u64::from_le_bytes([
                masked[offset],
                masked[offset + 1],
                masked[offset + 2],
                masked[offset + 3],
                masked[offset + 4],
                masked[offset + 5],
                masked[offset + 6],
                masked[offset + 7],
            ])
        };
        let l0 = load8(0) & MASK51;
        let l1 = (load8(6) >> 3) & MASK51;
        let l2 = (load8(12) >> 6) & MASK51;
        let l3 = (load8(19) >> 1) & MASK51;
        let l4 = (load8(24) >> 12) & MASK51;
        Some(Self([l0, l1, l2, l3, l4]))
    }

    fn to_bytes(self) -> [u8; 32] {
        let mut h = Self::reduce_limbs(self.0).0;
        let mut q = (h[0] + 19) >> 51;
        q = (h[1] + q) >> 51;
        q = (h[2] + q) >> 51;
        q = (h[3] + q) >> 51;
        q = (h[4] + q) >> 51;

        h[0] += 19 * q;
        let c0 = h[0] >> 51;
        h[0] &= MASK51;
        h[1] += c0;
        let c1 = h[1] >> 51;
        h[1] &= MASK51;
        h[2] += c1;
        let c2 = h[2] >> 51;
        h[2] &= MASK51;
        h[3] += c2;
        let c3 = h[3] >> 51;
        h[3] &= MASK51;
        h[4] += c3;
        h[4] &= MASK51;

        let mut s = [0u8; 32];
        s[0] = h[0] as u8;
        s[1] = (h[0] >> 8) as u8;
        s[2] = (h[0] >> 16) as u8;
        s[3] = (h[0] >> 24) as u8;
        s[4] = (h[0] >> 32) as u8;
        s[5] = (h[0] >> 40) as u8;
        s[6] = ((h[0] >> 48) | (h[1] << 3)) as u8;
        s[7] = (h[1] >> 5) as u8;
        s[8] = (h[1] >> 13) as u8;
        s[9] = (h[1] >> 21) as u8;
        s[10] = (h[1] >> 29) as u8;
        s[11] = (h[1] >> 37) as u8;
        s[12] = ((h[1] >> 45) | (h[2] << 6)) as u8;
        s[13] = (h[2] >> 2) as u8;
        s[14] = (h[2] >> 10) as u8;
        s[15] = (h[2] >> 18) as u8;
        s[16] = (h[2] >> 26) as u8;
        s[17] = (h[2] >> 34) as u8;
        s[18] = (h[2] >> 42) as u8;
        s[19] = ((h[2] >> 50) | (h[3] << 1)) as u8;
        s[20] = (h[3] >> 7) as u8;
        s[21] = (h[3] >> 15) as u8;
        s[22] = (h[3] >> 23) as u8;
        s[23] = (h[3] >> 31) as u8;
        s[24] = (h[3] >> 39) as u8;
        s[25] = ((h[3] >> 47) | (h[4] << 4)) as u8;
        s[26] = (h[4] >> 4) as u8;
        s[27] = (h[4] >> 12) as u8;
        s[28] = (h[4] >> 20) as u8;
        s[29] = (h[4] >> 28) as u8;
        s[30] = (h[4] >> 36) as u8;
        s[31] = (h[4] >> 44) as u8;
        s
    }

    fn eq_ct(self, other: Self) -> bool {
        self.to_bytes() == other.to_bytes()
    }

    fn is_zero(self) -> bool {
        self.to_bytes() == [0u8; 32]
    }

    fn add(self, rhs: Self) -> Self {
        Self::reduce_limbs([
            self.0[0] + rhs.0[0],
            self.0[1] + rhs.0[1],
            self.0[2] + rhs.0[2],
            self.0[3] + rhs.0[3],
            self.0[4] + rhs.0[4],
        ])
    }

    fn sub(self, rhs: Self) -> Self {
        let a = Self::reduce_limbs(self.0).0;
        let b = Self::reduce_limbs(rhs.0).0;
        // Add 2p so every limb subtraction stays strictly non-negative.
        let p0 = 2 * ((1u64 << 51) - 19);
        let pn = 2 * MASK51;
        Self::reduce_limbs([
            a[0] + p0 - b[0],
            a[1] + pn - b[1],
            a[2] + pn - b[2],
            a[3] + pn - b[3],
            a[4] + pn - b[4],
        ])
    }

    fn neg(self) -> Self {
        Self::ZERO.sub(self)
    }

    fn mul(self, rhs: Self) -> Self {
        let a = Self::reduce_limbs(self.0).0;
        let b = Self::reduce_limbs(rhs.0).0;
        let a0 = u128::from(a[0]);
        let a1 = u128::from(a[1]);
        let a2 = u128::from(a[2]);
        let a3 = u128::from(a[3]);
        let a4 = u128::from(a[4]);
        let b0 = u128::from(b[0]);
        let b1 = u128::from(b[1]);
        let b2 = u128::from(b[2]);
        let b3 = u128::from(b[3]);
        let b4 = u128::from(b[4]);

        let b1_19 = b1 * 19;
        let b2_19 = b2 * 19;
        let b3_19 = b3 * 19;
        let b4_19 = b4 * 19;

        let mut t0 = a0 * b0 + a1 * b4_19 + a2 * b3_19 + a3 * b2_19 + a4 * b1_19;
        let mut t1 = a0 * b1 + a1 * b0 + a2 * b4_19 + a3 * b3_19 + a4 * b2_19;
        let mut t2 = a0 * b2 + a1 * b1 + a2 * b0 + a3 * b4_19 + a4 * b3_19;
        let mut t3 = a0 * b3 + a1 * b2 + a2 * b1 + a3 * b0 + a4 * b4_19;
        let mut t4 = a0 * b4 + a1 * b3 + a2 * b2 + a3 * b1 + a4 * b0;

        t1 += t0 >> 51;
        t0 &= MASK51_128;
        t2 += t1 >> 51;
        t1 &= MASK51_128;
        t3 += t2 >> 51;
        t2 &= MASK51_128;
        t4 += t3 >> 51;
        t3 &= MASK51_128;
        t0 += (t4 >> 51) * 19;
        t4 &= MASK51_128;
        t1 += t0 >> 51;
        t0 &= MASK51_128;

        Self([t0 as u64, t1 as u64, t2 as u64, t3 as u64, t4 as u64])
    }

    fn sq(self) -> Self {
        self.mul(self)
    }

    fn sq_n(self, n: usize) -> Self {
        let mut r = self;
        for _ in 0..n {
            r = r.sq();
        }
        r
    }

    /// Computes `self^(2^252 - 3)`.
    fn pow22523(self) -> Self {
        let t0 = self.sq();
        let t1 = t0.sq_n(2);
        let t2 = self.mul(t1);
        let t3 = t0.mul(t2);
        let t4 = t3.sq();
        let t5 = t2.mul(t4);
        let t6 = t5.sq_n(5);
        let t7 = t6.mul(t5);
        let t8 = t7.sq_n(10);
        let t9 = t8.mul(t7);
        let t10 = t9.sq_n(20);
        let t11 = t10.mul(t9);
        let t12 = t11.sq_n(10);
        let t13 = t12.mul(t7);
        let t14 = t13.sq_n(50);
        let t15 = t14.mul(t13);
        let t16 = t15.sq_n(100);
        let t17 = t16.mul(t15);
        let t18 = t17.sq_n(50);
        let t19 = t18.mul(t13);
        let t20 = t19.sq_n(2);
        t20.mul(self)
    }

    /// Computes `self^(p - 2) = self^(2^255 - 21)`.
    fn invert(self) -> Self {
        let t0 = self.sq();
        let t1 = t0.sq_n(2);
        let t2 = self.mul(t1);
        let t3 = t0.mul(t2);
        let t4 = t3.sq();
        let t5 = t2.mul(t4);
        let t6 = t5.sq_n(5);
        let t7 = t6.mul(t5);
        let t8 = t7.sq_n(10);
        let t9 = t8.mul(t7);
        let t10 = t9.sq_n(20);
        let t11 = t10.mul(t9);
        let t12 = t11.sq_n(10);
        let t13 = t12.mul(t7);
        let t14 = t13.sq_n(50);
        let t15 = t14.mul(t13);
        let t16 = t15.sq_n(100);
        let t17 = t16.mul(t15);
        let t18 = t17.sq_n(50);
        let t19 = t18.mul(t13);
        let t20 = t19.sq_n(5);
        t20.mul(t3)
    }
}

// ---------------------------------------------------------------------------
// Extended Twisted Edwards coordinates (X : Y : Z : T) for Ed25519 (a = -1)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct ExtPoint {
    x: Fe,
    y: Fe,
    z: Fe,
    t: Fe,
}

impl ExtPoint {
    const IDENTITY: Self = Self {
        x: Fe::ZERO,
        y: Fe::ONE,
        z: Fe::ONE,
        t: Fe::ZERO,
    };

    fn basepoint() -> Self {
        Self {
            x: Fe::BASE_X,
            y: Fe::BASE_Y,
            z: Fe::ONE,
            t: Fe::BASE_X.mul(Fe::BASE_Y),
        }
    }

    fn from_bytes_canonical(bytes: &[u8; 32]) -> Option<Self> {
        let sign = (bytes[31] >> 7) & 1;
        let y = Fe::from_bytes_canonical(bytes)?;
        let y2 = y.sq();
        let u = y2.sub(Fe::ONE);
        let v = Fe::EDWARDS_D.mul(y2).add(Fe::ONE);

        // x = u * v^3 * (u * v^7)^((p - 5) / 8)
        let v3 = v.sq().mul(v);
        let v7 = v3.sq().mul(v);
        let uv3 = u.mul(v3);
        let uv7 = u.mul(v7);
        let mut x = uv3.mul(uv7.pow22523());

        let vx2 = v.mul(x.sq());
        if !vx2.eq_ct(u) {
            if vx2.eq_ct(u.neg()) {
                x = x.mul(Fe::SQRT_M1);
            } else {
                return None;
            }
        }
        if x.is_zero() {
            if sign == 1 {
                return None;
            }
        } else if (x.to_bytes()[0] & 1) != sign {
            x = x.neg();
        }
        Some(Self {
            x,
            y,
            z: Fe::ONE,
            t: x.mul(y),
        })
    }

    fn to_bytes(self) -> [u8; 32] {
        let recip = self.z.invert();
        let x = self.x.mul(recip);
        let y = self.y.mul(recip);
        let mut out = y.to_bytes();
        out[31] |= (x.to_bytes()[0] & 1) << 7;
        out
    }

    fn is_identity(self) -> bool {
        // Identity has X == 0 and Y == Z
        self.x.is_zero() && self.y.eq_ct(self.z)
    }

    /// Complete unified addition on Ed25519 (`a = -1`); valid for all pairs including doubling.
    fn add(self, other: Self) -> Self {
        let a = self.y.sub(self.x).mul(other.y.sub(other.x));
        let b = self.y.add(self.x).mul(other.y.add(other.x));
        let c = Fe::EDWARDS_D2.mul(self.t).mul(other.t);
        let z1z2 = self.z.mul(other.z);
        let d = z1z2.add(z1z2);
        let e = b.sub(a);
        let f = d.sub(c);
        let g = d.add(c);
        let h = b.add(a);
        Self {
            x: e.mul(f),
            y: g.mul(h),
            t: e.mul(h),
            z: f.mul(g),
        }
    }

    fn double(self) -> Self {
        self.add(self)
    }

    fn mul_by_cofactor(self) -> Self {
        self.double().double().double()
    }

    fn scalar_mul(self, scalar: &[u8; 32]) -> Self {
        let mut acc = Self::IDENTITY;
        let mut base = self;
        for &byte in scalar {
            for bit in 0..8 {
                if ((byte >> bit) & 1) == 1 {
                    acc = acc.add(base);
                }
                base = base.double();
            }
        }
        acc
    }
}

// ---------------------------------------------------------------------------
// Minimal FIPS 180-4 SHA-512
// ---------------------------------------------------------------------------

const SHA512_IV: [u64; 8] = [
    0x6a09_e667_f3bc_c908,
    0xbb67_ae85_84ca_a73b,
    0x3c6e_f372_fe94_f82b,
    0xa54f_f53a_5f1d_36f1,
    0x510e_527f_ade6_82d1,
    0x9b05_688c_2b3e_6c1f,
    0x1f83_d9ab_fb41_bd6b,
    0x5be0_cd19_137e_2179,
];

const SHA512_K: [u64; 80] = [
    0x428a_2f98_d728_ae22,
    0x7137_4491_23ef_65cd,
    0xb5c0_fbcf_ec4d_3b2f,
    0xe9b5_dba5_8189_dbbc,
    0x3956_c25b_f348_b538,
    0x59f1_11f1_b605_d019,
    0x923f_82a4_af19_4f9b,
    0xab1c_5ed5_da6d_8118,
    0xd807_aa98_a303_0242,
    0x1283_5b01_4570_6fbe,
    0x2431_85be_4ee4_b28c,
    0x550c_7dc3_d5ff_b4e2,
    0x72be_5d74_f27b_896f,
    0x80de_b1fe_3b16_96b1,
    0x9bdc_06a7_25c7_1235,
    0xc19b_f174_cf69_2694,
    0xe49b_69c1_9ef1_4ad2,
    0xefbe_4786_384f_25e3,
    0x0fc1_9dc6_8b8c_d5b5,
    0x240c_a1cc_77ac_9c65,
    0x2de9_2c6f_592b_0275,
    0x4a74_84aa_6ea6_e483,
    0x5cb0_a9dc_bd41_fbd4,
    0x76f9_88da_8311_53b5,
    0x983e_5152_ee66_dfab,
    0xa831_c66d_2db4_3210,
    0xb003_27c8_98fb_213f,
    0xbf59_7fc7_beef_0ee4,
    0xc6e0_0bf3_3da8_8fc2,
    0xd5a7_9147_930a_a725,
    0x06ca_6351_e003_826f,
    0x1429_2967_0a0e_6e70,
    0x27b7_0a85_46d2_2ffc,
    0x2e1b_2138_5c26_c926,
    0x4d2c_6dfc_5ac4_2aed,
    0x5338_0d13_9d95_b3df,
    0x650a_7354_8baf_63de,
    0x766a_0abb_3c77_b2a8,
    0x81c2_c92e_47ed_aee6,
    0x9272_2c85_1482_353b,
    0xa2bf_e8a1_4cf1_0364,
    0xa81a_664b_bc42_3001,
    0xc24b_8b70_d0f8_9791,
    0xc76c_51a3_0654_be30,
    0xd192_e819_d6ef_5218,
    0xd699_0624_5565_a910,
    0xf40e_3585_5771_202a,
    0x106a_a070_32bb_d1b8,
    0x19a4_c116_b8d2_d0c8,
    0x1e37_6c08_5141_ab53,
    0x2748_774c_df8e_eb99,
    0x34b0_bcb5_e19b_48a8,
    0x391c_0cb3_c5c9_5a63,
    0x4ed8_aa4a_e341_8acb,
    0x5b9c_ca4f_7763_e373,
    0x682e_6ff3_d6b2_b8a3,
    0x748f_82ee_5def_b2fc,
    0x78a5_636f_4317_2f60,
    0x84c8_7814_a1f0_ab72,
    0x8cc7_0208_1a64_39ec,
    0x90be_fffa_2363_1e28,
    0xa450_6ceb_de82_bde9,
    0xbef9_a3f7_b2c6_7915,
    0xc671_78f2_e372_532b,
    0xca27_3ece_ea26_619c,
    0xd186_b8c7_21c0_c207,
    0xeada_7dd6_cde0_eb1e,
    0xf57d_4f7f_ee6e_d178,
    0x06f0_67aa_7217_6fba,
    0x0a63_7dc5_a2c8_98a6,
    0x113f_9804_bef9_0dae,
    0x1b71_0b35_131c_471b,
    0x28db_77f5_2304_7d84,
    0x32ca_ab7b_40c7_2493,
    0x3c9e_be0a_15c9_bebc,
    0x431d_67c4_9c10_0d4c,
    0x4cc5_d4be_cb3e_42b6,
    0x597f_299c_fc65_7e2a,
    0x5fcb_6fab_3ad6_faec,
    0x6c44_198c_4a47_5817,
];

struct Sha512 {
    state: [u64; 8],
    buffer: [u8; 128],
    buffer_len: usize,
    total_len: u128,
}

impl Sha512 {
    fn new() -> Self {
        Self {
            state: SHA512_IV,
            buffer: [0u8; 128],
            buffer_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut input: &[u8]) {
        self.total_len = self.total_len.wrapping_add(input.len() as u128);
        if self.buffer_len > 0 {
            let need = 128 - self.buffer_len;
            if input.len() < need {
                self.buffer[self.buffer_len..self.buffer_len + input.len()].copy_from_slice(input);
                self.buffer_len += input.len();
                return;
            }
            self.buffer[self.buffer_len..128].copy_from_slice(&input[..need]);
            let block = self.buffer;
            self.compress(&block);
            self.buffer_len = 0;
            input = &input[need..];
        }
        while input.len() >= 128 {
            let mut block = [0u8; 128];
            block.copy_from_slice(&input[..128]);
            self.compress(&block);
            input = &input[128..];
        }
        if !input.is_empty() {
            self.buffer[..input.len()].copy_from_slice(input);
            self.buffer_len = input.len();
        }
    }

    fn finalize(mut self) -> [u8; 64] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;
        if self.buffer_len > 112 {
            self.buffer[self.buffer_len..128].fill(0);
            let block = self.buffer;
            self.compress(&block);
            self.buffer_len = 0;
        }
        self.buffer[self.buffer_len..112].fill(0);
        self.buffer[112..128].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buffer;
        self.compress(&block);

        let mut out = [0u8; 64];
        for (i, &word) in self.state.iter().enumerate() {
            out[i * 8..(i + 1) * 8].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 128]) {
        let mut w = [0u64; 80];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            let b = i * 8;
            *word = u64::from_be_bytes([
                block[b],
                block[b + 1],
                block[b + 2],
                block[b + 3],
                block[b + 4],
                block[b + 5],
                block[b + 6],
                block[b + 7],
            ]);
        }
        for i in 16..80 {
            let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
            let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..80 {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA512_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_hex<const N: usize>(hex: &str) -> [u8; N] {
        let mut out = [0u8; N];
        let bytes = hex.as_bytes();
        for (i, slot) in out.iter_mut().enumerate() {
            let hi = (bytes[i * 2] as char).to_digit(16).unwrap_or(0) as u8;
            let lo = (bytes[i * 2 + 1] as char).to_digit(16).unwrap_or(0) as u8;
            *slot = (hi << 4) | lo;
        }
        out
    }

    #[test]
    fn rfc8032_test_vectors_pass_and_tampering_fails() {
        // RFC 8032 Section 7.1 Test Vector 1 (empty message)
        let pk1: [u8; 32] =
            decode_hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let sig1: [u8; 64] = decode_hex(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
             5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        );
        assert!(verify_strict(&pk1, b"", &sig1).is_ok());
        assert!(verify_strict(&pk1, b"tampered", &sig1).is_err());

        // RFC 8032 Section 7.1 Test Vector 2 (1-byte message 0x72)
        let pk2: [u8; 32] =
            decode_hex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c");
        let sig2: [u8; 64] = decode_hex(
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da\
             085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        );
        assert!(verify_strict(&pk2, &[0x72], &sig2).is_ok());

        // Flip 1 bit in signature -> rejected!
        let mut bad_sig = sig2;
        bad_sig[0] ^= 0x01;
        assert!(verify_strict(&pk2, &[0x72], &bad_sig).is_err());

        // Non-canonical S >= L -> rejected!
        let mut high_s = sig1;
        high_s[63] |= 0xf0;
        assert!(verify_strict(&pk1, b"", &high_s).is_err());

        // Small-order identity public key -> rejected!
        let mut identity_pk = [0u8; 32];
        identity_pk[0] = 1;
        assert!(verify_strict(&identity_pk, b"", &sig1).is_err());
    }

    #[test]
    fn rejects_non_canonical_y_negative_zero_x_and_small_order_r() {
        let valid_pk: [u8; 32] =
            decode_hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let valid_sig: [u8; 64] = decode_hex(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
             5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        );

        // 1. Non-canonical y >= p (y = p = 2^255 - 19 = 0x7fff...ffed) -> rejected!
        let mut y_eq_p = [0xffu8; 32];
        y_eq_p[0] = 0xed;
        y_eq_p[31] = 0x7f;
        assert!(ExtPoint::from_bytes_canonical(&y_eq_p).is_none());
        let mut sig_bad_y = valid_sig;
        sig_bad_y[..32].copy_from_slice(&y_eq_p);
        assert!(verify_strict(&valid_pk, b"", &sig_bad_y).is_err());

        // Also y = p + 1 -> rejected!
        let mut y_gt_p = y_eq_p;
        y_gt_p[0] = 0xee;
        assert!(ExtPoint::from_bytes_canonical(&y_gt_p).is_none());

        // 2. Non-canonical sign bit when x == 0 (both (0, 1) and (0, -1) with sign=1) -> rejected!
        let mut neg_zero_identity = [0u8; 32];
        neg_zero_identity[0] = 0x01;
        neg_zero_identity[31] = 0x80;
        assert!(ExtPoint::from_bytes_canonical(&neg_zero_identity).is_none());
        let mut sig_neg_zero = valid_sig;
        sig_neg_zero[..32].copy_from_slice(&neg_zero_identity);
        assert!(verify_strict(&valid_pk, b"", &sig_neg_zero).is_err());

        let mut neg_zero_order2 = [0xffu8; 32];
        neg_zero_order2[0] = 0xec; // p - 1 = -1 mod p
        neg_zero_order2[31] = 0xff; // sign bit = 1
        assert!(ExtPoint::from_bytes_canonical(&neg_zero_order2).is_none());

        // 3. Small-order R (canonical identity point and order-2 point) -> rejected specifically
        //    as small-order R!
        let mut r_identity = [0u8; 32];
        r_identity[0] = 0x01;
        let mut sig_small_r_id = valid_sig;
        sig_small_r_id[..32].copy_from_slice(&r_identity);
        assert_eq!(
            verify_strict(&valid_pk, b"", &sig_small_r_id),
            Err("small-order Ed25519 signature R point rejected")
        );

        let mut r_order2 = [0xffu8; 32];
        r_order2[0] = 0xec;
        r_order2[31] = 0x7f;
        let mut sig_small_r_o2 = valid_sig;
        sig_small_r_o2[..32].copy_from_slice(&r_order2);
        assert_eq!(
            verify_strict(&valid_pk, b"", &sig_small_r_o2),
            Err("small-order Ed25519 signature R point rejected")
        );

        // Order-8 small-order point (standard Ed25519 low-order torsion point) -> rejected!
        let r_order8: [u8; 32] =
            decode_hex("c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a");
        let mut sig_small_r_o8 = valid_sig;
        sig_small_r_o8[..32].copy_from_slice(&r_order8);
        assert_eq!(
            verify_strict(&valid_pk, b"", &sig_small_r_o8),
            Err("small-order Ed25519 signature R point rejected")
        );
    }
}
