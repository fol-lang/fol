//! Hosted hardware-accelerated SHA-256, CRC-32, FNV-1a, hex, and Base64 kernels.

use crate::memo::FolStr;
use crate::value::FolInt;

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const SHA256_IV: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

#[inline]
fn sha256_compress_blocks(state: &mut [u32; 8], blocks: &[u8]) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("sha")
            && std::arch::is_x86_feature_detected!("sse4.1")
        {
            unsafe { sha256_compress_x86_shani(state, blocks) };
            return;
        }
    }
    for block in blocks.chunks_exact(64) {
        sha256_compress_scalar(state, block);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sha", enable = "sse4.1")]
unsafe fn sha256_compress_x86_shani(state: &mut [u32; 8], blocks: &[u8]) {
    use core::arch::x86_64::*;

    let shuf_mask = _mm_set_epi64x(0x0c0d_0e0f_0809_0a0b, 0x0405_0607_0001_0203);
    let tmp0 = _mm_loadu_si128(state.as_ptr() as *const __m128i);
    let tmp1 = _mm_loadu_si128(state.as_ptr().add(4) as *const __m128i);
    let mut state0 = _mm_shuffle_epi32::<0xB1>(tmp0);
    let mut state1 = _mm_shuffle_epi32::<0x1B>(tmp1);
    let mut abef = _mm_alignr_epi8::<8>(state0, state1);
    let mut cdgh = _mm_blend_epi16::<0xF0>(state1, state0);

    macro_rules! load_msg {
        ($ptr:expr, $off:expr) => {
            _mm_shuffle_epi8(_mm_loadu_si128($ptr.add($off) as *const __m128i), shuf_mask)
        };
    }

    macro_rules! round4 {
        ($k:expr, $m:expr) => {{
            let msg = _mm_add_epi32(
                $m,
                _mm_loadu_si128(SHA256_K.as_ptr().add($k) as *const __m128i),
            );
            cdgh = _mm_sha256rnds2_epu32(cdgh, abef, msg);
            let msg = _mm_shuffle_epi32::<0x0E>(msg);
            abef = _mm_sha256rnds2_epu32(abef, cdgh, msg);
        }};
    }

    macro_rules! schedule {
        ($m0:expr, $m1:expr, $m2:expr, $m3:expr) => {{
            let t = _mm_alignr_epi8::<4>($m3, $m2);
            $m0 = _mm_add_epi32(_mm_sha256msg1_epu32($m0, $m1), t);
            $m0 = _mm_sha256msg2_epu32($m0, $m3);
        }};
    }

    for block in blocks.chunks_exact(64) {
        let ptr = block.as_ptr();
        let abef_save = abef;
        let cdgh_save = cdgh;

        let mut msg0 = load_msg!(ptr, 0);
        let mut msg1 = load_msg!(ptr, 16);
        let mut msg2 = load_msg!(ptr, 32);
        let mut msg3 = load_msg!(ptr, 48);

        round4!(0, msg0);
        round4!(4, msg1);
        schedule!(msg0, msg1, msg2, msg3);
        round4!(8, msg2);
        schedule!(msg1, msg2, msg3, msg0);
        round4!(12, msg3);
        schedule!(msg2, msg3, msg0, msg1);

        round4!(16, msg0);
        schedule!(msg3, msg0, msg1, msg2);
        round4!(20, msg1);
        schedule!(msg0, msg1, msg2, msg3);
        round4!(24, msg2);
        schedule!(msg1, msg2, msg3, msg0);
        round4!(28, msg3);
        schedule!(msg2, msg3, msg0, msg1);

        round4!(32, msg0);
        schedule!(msg3, msg0, msg1, msg2);
        round4!(36, msg1);
        schedule!(msg0, msg1, msg2, msg3);
        round4!(40, msg2);
        schedule!(msg1, msg2, msg3, msg0);
        round4!(44, msg3);
        schedule!(msg2, msg3, msg0, msg1);

        round4!(48, msg0);
        schedule!(msg3, msg0, msg1, msg2);
        round4!(52, msg1);
        round4!(56, msg2);
        round4!(60, msg3);

        abef = _mm_add_epi32(abef, abef_save);
        cdgh = _mm_add_epi32(cdgh, cdgh_save);
    }

    state0 = _mm_shuffle_epi32::<0x1B>(abef);
    state1 = _mm_shuffle_epi32::<0xB1>(cdgh);
    let out0 = _mm_blend_epi16::<0xF0>(state0, state1);
    let out1 = _mm_alignr_epi8::<8>(state1, state0);
    _mm_storeu_si128(state.as_mut_ptr() as *mut __m128i, out0);
    _mm_storeu_si128(state.as_mut_ptr().add(4) as *mut __m128i, out1);
}

#[inline]
fn sha256_compress_scalar(state: &mut [u32; 8], block: &[u8]) {
    let mut w = [0u32; 64];
    for (i, chunk) in block.chunks_exact(4).enumerate() {
        w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let t1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);
        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

#[inline]
pub fn fast_sha256_bytes_hex(data: &[u8]) -> FolStr {
    let mut state = SHA256_IV;
    let full_len = data.len() & !63;
    if full_len > 0 {
        sha256_compress_blocks(&mut state, &data[..full_len]);
    }
    let rem = &data[full_len..];
    let mut tail = [0u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    let pad_len = if rem.len() < 56 { 64 } else { 128 };
    let bit_len = (data.len() as u64).wrapping_mul(8);
    tail[pad_len - 8..pad_len].copy_from_slice(&bit_len.to_be_bytes());
    sha256_compress_blocks(&mut state, &tail[..pad_len]);

    let mut raw = [0u8; 32];
    for (i, &word) in state.iter().enumerate() {
        raw[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    fast_hex_encode(&raw)
}

#[inline]
pub fn fast_fnv1a_32(data: &[u8]) -> FolInt {
    let mut hash: u32 = 2166136261;
    for &b in data {
        hash ^= b as u32;
        hash = hash.wrapping_mul(16777619);
    }
    hash as FolInt
}

const fn build_crc32_tables() -> [[u32; 256]; 8] {
    let mut tables = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut b = 0;
        while b < 8 {
            c = if (c & 1) != 0 {
                (c >> 1) ^ 0xedb8_8320
            } else {
                c >> 1
            };
            b += 1;
        }
        tables[0][i] = c;
        i += 1;
    }
    let mut t = 1;
    while t < 8 {
        let mut j = 0;
        while j < 256 {
            let prev = tables[t - 1][j];
            tables[t][j] = (prev >> 8) ^ tables[0][(prev & 0xff) as usize];
            j += 1;
        }
        t += 1;
    }
    tables
}

static CRC32_TABLES: [[u32; 256]; 8] = build_crc32_tables();

#[inline]
pub fn fast_crc32(data: &[u8]) -> FolInt {
    let mut crc: u32 = 0xffff_ffff;
    let mut chunks = data.chunks_exact(8);
    for chunk in &mut chunks {
        let lo = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) ^ crc;
        let hi = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        crc = CRC32_TABLES[7][(lo & 0xff) as usize]
            ^ CRC32_TABLES[6][((lo >> 8) & 0xff) as usize]
            ^ CRC32_TABLES[5][((lo >> 16) & 0xff) as usize]
            ^ CRC32_TABLES[4][(lo >> 24) as usize]
            ^ CRC32_TABLES[3][(hi & 0xff) as usize]
            ^ CRC32_TABLES[2][((hi >> 8) & 0xff) as usize]
            ^ CRC32_TABLES[1][((hi >> 16) & 0xff) as usize]
            ^ CRC32_TABLES[0][(hi >> 24) as usize];
    }
    for &b in chunks.remainder() {
        crc = (crc >> 8) ^ CRC32_TABLES[0][((crc ^ b as u32) & 0xff) as usize];
    }
    (crc ^ 0xffff_ffff) as FolInt
}

#[inline]
pub fn fast_crc32_hex(data: &[u8]) -> FolStr {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let v = fast_crc32(data) as u32;
    let buf = [
        HEX[((v >> 28) & 0xf) as usize],
        HEX[((v >> 24) & 0xf) as usize],
        HEX[((v >> 20) & 0xf) as usize],
        HEX[((v >> 16) & 0xf) as usize],
        HEX[((v >> 12) & 0xf) as usize],
        HEX[((v >> 8) & 0xf) as usize],
        HEX[((v >> 4) & 0xf) as usize],
        HEX[(v & 0xf) as usize],
    ];
    FolStr::from_slice(unsafe { core::str::from_utf8_unchecked(&buf) })
}

#[inline]
fn hex_encode_into(src: &[u8], dst: &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    {
        if src.len() >= 16 && std::arch::is_x86_feature_detected!("avx2") {
            unsafe { hex_encode_avx2(src, dst) };
            return;
        }
        if src.len() >= 16 && std::arch::is_x86_feature_detected!("ssse3") {
            unsafe { hex_encode_ssse3(src, dst) };
            return;
        }
    }
    hex_encode_scalar(src, dst);
}

#[inline]
fn hex_encode_scalar(src: &[u8], dst: &mut [u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for (i, &b) in src.iter().enumerate() {
        dst[i * 2] = HEX[(b >> 4) as usize];
        dst[i * 2 + 1] = HEX[(b & 0xf) as usize];
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn hex_encode_avx2(src: &[u8], dst: &mut [u8]) {
    use core::arch::x86_64::*;
    let lut = _mm256_broadcastsi128_si256(_mm_loadu_si128(
        b"0123456789abcdef".as_ptr() as *const __m128i
    ));
    let mask = _mm256_set1_epi8(0x0f);
    let mut i = 0usize;
    while i + 16 <= src.len() {
        let inp = _mm_loadu_si128(src.as_ptr().add(i) as *const __m128i);
        let wide = _mm256_cvtepu8_epi16(inp);
        let lo_nib = _mm256_and_si256(wide, mask);
        let hi_nib = _mm256_and_si256(_mm256_srli_epi16::<4>(wide), mask);
        let interleaved = _mm256_or_si256(hi_nib, _mm256_slli_epi16::<8>(lo_nib));
        let ascii = _mm256_shuffle_epi8(lut, interleaved);
        _mm256_storeu_si256(dst.as_mut_ptr().add(i * 2) as *mut __m256i, ascii);
        i += 16;
    }
    hex_encode_scalar(&src[i..], &mut dst[i * 2..]);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn hex_encode_ssse3(src: &[u8], dst: &mut [u8]) {
    use core::arch::x86_64::*;
    let lut = _mm_loadu_si128(b"0123456789abcdef".as_ptr() as *const __m128i);
    let mask = _mm_set1_epi8(0x0f);
    let mut i = 0usize;
    while i + 16 <= src.len() {
        let inp = _mm_loadu_si128(src.as_ptr().add(i) as *const __m128i);
        let hi = _mm_and_si128(_mm_srli_epi16::<4>(inp), mask);
        let lo = _mm_and_si128(inp, mask);
        let first = _mm_shuffle_epi8(lut, _mm_unpacklo_epi8(hi, lo));
        let second = _mm_shuffle_epi8(lut, _mm_unpackhi_epi8(hi, lo));
        _mm_storeu_si128(dst.as_mut_ptr().add(i * 2) as *mut __m128i, first);
        _mm_storeu_si128(dst.as_mut_ptr().add(i * 2 + 16) as *mut __m128i, second);
        i += 16;
    }
    hex_encode_scalar(&src[i..], &mut dst[i * 2..]);
}

#[inline]
pub fn fast_hex_encode(src: &[u8]) -> FolStr {
    let out_len = src.len() * 2;
    if out_len <= 23 {
        let mut buf = [0u8; 23];
        hex_encode_scalar(src, &mut buf[..out_len]);
        return FolStr::from_slice(unsafe { core::str::from_utf8_unchecked(&buf[..out_len]) });
    }
    let mut out = vec![0u8; out_len];
    hex_encode_into(src, &mut out);
    FolStr::new(unsafe { String::from_utf8_unchecked(out) })
}

const fn build_hex_decode_table() -> [u8; 256] {
    let mut t = [0xffu8; 256];
    let mut i = 0;
    while i < 10 {
        t[(b'0' as usize) + i] = i as u8;
        i += 1;
    }
    let mut j = 0;
    while j < 6 {
        t[(b'a' as usize) + j] = (10 + j) as u8;
        t[(b'A' as usize) + j] = (10 + j) as u8;
        j += 1;
    }
    t
}

static HEX_DEC: [u8; 256] = build_hex_decode_table();

#[inline]
pub fn fast_hex_decode(src: &[u8]) -> FolStr {
    if (src.len() & 1) != 0 {
        return FolStr::from_static("");
    }
    let out_len = src.len() / 2;
    if out_len <= 23 {
        let mut buf = [0u8; 23];
        for i in 0..out_len {
            let hi = HEX_DEC[src[i * 2] as usize];
            let lo = HEX_DEC[src[i * 2 + 1] as usize];
            if (hi | lo) >= 16 {
                return FolStr::from_static("");
            }
            buf[i] = (hi << 4) | lo;
        }
        return match core::str::from_utf8(&buf[..out_len]) {
            Ok(s) => FolStr::from_slice(s),
            Err(_) => FolStr::from_static(""),
        };
    }
    let mut out = Vec::with_capacity(out_len);
    for pair in src.chunks_exact(2) {
        let hi = HEX_DEC[pair[0] as usize];
        let lo = HEX_DEC[pair[1] as usize];
        if (hi | lo) >= 16 {
            return FolStr::from_static("");
        }
        out.push((hi << 4) | lo);
    }
    match String::from_utf8(out) {
        Ok(s) => FolStr::new(s),
        Err(_) => FolStr::from_static(""),
    }
}

const B64_ENC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[inline]
pub fn fast_base64_encode(src: &[u8]) -> FolStr {
    if src.is_empty() {
        return FolStr::from_static("");
    }
    let out_len = src.len().div_ceil(3) * 4;
    let mut out = vec![0u8; out_len];
    let mut si = 0usize;
    let mut di = 0usize;
    while si + 3 <= src.len() {
        let v = ((src[si] as u32) << 16) | ((src[si + 1] as u32) << 8) | (src[si + 2] as u32);
        out[di] = B64_ENC[((v >> 18) & 63) as usize];
        out[di + 1] = B64_ENC[((v >> 12) & 63) as usize];
        out[di + 2] = B64_ENC[((v >> 6) & 63) as usize];
        out[di + 3] = B64_ENC[(v & 63) as usize];
        si += 3;
        di += 4;
    }
    let rem = src.len() - si;
    if rem == 1 {
        let v = (src[si] as u32) << 16;
        out[di] = B64_ENC[((v >> 18) & 63) as usize];
        out[di + 1] = B64_ENC[((v >> 12) & 63) as usize];
        out[di + 2] = b'=';
        out[di + 3] = b'=';
    } else if rem == 2 {
        let v = ((src[si] as u32) << 16) | ((src[si + 1] as u32) << 8);
        out[di] = B64_ENC[((v >> 18) & 63) as usize];
        out[di + 1] = B64_ENC[((v >> 12) & 63) as usize];
        out[di + 2] = B64_ENC[((v >> 6) & 63) as usize];
        out[di + 3] = b'=';
    }
    if out_len <= 23 {
        return FolStr::from_slice(unsafe { core::str::from_utf8_unchecked(&out) });
    }
    FolStr::new(unsafe { String::from_utf8_unchecked(out) })
}

const fn build_b64_decode_table() -> [u8; 256] {
    let mut t = [0xffu8; 256];
    let mut i = 0;
    while i < 26 {
        t[(b'A' as usize) + i] = i as u8;
        t[(b'a' as usize) + i] = (26 + i) as u8;
        i += 1;
    }
    let mut d = 0;
    while d < 10 {
        t[(b'0' as usize) + d] = (52 + d) as u8;
        d += 1;
    }
    t[b'+' as usize] = 62;
    t[b'/' as usize] = 63;
    t
}

static B64_DEC: [u8; 256] = build_b64_decode_table();

#[inline]
pub fn fast_base64_decode(src: &[u8]) -> FolStr {
    let total = src.len();
    if total == 0 || (total & 3) != 0 {
        return FolStr::from_static("");
    }
    let mut pad = 0usize;
    if src[total - 1] == b'=' {
        pad = 1;
        if src[total - 2] == b'=' {
            pad = 2;
        }
    }
    let data_len = total - pad;
    let mut out = Vec::with_capacity((total / 4) * 3);
    let mut i = 0usize;
    while i < total {
        let mut packed = 0u32;
        let mut have = 0usize;
        for j in 0..4 {
            let val = if i + j < data_len {
                let v = B64_DEC[src[i + j] as usize];
                if v == 0xff {
                    return FolStr::from_static("");
                }
                have += 1;
                v as u32
            } else {
                0
            };
            packed = (packed << 6) | val;
        }
        if have < 2 {
            return FolStr::from_static("");
        }
        out.push(((packed >> 16) & 0xff) as u8);
        if have > 2 {
            out.push(((packed >> 8) & 0xff) as u8);
        }
        if have > 3 {
            out.push((packed & 0xff) as u8);
        }
        i += 4;
    }
    match String::from_utf8(out) {
        Ok(s) => FolStr::new(s),
        Err(_) => FolStr::from_static(""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_answer_vectors_and_scalar_parity() {
        let vectors = [
            (
                "",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                "abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
        ];
        for (input, expected) in vectors {
            assert_eq!(fast_sha256_bytes_hex(input.as_bytes()).as_str(), expected);
        }
        for len in [0, 1, 55, 56, 63, 64, 65, 119, 120, 128, 257] {
            let data: Vec<u8> = (0..len).map(|i| ((i * 29 + 7) & 0xff) as u8).collect();
            let got = fast_sha256_bytes_hex(&data);
            let mut state = SHA256_IV;
            let full = data.len() & !63;
            for b in data[..full].chunks_exact(64) {
                sha256_compress_scalar(&mut state, b);
            }
            let rem = &data[full..];
            let mut tail = [0u8; 128];
            tail[..rem.len()].copy_from_slice(rem);
            tail[rem.len()] = 0x80;
            let pad_len = if rem.len() < 56 { 64 } else { 128 };
            tail[pad_len - 8..pad_len].copy_from_slice(&((data.len() as u64) * 8).to_be_bytes());
            for b in tail[..pad_len].chunks_exact(64) {
                sha256_compress_scalar(&mut state, b);
            }
            let mut raw = [0u8; 32];
            for (i, &w) in state.iter().enumerate() {
                raw[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
            }
            let mut want = vec![0u8; 64];
            hex_encode_scalar(&raw, &mut want);
            assert_eq!(
                got.as_str(),
                core::str::from_utf8(&want).unwrap(),
                "len={len}"
            );
        }
    }

    #[test]
    fn crc32_hex_base64_and_fnv1a_match_specs() {
        assert_eq!(fast_crc32(b""), 0);
        assert_eq!(fast_crc32_hex(b"").as_str(), "00000000");
        assert_eq!(fast_crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(fast_crc32_hex(b"123456789").as_str(), "cbf43926");
        assert_eq!(fast_hex_encode(b"").as_str(), "");
        assert_eq!(fast_hex_encode(b"Hi").as_str(), "4869");
        assert_eq!(fast_hex_decode(b"4869").as_str(), "Hi");
        assert_eq!(fast_hex_encode("café".as_bytes()).as_str(), "636166c3a9");
        assert_eq!(fast_hex_decode(b"636166c3a9").as_str(), "café");
        assert_eq!(fast_hex_decode(b"123").as_str(), "");
        let long_msg = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ!!";
        let enc_hex = fast_hex_encode(long_msg);
        assert_eq!(
            fast_hex_decode(enc_hex.as_str().as_bytes()).as_str(),
            core::str::from_utf8(long_msg).unwrap()
        );
        let enc_b64 = fast_base64_encode(long_msg);
        assert_eq!(
            fast_base64_decode(enc_b64.as_str().as_bytes()).as_str(),
            core::str::from_utf8(long_msg).unwrap()
        );
        assert_eq!(fast_fnv1a_32(b""), 2166136261);
    }
}
