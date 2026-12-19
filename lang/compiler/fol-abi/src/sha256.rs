//! SHA-256, for release-archive checksums.
//!
//! `digest` elsewhere in this crate is FNV-64, which is right for the identity
//! comparisons it does -- cheap, and only ever compared against a value this
//! same code produced. A release checksum is a different job: it is published
//! for someone else to verify against, and it has to be a hash they already
//! have a tool for and that nobody can collide on purpose.
//!
//! Written out rather than taken as a dependency for the same reason the JSON
//! and TOML readers in this crate are: `fol-abi` may depend on `fol-types` and
//! nothing else, which `tests/crate_graph.rs` enforces. FIPS 180-4 is short and
//! fully specified, and the known-answer vectors below are the proof.

const ROUND_CONSTANTS: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const INITIAL_STATE: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

/// Format a raw 32-byte SHA-256 digest as lowercase hex.
pub fn format_sha256_hex(digest: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Incremental streaming SHA-256 hasher with zero heap allocations.
pub struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_bytes: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Self {
            state: INITIAL_STATE,
            buffer: [0u8; 64],
            buffer_len: 0,
            total_bytes: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);
        if self.buffer_len > 0 {
            let take = (64 - self.buffer_len).min(data.len());
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&data[..take]);
            self.buffer_len += take;
            data = &data[take..];
            if self.buffer_len == 64 {
                compress(&mut self.state, &self.buffer);
                self.buffer_len = 0;
            }
        }
        let mut chunks = data.chunks_exact(64);
        for chunk in &mut chunks {
            compress(&mut self.state, chunk);
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            self.buffer[..rem.len()].copy_from_slice(rem);
            self.buffer_len = rem.len();
        }
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let bit_length = self.total_bytes.wrapping_mul(8);
        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;
        if self.buffer_len > 56 {
            self.buffer[self.buffer_len..64].fill(0);
            compress(&mut self.state, &self.buffer);
            self.buffer_len = 0;
        }
        self.buffer[self.buffer_len..56].fill(0);
        self.buffer[56..64].copy_from_slice(&bit_length.to_be_bytes());
        compress(&mut self.state, &self.buffer);

        let mut out = [0u8; 32];
        for (index, word) in self.state.iter().enumerate() {
            out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

/// The SHA-256 of `bytes`, lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    format_sha256_hex(&sha256(bytes))
}

/// The raw 32-byte SHA-256 of `bytes`.
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize()
}

/// Stream-hash a file in fixed-size chunks without loading it all into memory.
pub fn sha256_file(path: &std::path::Path) -> std::io::Result<[u8; 32]> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize())
}

/// Stream-hash a file as lowercase hex.
pub fn sha256_file_hex(path: &std::path::Path) -> std::io::Result<String> {
    Ok(format_sha256_hex(&sha256_file(path)?))
}

fn compress(state: &mut [u32; 8], block: &[u8]) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("sha")
            && std::arch::is_x86_feature_detected!("sse4.1")
        {
            unsafe { compress_x86_shani(state, block) };
            return;
        }
    }
    compress_scalar(state, block);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sha", enable = "sse4.1")]
unsafe fn compress_x86_shani(state: &mut [u32; 8], block: &[u8]) {
    use core::arch::x86_64::*;

    let shuf_mask = _mm_set_epi64x(0x0c0d_0e0f_0809_0a0b, 0x0405_0607_0001_0203);
    let tmp0 = _mm_loadu_si128(state.as_ptr() as *const __m128i);
    let tmp1 = _mm_loadu_si128(state.as_ptr().add(4) as *const __m128i);
    let mut state0 = _mm_shuffle_epi32::<0xB1>(tmp0);
    let mut state1 = _mm_shuffle_epi32::<0x1B>(tmp1);
    let mut abef = _mm_alignr_epi8::<8>(state0, state1);
    let mut cdgh = _mm_blend_epi16::<0xF0>(state1, state0);
    let abef_save = abef;
    let cdgh_save = cdgh;

    macro_rules! load_msg {
        ($ptr:expr, $off:expr) => {
            _mm_shuffle_epi8(_mm_loadu_si128($ptr.add($off) as *const __m128i), shuf_mask)
        };
    }
    macro_rules! round4 {
        ($k:expr, $m:expr) => {{
            let msg = _mm_add_epi32(
                $m,
                _mm_loadu_si128(ROUND_CONSTANTS.as_ptr().add($k) as *const __m128i),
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

    let ptr = block.as_ptr();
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
    state0 = _mm_shuffle_epi32::<0x1B>(abef);
    state1 = _mm_shuffle_epi32::<0xB1>(cdgh);
    let out0 = _mm_blend_epi16::<0xF0>(state0, state1);
    let out1 = _mm_alignr_epi8::<8>(state1, state0);
    _mm_storeu_si128(state.as_mut_ptr() as *mut __m128i, out0);
    _mm_storeu_si128(state.as_mut_ptr().add(4) as *mut __m128i, out1);
}

fn compress_scalar(state: &mut [u32; 8], block: &[u8]) {
    let mut schedule = [0u32; 64];
    for (index, word) in block.chunks_exact(4).enumerate() {
        schedule[index] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
    }
    for index in 16..64 {
        let s0 = schedule[index - 15].rotate_right(7)
            ^ schedule[index - 15].rotate_right(18)
            ^ (schedule[index - 15] >> 3);
        let s1 = schedule[index - 2].rotate_right(17)
            ^ schedule[index - 2].rotate_right(19)
            ^ (schedule[index - 2] >> 10);
        schedule[index] = schedule[index - 16]
            .wrapping_add(s0)
            .wrapping_add(schedule[index - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for index in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let choose = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(choose)
            .wrapping_add(ROUND_CONSTANTS[index])
            .wrapping_add(schedule[index]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let majority = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(majority);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *slot = slot.wrapping_add(value);
    }
}

#[cfg(test)]
mod tests {
    use super::sha256_hex;

    /// The FIPS 180-4 and NESSIE known-answer vectors.
    ///
    /// A hash implementation that is wrong in a way its own round trip cannot
    /// see is the whole hazard here, so nothing below is self-generated.
    #[test]
    fn matches_the_published_vectors() {
        for (input, expected) in [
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
        ] {
            assert_eq!(sha256_hex(input.as_bytes()), expected, "for {input:?}");
        }
    }

    /// The multi-block path, and the length encoding that goes with it.
    #[test]
    fn matches_the_million_a_vector() {
        let input = vec![b'a'; 1_000_000];
        assert_eq!(
            sha256_hex(&input),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    /// Every padding remainder, including the one that needs a whole extra
    /// block. An off-by-one here is invisible for most inputs.
    #[test]
    fn every_padding_boundary_is_correct() {
        // Lengths 55, 56, and 64 are the three interesting cases: the last
        // that fits, the first that does not, and an exact block.
        for (length, expected) in [
            (
                55,
                "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318",
            ),
            (
                56,
                "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a",
            ),
            (
                64,
                "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb",
            ),
        ] {
            let input = vec![b'a'; length];
            assert_eq!(sha256_hex(&input), expected, "for {length} bytes");
        }
    }
}
