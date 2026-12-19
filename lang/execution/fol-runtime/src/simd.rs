//! Hosted SIMD kernels using `core::arch` with scalar fallbacks.

#[inline]
pub(crate) fn ascii_prefix_len(bytes: &[u8]) -> usize {
    #[cfg(target_arch = "x86_64")]
    {
        if bytes.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
            return unsafe { ascii_prefix_len_avx2(bytes) };
        }
        if bytes.len() >= 16 {
            return unsafe { ascii_prefix_len_sse2(bytes) };
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        if bytes.len() >= 16 {
            return unsafe { ascii_prefix_len_neon(bytes) };
        }
    }
    ascii_prefix_len_scalar(bytes)
}

#[inline]
pub(crate) fn is_ascii_simd(bytes: &[u8]) -> bool {
    ascii_prefix_len(bytes) == bytes.len()
}

#[inline]
fn ascii_prefix_len_scalar(bytes: &[u8]) -> usize {
    let mut i = 0;
    while i + 8 <= bytes.len() {
        let word = u64::from_ne_bytes(bytes[i..i + 8].try_into().unwrap());
        if (word & 0x8080_8080_8080_8080) != 0 {
            break;
        }
        i += 8;
    }
    while i < bytes.len() && bytes[i] < 0x80 {
        i += 1;
    }
    i
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn ascii_prefix_len_avx2(bytes: &[u8]) -> usize {
    use core::arch::x86_64::*;
    let mut i = 0;
    let ptr = bytes.as_ptr();
    while i + 32 <= bytes.len() {
        let chunk = _mm256_loadu_si256(ptr.add(i) as *const __m256i);
        let mask = _mm256_movemask_epi8(chunk) as u32;
        if mask != 0 {
            return i + mask.trailing_zeros() as usize;
        }
        i += 32;
    }
    i + ascii_prefix_len_sse2(&bytes[i..])
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn ascii_prefix_len_sse2(bytes: &[u8]) -> usize {
    use core::arch::x86_64::*;
    let mut i = 0;
    let ptr = bytes.as_ptr();
    while i + 16 <= bytes.len() {
        let chunk = _mm_loadu_si128(ptr.add(i) as *const __m128i);
        let mask = _mm_movemask_epi8(chunk) as u32;
        if mask != 0 {
            return i + mask.trailing_zeros() as usize;
        }
        i += 16;
    }
    i + ascii_prefix_len_scalar(&bytes[i..])
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn ascii_prefix_len_neon(bytes: &[u8]) -> usize {
    use core::arch::aarch64::*;
    let mut i = 0;
    let ptr = bytes.as_ptr();
    let high = vdupq_n_u8(0x80);
    while i + 16 <= bytes.len() {
        let chunk = vld1q_u8(ptr.add(i));
        if vmaxvq_u8(vandq_u8(chunk, high)) != 0 {
            break;
        }
        i += 16;
    }
    i + ascii_prefix_len_scalar(&bytes[i..])
}

/// Counts UTF-8 scalar values in valid UTF-8 by counting non-continuation bytes (`(b as i8) >= -64`).
#[inline]
pub(crate) fn count_utf8_chars(bytes: &[u8]) -> usize {
    #[cfg(target_arch = "x86_64")]
    {
        if bytes.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
            return unsafe { count_utf8_chars_avx2(bytes) };
        }
        if bytes.len() >= 16 {
            return unsafe { count_utf8_chars_sse2(bytes) };
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        if bytes.len() >= 16 {
            return unsafe { count_utf8_chars_neon(bytes) };
        }
    }
    count_utf8_chars_scalar(bytes)
}

#[inline]
fn count_utf8_chars_scalar(bytes: &[u8]) -> usize {
    let mut count = 0usize;
    for &b in bytes {
        count += ((b as i8) >= -64) as usize;
    }
    count
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn count_utf8_chars_avx2(bytes: &[u8]) -> usize {
    use core::arch::x86_64::*;
    let mut i = 0usize;
    let mut total = 0usize;
    let ptr = bytes.as_ptr();
    let thresh = _mm256_set1_epi8(-65);
    while i + 32 <= bytes.len() {
        let chunk = _mm256_loadu_si256(ptr.add(i) as *const __m256i);
        let cmp = _mm256_cmpgt_epi8(chunk, thresh);
        let mask = _mm256_movemask_epi8(cmp) as u32;
        total += mask.count_ones() as usize;
        i += 32;
    }
    total + count_utf8_chars_sse2(&bytes[i..])
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn count_utf8_chars_sse2(bytes: &[u8]) -> usize {
    use core::arch::x86_64::*;
    let mut i = 0usize;
    let mut total = 0usize;
    let ptr = bytes.as_ptr();
    let thresh = _mm_set1_epi8(-65);
    while i + 16 <= bytes.len() {
        let chunk = _mm_loadu_si128(ptr.add(i) as *const __m128i);
        let cmp = _mm_cmpgt_epi8(chunk, thresh);
        let mask = _mm_movemask_epi8(cmp) as u32;
        total += mask.count_ones() as usize;
        i += 16;
    }
    total + count_utf8_chars_scalar(&bytes[i..])
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn count_utf8_chars_neon(bytes: &[u8]) -> usize {
    use core::arch::aarch64::*;
    let mut i = 0usize;
    let mut total = 0usize;
    let ptr = bytes.as_ptr();
    let thresh = vdupq_n_s8(-65);
    let ones = vdupq_n_u8(1);
    while i + 16 <= bytes.len() {
        let chunk = vld1q_s8(ptr.add(i) as *const i8);
        let mask = vcgtq_s8(chunk, thresh);
        let bits = vandq_u8(mask, ones);
        total += vaddvq_u8(bits) as usize;
        i += 16;
    }
    total + count_utf8_chars_scalar(&bytes[i..])
}

/// Finds the byte offset of the `target_char`-th scalar value in valid UTF-8, or `None`.
#[inline]
pub(crate) fn utf8_char_byte_offset(bytes: &[u8], target_char: usize) -> Option<usize> {
    if target_char == 0 {
        return Some(0);
    }
    if target_char > bytes.len() {
        return None;
    }
    let mut offset = 0usize;
    let mut seen = 0usize;
    #[cfg(target_arch = "x86_64")]
    {
        if bytes.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
            let (off, cnt) = unsafe { skip_utf8_chars_avx2(bytes, target_char) };
            offset = off;
            seen = cnt;
        } else if bytes.len() >= 16 {
            let (off, cnt) = unsafe { skip_utf8_chars_sse2(bytes, target_char) };
            offset = off;
            seen = cnt;
        }
    }
    while offset < bytes.len() {
        if (bytes[offset] as i8) >= -64 {
            if seen == target_char {
                return Some(offset);
            }
            seen += 1;
        }
        offset += 1;
    }
    if seen == target_char {
        Some(bytes.len())
    } else {
        None
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn skip_utf8_chars_avx2(bytes: &[u8], target: usize) -> (usize, usize) {
    use core::arch::x86_64::*;
    let mut i = 0usize;
    let mut seen = 0usize;
    let ptr = bytes.as_ptr();
    let thresh = _mm256_set1_epi8(-65);
    while i + 32 <= bytes.len() {
        let chunk = _mm256_loadu_si256(ptr.add(i) as *const __m256i);
        let mask = _mm256_movemask_epi8(_mm256_cmpgt_epi8(chunk, thresh)) as u32;
        let cnt = mask.count_ones() as usize;
        if seen + cnt > target {
            break;
        }
        seen += cnt;
        i += 32;
    }
    (i, seen)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn skip_utf8_chars_sse2(bytes: &[u8], target: usize) -> (usize, usize) {
    use core::arch::x86_64::*;
    let mut i = 0usize;
    let mut seen = 0usize;
    let ptr = bytes.as_ptr();
    let thresh = _mm_set1_epi8(-65);
    while i + 16 <= bytes.len() {
        let chunk = _mm_loadu_si128(ptr.add(i) as *const __m128i);
        let mask = _mm_movemask_epi8(_mm_cmpgt_epi8(chunk, thresh)) as u32;
        let cnt = mask.count_ones() as usize;
        if seen + cnt > target {
            break;
        }
        seen += cnt;
        i += 16;
    }
    (i, seen)
}

/// Counts printable ASCII bytes (`0x20..=0x7e`) in an ASCII slice.
#[inline]
pub(crate) fn ascii_printable_count(bytes: &[u8]) -> usize {
    #[cfg(target_arch = "x86_64")]
    {
        if bytes.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
            return unsafe { ascii_printable_count_avx2(bytes) };
        }
        if bytes.len() >= 16 {
            return unsafe { ascii_printable_count_sse2(bytes) };
        }
    }
    ascii_printable_count_scalar(bytes)
}

#[inline]
fn ascii_printable_count_scalar(bytes: &[u8]) -> usize {
    let mut cols = 0usize;
    for &b in bytes {
        cols += ((0x20..=0x7e).contains(&b)) as usize;
    }
    cols
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn ascii_printable_count_avx2(bytes: &[u8]) -> usize {
    use core::arch::x86_64::*;
    let mut i = 0usize;
    let mut total = 0usize;
    let ptr = bytes.as_ptr();
    let lo = _mm256_set1_epi8(0x1f);
    let hi = _mm256_set1_epi8(0x7f);
    while i + 32 <= bytes.len() {
        let chunk = _mm256_loadu_si256(ptr.add(i) as *const __m256i);
        let ge_lo = _mm256_cmpgt_epi8(chunk, lo);
        let lt_hi = _mm256_cmpgt_epi8(hi, chunk);
        let mask = _mm256_movemask_epi8(_mm256_and_si256(ge_lo, lt_hi)) as u32;
        total += mask.count_ones() as usize;
        i += 32;
    }
    total + ascii_printable_count_sse2(&bytes[i..])
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn ascii_printable_count_sse2(bytes: &[u8]) -> usize {
    use core::arch::x86_64::*;
    let mut i = 0usize;
    let mut total = 0usize;
    let ptr = bytes.as_ptr();
    let lo = _mm_set1_epi8(0x1f);
    let hi = _mm_set1_epi8(0x7f);
    while i + 16 <= bytes.len() {
        let chunk = _mm_loadu_si128(ptr.add(i) as *const __m128i);
        let ge_lo = _mm_cmpgt_epi8(chunk, lo);
        let lt_hi = _mm_cmpgt_epi8(hi, chunk);
        let mask = _mm_movemask_epi8(_mm_and_si128(ge_lo, lt_hi)) as u32;
        total += mask.count_ones() as usize;
        i += 16;
    }
    total + ascii_printable_count_scalar(&bytes[i..])
}

/// Converts ASCII bytes to upper or lower case into `dst` (same length as `src`).
#[inline]
pub(crate) fn ascii_change_case(src: &[u8], dst: &mut [u8], to_upper: bool) {
    debug_assert_eq!(src.len(), dst.len());
    #[cfg(target_arch = "x86_64")]
    {
        if src.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
            unsafe { ascii_change_case_avx2(src, dst, to_upper) };
            return;
        }
        if src.len() >= 16 {
            unsafe { ascii_change_case_sse2(src, dst, to_upper) };
            return;
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        if src.len() >= 16 {
            unsafe { ascii_change_case_neon(src, dst, to_upper) };
            return;
        }
    }
    ascii_change_case_scalar(src, dst, to_upper);
}

#[inline]
fn ascii_change_case_scalar(src: &[u8], dst: &mut [u8], to_upper: bool) {
    if to_upper {
        for (d, &s) in dst.iter_mut().zip(src.iter()) {
            *d = s.to_ascii_uppercase();
        }
    } else {
        for (d, &s) in dst.iter_mut().zip(src.iter()) {
            *d = s.to_ascii_lowercase();
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn ascii_change_case_avx2(src: &[u8], dst: &mut [u8], to_upper: bool) {
    use core::arch::x86_64::*;
    let mut i = 0usize;
    let sptr = src.as_ptr();
    let dptr = dst.as_mut_ptr();
    let lo = _mm256_set1_epi8(if to_upper {
        b'a' as i8 - 1
    } else {
        b'A' as i8 - 1
    });
    let hi = _mm256_set1_epi8(if to_upper {
        b'z' as i8 + 1
    } else {
        b'Z' as i8 + 1
    });
    let bit = _mm256_set1_epi8(0x20);
    while i + 32 <= src.len() {
        let v = _mm256_loadu_si256(sptr.add(i) as *const __m256i);
        let in_range = _mm256_and_si256(_mm256_cmpgt_epi8(v, lo), _mm256_cmpgt_epi8(hi, v));
        let out = _mm256_xor_si256(v, _mm256_and_si256(in_range, bit));
        _mm256_storeu_si256(dptr.add(i) as *mut __m256i, out);
        i += 32;
    }
    ascii_change_case_sse2(&src[i..], &mut dst[i..], to_upper);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn ascii_change_case_sse2(src: &[u8], dst: &mut [u8], to_upper: bool) {
    use core::arch::x86_64::*;
    let mut i = 0usize;
    let sptr = src.as_ptr();
    let dptr = dst.as_mut_ptr();
    let lo = _mm_set1_epi8(if to_upper {
        b'a' as i8 - 1
    } else {
        b'A' as i8 - 1
    });
    let hi = _mm_set1_epi8(if to_upper {
        b'z' as i8 + 1
    } else {
        b'Z' as i8 + 1
    });
    let bit = _mm_set1_epi8(0x20);
    while i + 16 <= src.len() {
        let v = _mm_loadu_si128(sptr.add(i) as *const __m128i);
        let in_range = _mm_and_si128(_mm_cmpgt_epi8(v, lo), _mm_cmpgt_epi8(hi, v));
        let out = _mm_xor_si128(v, _mm_and_si128(in_range, bit));
        _mm_storeu_si128(dptr.add(i) as *mut __m128i, out);
        i += 16;
    }
    ascii_change_case_scalar(&src[i..], &mut dst[i..], to_upper);
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn ascii_change_case_neon(src: &[u8], dst: &mut [u8], to_upper: bool) {
    use core::arch::aarch64::*;
    let mut i = 0usize;
    let sptr = src.as_ptr();
    let dptr = dst.as_mut_ptr();
    let lo = vdupq_n_u8(if to_upper { b'a' } else { b'A' });
    let hi = vdupq_n_u8(if to_upper { b'z' } else { b'Z' });
    let bit = vdupq_n_u8(0x20);
    while i + 16 <= src.len() {
        let v = vld1q_u8(sptr.add(i));
        let in_range = vandq_u8(vcgeq_u8(v, lo), vcleq_u8(v, hi));
        let out = veorq_u8(v, vandq_u8(in_range, bit));
        vst1q_u8(dptr.add(i), out);
        i += 16;
    }
    ascii_change_case_scalar(&src[i..], &mut dst[i..], to_upper);
}

/// Finds the first occurrence of `needle` inside `haystack` using SIMD first+last byte filtering.
#[inline]
pub(crate) fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let nlen = needle.len();
    if nlen == 0 {
        return Some(0);
    }
    if nlen > haystack.len() {
        return None;
    }
    if nlen == 1 {
        return find_byte(haystack, needle[0]);
    }
    #[cfg(target_arch = "x86_64")]
    {
        if haystack.len() >= 32 + nlen && std::arch::is_x86_feature_detected!("avx2") {
            return unsafe { find_subslice_avx2(haystack, needle) };
        }
        if haystack.len() >= 16 + nlen {
            return unsafe { find_subslice_sse2(haystack, needle) };
        }
    }
    find_subslice_scalar(haystack, needle)
}

#[inline]
pub(crate) fn find_byte(haystack: &[u8], byte: u8) -> Option<usize> {
    #[cfg(target_arch = "x86_64")]
    {
        if haystack.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
            return unsafe { find_byte_avx2(haystack, byte) };
        }
        if haystack.len() >= 16 {
            return unsafe { find_byte_sse2(haystack, byte) };
        }
    }
    haystack.iter().position(|&b| b == byte)
}

#[inline]
fn find_subslice_scalar(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > haystack.len() {
        return None;
    }
    let first = needle[0];
    let last = needle[needle.len() - 1];
    let last_off = needle.len() - 1;
    let end = haystack.len() - needle.len() + 1;
    let mut i = 0;
    while i < end {
        if haystack[i] == first
            && haystack[i + last_off] == last
            && &haystack[i..i + needle.len()] == needle
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn find_byte_avx2(haystack: &[u8], byte: u8) -> Option<usize> {
    use core::arch::x86_64::*;
    let mut i = 0usize;
    let ptr = haystack.as_ptr();
    let pat = _mm256_set1_epi8(byte as i8);
    while i + 32 <= haystack.len() {
        let chunk = _mm256_loadu_si256(ptr.add(i) as *const __m256i);
        let mask = _mm256_movemask_epi8(_mm256_cmpeq_epi8(chunk, pat)) as u32;
        if mask != 0 {
            return Some(i + mask.trailing_zeros() as usize);
        }
        i += 32;
    }
    find_byte_sse2(&haystack[i..], byte).map(|p| i + p)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn find_byte_sse2(haystack: &[u8], byte: u8) -> Option<usize> {
    use core::arch::x86_64::*;
    let mut i = 0usize;
    let ptr = haystack.as_ptr();
    let pat = _mm_set1_epi8(byte as i8);
    while i + 16 <= haystack.len() {
        let chunk = _mm_loadu_si128(ptr.add(i) as *const __m128i);
        let mask = _mm_movemask_epi8(_mm_cmpeq_epi8(chunk, pat)) as u32;
        if mask != 0 {
            return Some(i + mask.trailing_zeros() as usize);
        }
        i += 16;
    }
    haystack[i..].iter().position(|&b| b == byte).map(|p| i + p)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn find_subslice_avx2(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    use core::arch::x86_64::*;
    let nlen = needle.len();
    let last_off = nlen - 1;
    let first_vec = _mm256_set1_epi8(needle[0] as i8);
    let last_vec = _mm256_set1_epi8(needle[last_off] as i8);
    let ptr = haystack.as_ptr();
    let mut i = 0usize;
    while i + last_off + 32 <= haystack.len() {
        let b0 = _mm256_loadu_si256(ptr.add(i) as *const __m256i);
        let b1 = _mm256_loadu_si256(ptr.add(i + last_off) as *const __m256i);
        let eq = _mm256_and_si256(
            _mm256_cmpeq_epi8(b0, first_vec),
            _mm256_cmpeq_epi8(b1, last_vec),
        );
        let mut mask = _mm256_movemask_epi8(eq) as u32;
        while mask != 0 {
            let bit = mask.trailing_zeros() as usize;
            let pos = i + bit;
            if haystack[pos + 1..pos + last_off] == needle[1..last_off] {
                return Some(pos);
            }
            mask &= mask - 1;
        }
        i += 32;
    }
    find_subslice_scalar(&haystack[i..], needle).map(|p| i + p)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn find_subslice_sse2(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    use core::arch::x86_64::*;
    let nlen = needle.len();
    let last_off = nlen - 1;
    let first_vec = _mm_set1_epi8(needle[0] as i8);
    let last_vec = _mm_set1_epi8(needle[last_off] as i8);
    let ptr = haystack.as_ptr();
    let mut i = 0usize;
    while i + last_off + 16 <= haystack.len() {
        let b0 = _mm_loadu_si128(ptr.add(i) as *const __m128i);
        let b1 = _mm_loadu_si128(ptr.add(i + last_off) as *const __m128i);
        let eq = _mm_and_si128(_mm_cmpeq_epi8(b0, first_vec), _mm_cmpeq_epi8(b1, last_vec));
        let mut mask = _mm_movemask_epi8(eq) as u32;
        while mask != 0 {
            let bit = mask.trailing_zeros() as usize;
            let pos = i + bit;
            if haystack[pos + 1..pos + last_off] == needle[1..last_off] {
                return Some(pos);
            }
            mask &= mask - 1;
        }
        i += 16;
    }
    find_subslice_scalar(&haystack[i..], needle).map(|p| i + p)
}

/// Constant-time equality over equal-length byte slices using SIMD XOR+OR accumulation.
#[inline]
pub(crate) fn bytes_equal_ct(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    #[cfg(target_arch = "x86_64")]
    {
        if left.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
            return unsafe { bytes_equal_ct_avx2(left, right) };
        }
        if left.len() >= 16 {
            return unsafe { bytes_equal_ct_sse2(left, right) };
        }
    }
    let mut diff = 0u8;
    for (&l, &r) in left.iter().zip(right.iter()) {
        diff |= l ^ r;
    }
    core::hint::black_box(diff) == 0
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn bytes_equal_ct_avx2(left: &[u8], right: &[u8]) -> bool {
    use core::arch::x86_64::*;
    let mut i = 0usize;
    let mut acc = _mm256_setzero_si256();
    let lp = left.as_ptr();
    let rp = right.as_ptr();
    while i + 32 <= left.len() {
        let a = _mm256_loadu_si256(lp.add(i) as *const __m256i);
        let b = _mm256_loadu_si256(rp.add(i) as *const __m256i);
        acc = _mm256_or_si256(acc, _mm256_xor_si256(a, b));
        i += 32;
    }
    let mut diff = (_mm256_testz_si256(acc, acc) == 0) as u8;
    while i < left.len() {
        diff |= left[i] ^ right[i];
        i += 1;
    }
    core::hint::black_box(diff) == 0
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn bytes_equal_ct_sse2(left: &[u8], right: &[u8]) -> bool {
    use core::arch::x86_64::*;
    let mut i = 0usize;
    let mut acc = _mm_setzero_si128();
    let lp = left.as_ptr();
    let rp = right.as_ptr();
    while i + 16 <= left.len() {
        let a = _mm_loadu_si128(lp.add(i) as *const __m128i);
        let b = _mm_loadu_si128(rp.add(i) as *const __m128i);
        acc = _mm_or_si128(acc, _mm_xor_si128(a, b));
        i += 16;
    }
    let mask = _mm_movemask_epi8(_mm_cmpeq_epi8(acc, _mm_setzero_si128()));
    let mut diff = (mask != 0xffff) as u8;
    while i < left.len() {
        diff |= left[i] ^ right[i];
        i += 1;
    }
    core::hint::black_box(diff) == 0
}

/// Validates UTF-8 prefix using SIMD ASCII skipping before falling back to std UTF-8 validation.
#[inline]
pub(crate) fn utf8_valid_prefix_len(bytes: &[u8]) -> usize {
    let prefix = ascii_prefix_len(bytes);
    if prefix == bytes.len() {
        return bytes.len();
    }
    match core::str::from_utf8(&bytes[prefix..]) {
        Ok(_) => bytes.len(),
        Err(err) => prefix + err.valid_up_to(),
    }
}

/// Fills `count` contiguous 32-bit little-endian pixels starting at `dst`.
///
/// # Safety
/// `dst` must be valid for writes of `count * 4` bytes.
#[inline]
pub(crate) unsafe fn fill_u32(dst: *mut u8, count: usize, pixel_le: u32) {
    #[cfg(target_arch = "x86_64")]
    {
        if count >= 8 && std::arch::is_x86_feature_detected!("avx2") {
            fill_u32_avx2(dst, count, pixel_le);
            return;
        }
        if count >= 4 {
            fill_u32_sse2(dst, count, pixel_le);
            return;
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        if count >= 4 {
            fill_u32_neon(dst, count, pixel_le);
            return;
        }
    }
    fill_u32_scalar(dst, count, pixel_le);
}

#[inline]
unsafe fn fill_u32_scalar(dst: *mut u8, count: usize, pixel_le: u32) {
    for i in 0..count {
        core::ptr::write_unaligned(dst.add(i * 4) as *mut u32, pixel_le);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn fill_u32_avx2(dst: *mut u8, count: usize, pixel_le: u32) {
    use core::arch::x86_64::*;
    let v = _mm256_set1_epi32(pixel_le as i32);
    let mut i = 0usize;
    while i + 8 <= count {
        _mm256_storeu_si256(dst.add(i * 4) as *mut __m256i, v);
        i += 8;
    }
    fill_u32_sse2(dst.add(i * 4), count - i, pixel_le);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn fill_u32_sse2(dst: *mut u8, count: usize, pixel_le: u32) {
    use core::arch::x86_64::*;
    let v = _mm_set1_epi32(pixel_le as i32);
    let mut i = 0usize;
    while i + 4 <= count {
        _mm_storeu_si128(dst.add(i * 4) as *mut __m128i, v);
        i += 4;
    }
    fill_u32_scalar(dst.add(i * 4), count - i, pixel_le);
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn fill_u32_neon(dst: *mut u8, count: usize, pixel_le: u32) {
    use core::arch::aarch64::*;
    let v = vdupq_n_u32(pixel_le);
    let mut i = 0usize;
    while i + 4 <= count {
        vst1q_u8(dst.add(i * 4), vreinterpretq_u8_u32(v));
        i += 4;
    }
    fill_u32_scalar(dst.add(i * 4), count - i, pixel_le);
}

/// Alpha-blends `alphas.len()` ARGB pixels into `dst` using exact `div255`.
///
/// # Safety
/// `dst` must be valid for writes of `alphas.len() * 4` bytes.
#[inline]
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn blit_alpha_row(
    dst: *mut u8,
    alphas: &[u8],
    fr: u32,
    fg: u32,
    fb: u32,
    br: u32,
    bg: u32,
    bb: u32,
) {
    #[cfg(target_arch = "x86_64")]
    {
        if alphas.len() >= 8 && std::arch::is_x86_feature_detected!("avx2") {
            blit_alpha_row_avx2(dst, alphas, fr, fg, fb, br, bg, bb);
            return;
        }
        if alphas.len() >= 4 {
            blit_alpha_row_sse2(dst, alphas, fr, fg, fb, br, bg, bb);
            return;
        }
    }
    blit_alpha_row_scalar(dst, alphas, fr, fg, fb, br, bg, bb);
}

#[inline(always)]
fn div255_exact(t: u32) -> u32 {
    let u = t + 128;
    (u + (u >> 8)) >> 8
}

#[inline]
#[allow(clippy::too_many_arguments)]
unsafe fn blit_alpha_row_scalar(
    dst: *mut u8,
    alphas: &[u8],
    fr: u32,
    fg: u32,
    fb: u32,
    br: u32,
    bg: u32,
    bb: u32,
) {
    for (i, &alpha) in alphas.iter().enumerate() {
        let a = alpha as u32;
        let inv = 255 - a;
        let r = div255_exact(fr * a + br * inv);
        let g = div255_exact(fg * a + bg * inv);
        let b = div255_exact(fb * a + bb * inv);
        let pixel = (0xff00_0000u32 | (r << 16) | (g << 8) | b).to_le();
        core::ptr::write_unaligned(dst.add(i * 4) as *mut u32, pixel);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(clippy::too_many_arguments)]
unsafe fn blit_alpha_row_avx2(
    dst: *mut u8,
    alphas: &[u8],
    fr: u32,
    fg: u32,
    fb: u32,
    br: u32,
    bg: u32,
    bb: u32,
) {
    use core::arch::x86_64::*;
    let v255 = _mm256_set1_epi32(255);
    let v128 = _mm256_set1_epi32(128);
    let alpha_mask = _mm256_set1_epi32(0xff00_0000u32 as i32);
    let vfr = _mm256_set1_epi32(fr as i32);
    let vfg = _mm256_set1_epi32(fg as i32);
    let vfb = _mm256_set1_epi32(fb as i32);
    let vbr = _mm256_set1_epi32(br as i32);
    let vbg = _mm256_set1_epi32(bg as i32);
    let vbb = _mm256_set1_epi32(bb as i32);
    let mut i = 0usize;
    let aptr = alphas.as_ptr();
    while i + 8 <= alphas.len() {
        let raw = core::ptr::read_unaligned(aptr.add(i) as *const i64);
        let a = _mm256_cvtepu8_epi32(_mm_cvtsi64_si128(raw));
        let inv = _mm256_sub_epi32(v255, a);
        let tr = _mm256_add_epi32(_mm256_mullo_epi32(vfr, a), _mm256_mullo_epi32(vbr, inv));
        let tg = _mm256_add_epi32(_mm256_mullo_epi32(vfg, a), _mm256_mullo_epi32(vbg, inv));
        let tb = _mm256_add_epi32(_mm256_mullo_epi32(vfb, a), _mm256_mullo_epi32(vbb, inv));
        let ur = _mm256_add_epi32(tr, v128);
        let ug = _mm256_add_epi32(tg, v128);
        let ub = _mm256_add_epi32(tb, v128);
        let r = _mm256_srli_epi32::<8>(_mm256_add_epi32(ur, _mm256_srli_epi32::<8>(ur)));
        let g = _mm256_srli_epi32::<8>(_mm256_add_epi32(ug, _mm256_srli_epi32::<8>(ug)));
        let b = _mm256_srli_epi32::<8>(_mm256_add_epi32(ub, _mm256_srli_epi32::<8>(ub)));
        let px = _mm256_or_si256(
            alpha_mask,
            _mm256_or_si256(
                _mm256_slli_epi32::<16>(r),
                _mm256_or_si256(_mm256_slli_epi32::<8>(g), b),
            ),
        );
        _mm256_storeu_si256(dst.add(i * 4) as *mut __m256i, px);
        i += 8;
    }
    blit_alpha_row_sse2(dst.add(i * 4), &alphas[i..], fr, fg, fb, br, bg, bb);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
#[allow(clippy::too_many_arguments)]
unsafe fn blit_alpha_row_sse2(
    dst: *mut u8,
    alphas: &[u8],
    fr: u32,
    fg: u32,
    fb: u32,
    br: u32,
    bg: u32,
    bb: u32,
) {
    use core::arch::x86_64::*;
    let zero = _mm_setzero_si128();
    let v255 = _mm_set1_epi16(255);
    let v128 = _mm_set1_epi16(128);
    let vfr = _mm_set1_epi16(fr as i16);
    let vfg = _mm_set1_epi16(fg as i16);
    let vfb = _mm_set1_epi16(fb as i16);
    let vbr = _mm_set1_epi16(br as i16);
    let vbg = _mm_set1_epi16(bg as i16);
    let vbb = _mm_set1_epi16(bb as i16);
    let alpha_hi = _mm_set1_epi16(0xff00u16 as i16);
    let mut i = 0usize;
    let aptr = alphas.as_ptr();
    while i + 8 <= alphas.len() {
        let raw = core::ptr::read_unaligned(aptr.add(i) as *const i64);
        let a = _mm_unpacklo_epi8(_mm_cvtsi64_si128(raw), zero);
        let inv = _mm_sub_epi16(v255, a);
        let tr = _mm_add_epi16(_mm_mullo_epi16(vfr, a), _mm_mullo_epi16(vbr, inv));
        let tg = _mm_add_epi16(_mm_mullo_epi16(vfg, a), _mm_mullo_epi16(vbg, inv));
        let tb = _mm_add_epi16(_mm_mullo_epi16(vfb, a), _mm_mullo_epi16(vbb, inv));
        let ur = _mm_add_epi16(tr, v128);
        let ug = _mm_add_epi16(tg, v128);
        let ub = _mm_add_epi16(tb, v128);
        let r = _mm_srli_epi16::<8>(_mm_add_epi16(ur, _mm_srli_epi16::<8>(ur)));
        let g = _mm_srli_epi16::<8>(_mm_add_epi16(ug, _mm_srli_epi16::<8>(ug)));
        let b = _mm_srli_epi16::<8>(_mm_add_epi16(ub, _mm_srli_epi16::<8>(ub)));
        let bg_pair = _mm_or_si128(_mm_slli_epi16::<8>(g), b);
        let ra_pair = _mm_or_si128(alpha_hi, r);
        let lo = _mm_unpacklo_epi16(bg_pair, ra_pair);
        let hi = _mm_unpackhi_epi16(bg_pair, ra_pair);
        _mm_storeu_si128(dst.add(i * 4) as *mut __m128i, lo);
        _mm_storeu_si128(dst.add((i + 4) * 4) as *mut __m128i, hi);
        i += 8;
    }
    blit_alpha_row_scalar(dst.add(i * 4), &alphas[i..], fr, fg, fb, br, bg, bb);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn div255_exact_matches_division_for_all_blend_sums() {
        for t in 0..=65025u32 {
            assert_eq!(div255_exact(t), (t + 127) / 255, "mismatch at t={t}");
        }
    }

    #[test]
    fn blit_alpha_row_matches_scalar_across_lengths() {
        for len in 0..=67 {
            let alphas: Vec<u8> = (0..len).map(|i| ((i * 37 + 11) & 0xff) as u8).collect();
            let mut got = vec![0u8; len * 4];
            let mut want = vec![0u8; len * 4];
            unsafe {
                blit_alpha_row(
                    got.as_mut_ptr(),
                    &alphas,
                    0xde,
                    0xad,
                    0xbe,
                    0x12,
                    0x34,
                    0x56,
                );
                blit_alpha_row_scalar(
                    want.as_mut_ptr(),
                    &alphas,
                    0xde,
                    0xad,
                    0xbe,
                    0x12,
                    0x34,
                    0x56,
                );
            }
            assert_eq!(got, want, "len={len}");
        }
    }

    #[test]
    fn fill_u32_matches_scalar_across_lengths() {
        for len in 0..=41 {
            let mut got = vec![0u8; len * 4];
            let mut want = vec![0u8; len * 4];
            let px = 0xff11_2233u32.to_le();
            unsafe {
                fill_u32(got.as_mut_ptr(), len, px);
                fill_u32_scalar(want.as_mut_ptr(), len, px);
            }
            assert_eq!(got, want, "len={len}");
        }
    }

    #[test]
    fn string_simd_kernels_match_scalar_across_lengths() {
        let sample = "Hello, world! Café 🚀 0123456789 abcdefghijklmnopqrstuvwxyz ABCDEFGHIJKLMNOPQRSTUVWXYZ Ω≈ç√∫";
        let bytes = sample.as_bytes();
        for start in 0..bytes.len() {
            if !sample.is_char_boundary(start) {
                continue;
            }
            let sub = &sample[start..];
            assert_eq!(count_utf8_chars(sub.as_bytes()), sub.chars().count());
            for ci in 0..=sub.chars().count() + 1 {
                let want = sub
                    .char_indices()
                    .map(|(o, _)| o)
                    .chain(core::iter::once(sub.len()))
                    .nth(ci);
                assert_eq!(utf8_char_byte_offset(sub.as_bytes(), ci), want);
            }
        }
        for len in 0..=129 {
            let mut ascii: Vec<u8> = (0..len).map(|i| (b' ' + (i % 95) as u8)).collect();
            assert_eq!(ascii_prefix_len(&ascii), len);
            assert_eq!(
                ascii_printable_count(&ascii),
                ascii_printable_count_scalar(&ascii)
            );
            let mut up = vec![0u8; len];
            let mut lo = vec![0u8; len];
            ascii_change_case(&ascii, &mut up, true);
            ascii_change_case(&ascii, &mut lo, false);
            assert_eq!(up, ascii.to_ascii_uppercase());
            assert_eq!(lo, ascii.to_ascii_lowercase());
            if len > 0 {
                let pos = len / 2;
                ascii[pos] = 0xc3;
                assert_eq!(ascii_prefix_len(&ascii), pos);
            }
        }
        assert_eq!(find_subslice(bytes, b"xyz ABC"), sample.find("xyz ABC"));
        assert_eq!(find_subslice(bytes, b"missing"), None);
        for hlen in 0..=80 {
            let hay = vec![b'a'; hlen];
            for nlen in 1..=10 {
                let miss = vec![b'b'; nlen];
                assert_eq!(find_subslice(&hay, &miss), None, "hlen={hlen} nlen={nlen}");
                if hlen >= nlen {
                    let mut hit = hay.clone();
                    let pos = hlen - nlen;
                    hit[pos..].copy_from_slice(&miss);
                    assert_eq!(
                        find_subslice(&hit, &miss),
                        Some(pos),
                        "hlen={hlen} nlen={nlen}"
                    );
                }
            }
        }
        assert!(bytes_equal_ct(bytes, bytes));
        let mut diff = bytes.to_vec();
        diff[bytes.len() - 1] ^= 1;
        assert!(!bytes_equal_ct(bytes, &diff));
    }
}
