//! Arbitrary-precision natural numbers for `Nat` literals.
//!
//! Values fitting in `u64` stay inline without heap allocation; larger values
//! use canonical little-endian base-2^32 limbs (`len >= 3`, top limb non-zero),
//! so derived `Eq` and `Hash` equal mathematical equality.

use std::cmp::Ordering;
use std::fmt;

#[derive(Clone, PartialEq, Eq, Hash)]
enum NatRepr {
    Small(u64),
    Big(Box<[u32]>),
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Nat(NatRepr);

impl Default for Nat {
    #[inline]
    fn default() -> Self {
        Self::zero()
    }
}

#[inline]
fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    if a == 0 {
        return b;
    }
    if b == 0 {
        return a;
    }
    let shift = (a | b).trailing_zeros();
    a >>= a.trailing_zeros();
    loop {
        b >>= b.trailing_zeros();
        if a > b {
            std::mem::swap(&mut a, &mut b);
        }
        b -= a;
        if b == 0 {
            return a << shift;
        }
    }
}

impl Nat {
    #[inline]
    pub fn zero() -> Nat {
        Nat(NatRepr::Small(0))
    }

    #[inline]
    pub fn from_u64(value: u64) -> Nat {
        Nat(NatRepr::Small(value))
    }

    fn from_limbs(mut limbs: Vec<u32>) -> Nat {
        while limbs.last() == Some(&0) {
            limbs.pop();
        }
        match limbs.len() {
            0 => Nat(NatRepr::Small(0)),
            1 => Nat(NatRepr::Small(limbs[0] as u64)),
            2 => Nat(NatRepr::Small(limbs[0] as u64 | ((limbs[1] as u64) << 32))),
            _ => Nat(NatRepr::Big(limbs.into_boxed_slice())),
        }
    }

    fn with_limbs<R>(&self, f: impl FnOnce(&[u32]) -> R) -> R {
        match &self.0 {
            NatRepr::Small(0) => f(&[]),
            NatRepr::Small(v) if *v <= u32::MAX as u64 => f(&[*v as u32]),
            NatRepr::Small(v) => f(&[*v as u32, (*v >> 32) as u32]),
            NatRepr::Big(limbs) => f(limbs),
        }
    }

    #[inline]
    pub fn is_zero(&self) -> bool {
        matches!(self.0, NatRepr::Small(0))
    }

    #[inline]
    pub fn to_u64(&self) -> Option<u64> {
        match self.0 {
            NatRepr::Small(v) => Some(v),
            NatRepr::Big(_) => None,
        }
    }

    /// Number of significant bits; zero has zero bits.
    #[inline]
    pub fn bits(&self) -> u64 {
        match &self.0 {
            NatRepr::Small(0) => 0,
            NatRepr::Small(v) => (64 - v.leading_zeros()) as u64,
            NatRepr::Big(limbs) => {
                let top = *limbs.last().unwrap();
                (limbs.len() as u64 - 1) * 32 + (32 - top.leading_zeros() as u64)
            }
        }
    }

    /// Parses a non-empty string of ASCII decimal digits.
    pub fn parse_decimal(text: &str) -> Option<Nat> {
        let bytes = text.as_bytes();
        if bytes.is_empty() || !bytes.iter().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let trimmed = match bytes.iter().position(|&b| b != b'0') {
            Some(pos) => &bytes[pos..],
            None => return Some(Nat::zero()),
        };
        if trimmed.len() <= 19 {
            let mut val = 0u64;
            for &b in trimmed {
                val = val * 10 + (b - b'0') as u64;
            }
            return Some(Nat::from_u64(val));
        }
        let mut n = Nat::zero();
        let head = trimmed.len() % 9;
        if head > 0 {
            let mut value = 0u32;
            for &digit in &trimmed[..head] {
                value = value * 10 + (digit - b'0') as u32;
            }
            n = Nat::from_u64(value as u64);
        }
        for chunk in trimmed[head..].chunks(9) {
            let mut value = 0u32;
            let mut scale = 1u32;
            for &digit in chunk {
                value = value * 10 + (digit - b'0') as u32;
                scale *= 10;
            }
            n = n.mul_small(scale).add(&Nat::from_u64(value as u64));
        }
        Some(n)
    }

    fn mul_small(&self, factor: u32) -> Nat {
        if let NatRepr::Small(v) = self.0 {
            let prod = (v as u128) * (factor as u128);
            if prod <= u64::MAX as u128 {
                return Nat::from_u64(prod as u64);
            }
        }
        self.with_limbs(|limbs| {
            let mut out = Vec::with_capacity(limbs.len() + 1);
            let mut carry = 0u64;
            for &limb in limbs {
                let p = limb as u64 * factor as u64 + carry;
                out.push(p as u32);
                carry = p >> 32;
            }
            out.push(carry as u32);
            Nat::from_limbs(out)
        })
    }

    /// Divides by a single limb, returning quotient and remainder.
    fn divmod_small(&self, divisor: u32) -> (Nat, u32) {
        if let NatRepr::Small(v) = self.0 {
            let d = divisor as u64;
            return (Nat::from_u64(v / d), (v % d) as u32);
        }
        self.with_limbs(|limbs| {
            let mut out = vec![0u32; limbs.len()];
            let mut rem = 0u64;
            for i in (0..limbs.len()).rev() {
                let cur = (rem << 32) | limbs[i] as u64;
                out[i] = (cur / divisor as u64) as u32;
                rem = cur % divisor as u64;
            }
            (Nat::from_limbs(out), rem as u32)
        })
    }

    #[inline]
    pub fn succ(&self) -> Nat {
        if let NatRepr::Small(v) = self.0 {
            if let Some(next) = v.checked_add(1) {
                return Nat::from_u64(next);
            }
        }
        self.add(&Nat::from_u64(1))
    }

    /// Predecessor, with `pred 0 = 0`.
    #[inline]
    pub fn pred(&self) -> Nat {
        if let NatRepr::Small(v) = self.0 {
            return Nat::from_u64(v.saturating_sub(1));
        }
        self.sub(&Nat::from_u64(1))
    }

    #[inline]
    pub fn add(&self, other: &Nat) -> Nat {
        if let (NatRepr::Small(a), NatRepr::Small(b)) = (&self.0, &other.0) {
            if let Some(sum) = a.checked_add(*b) {
                return Nat::from_u64(sum);
            }
            let wide = (*a as u128) + (*b as u128);
            return Nat::from_limbs(vec![wide as u32, (wide >> 32) as u32, (wide >> 64) as u32]);
        }
        self.with_limbs(|a| {
            other.with_limbs(|b| {
                let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
                let mut out = Vec::with_capacity(long.len() + 1);
                let mut carry = 0u64;
                for (i, &limb) in long.iter().enumerate() {
                    let s = limb as u64 + *short.get(i).unwrap_or(&0) as u64 + carry;
                    out.push(s as u32);
                    carry = s >> 32;
                }
                out.push(carry as u32);
                Nat::from_limbs(out)
            })
        })
    }

    /// Truncated subtraction: `a - b = 0` when `b > a`.
    #[inline]
    pub fn sub(&self, other: &Nat) -> Nat {
        if let (NatRepr::Small(a), NatRepr::Small(b)) = (&self.0, &other.0) {
            return Nat::from_u64(a.saturating_sub(*b));
        }
        if self.cmp(other) != Ordering::Greater {
            return Nat::zero();
        }
        self.with_limbs(|a| {
            other.with_limbs(|b| {
                let mut out = Vec::with_capacity(a.len());
                let mut borrow = 0i64;
                for (i, &limb) in a.iter().enumerate() {
                    let mut d = limb as i64 - *b.get(i).unwrap_or(&0) as i64 - borrow;
                    if d < 0 {
                        d += 1 << 32;
                        borrow = 1;
                    } else {
                        borrow = 0;
                    }
                    out.push(d as u32);
                }
                Nat::from_limbs(out)
            })
        })
    }

    #[inline]
    pub fn mul(&self, other: &Nat) -> Nat {
        if let (NatRepr::Small(a), NatRepr::Small(b)) = (&self.0, &other.0) {
            let wide = (*a as u128) * (*b as u128);
            if wide <= u64::MAX as u128 {
                return Nat::from_u64(wide as u64);
            }
            return Nat::from_limbs(vec![
                wide as u32,
                (wide >> 32) as u32,
                (wide >> 64) as u32,
                (wide >> 96) as u32,
            ]);
        }
        if self.is_zero() || other.is_zero() {
            return Nat::zero();
        }
        self.with_limbs(|al| {
            other.with_limbs(|bl| {
                let mut out = vec![0u32; al.len() + bl.len()];
                for (i, &a) in al.iter().enumerate() {
                    let mut carry = 0u64;
                    for (j, &b) in bl.iter().enumerate() {
                        let t = a as u64 * b as u64 + out[i + j] as u64 + carry;
                        out[i + j] = t as u32;
                        carry = t >> 32;
                    }
                    let mut k = i + bl.len();
                    while carry != 0 {
                        let t = out[k] as u64 + carry;
                        out[k] = t as u32;
                        carry = t >> 32;
                        k += 1;
                    }
                }
                Nat::from_limbs(out)
            })
        })
    }

    /// Quotient and remainder with Lean's convention `a / 0 = 0`, `a % 0 = a`.
    #[inline]
    pub fn divmod(&self, other: &Nat) -> (Nat, Nat) {
        if let (NatRepr::Small(a), NatRepr::Small(b)) = (&self.0, &other.0) {
            if *b == 0 {
                return (Nat::zero(), Nat::from_u64(*a));
            }
            return (Nat::from_u64(a / b), Nat::from_u64(a % b));
        }
        if other.is_zero() {
            return (Nat::zero(), self.clone());
        }
        if self.cmp(other) == Ordering::Less {
            return (Nat::zero(), self.clone());
        }
        self.with_limbs(|al| {
            other.with_limbs(|bl| {
                if bl.len() == 1 {
                    let (q, r) = self.divmod_small(bl[0]);
                    return (q, Nat::from_u64(r as u64));
                }
                knuth_divmod(al, bl)
            })
        })
    }

    #[inline]
    pub fn div(&self, other: &Nat) -> Nat {
        self.divmod(other).0
    }

    #[inline]
    pub fn rem(&self, other: &Nat) -> Nat {
        self.divmod(other).1
    }

    #[inline]
    pub fn gcd(&self, other: &Nat) -> Nat {
        if let (NatRepr::Small(a), NatRepr::Small(b)) = (&self.0, &other.0) {
            return Nat::from_u64(gcd_u64(*a, *b));
        }
        let mut a = self.clone();
        let mut b = other.clone();
        while !b.is_zero() {
            if let (NatRepr::Small(x), NatRepr::Small(y)) = (&a.0, &b.0) {
                return Nat::from_u64(gcd_u64(*x, *y));
            }
            let r = a.rem(&b);
            a = b;
            b = r;
        }
        a
    }

    /// `self ^ exp`, or `None` when the result would exceed `max_bits` bits.
    pub fn pow(&self, exp: &Nat, max_bits: u64) -> Option<Nat> {
        if exp.is_zero() {
            return Some(Nat::from_u64(1));
        }
        if self.is_zero() || matches!(self.0, NatRepr::Small(1)) {
            return Some(self.clone());
        }
        let e = exp.to_u64()?;
        let estimate = (self.bits() - 1).checked_mul(e)?;
        if estimate >= max_bits {
            return None;
        }
        let mut result = Nat::from_u64(1);
        let mut base = self.clone();
        let mut e = e;
        while e > 0 {
            if e & 1 == 1 {
                result = result.mul(&base);
            }
            e >>= 1;
            if e > 0 {
                base = base.mul(&base);
            }
        }
        Some(result)
    }

    fn bitwise(&self, other: &Nat, f: impl Fn(u32, u32) -> u32) -> Nat {
        self.with_limbs(|a| {
            other.with_limbs(|b| {
                let len = a.len().max(b.len());
                let out = (0..len)
                    .map(|i| f(*a.get(i).unwrap_or(&0), *b.get(i).unwrap_or(&0)))
                    .collect();
                Nat::from_limbs(out)
            })
        })
    }

    #[inline]
    pub fn land(&self, other: &Nat) -> Nat {
        if let (NatRepr::Small(a), NatRepr::Small(b)) = (&self.0, &other.0) {
            return Nat::from_u64(a & b);
        }
        self.bitwise(other, |a, b| a & b)
    }

    #[inline]
    pub fn lor(&self, other: &Nat) -> Nat {
        if let (NatRepr::Small(a), NatRepr::Small(b)) = (&self.0, &other.0) {
            return Nat::from_u64(a | b);
        }
        self.bitwise(other, |a, b| a | b)
    }

    #[inline]
    pub fn xor(&self, other: &Nat) -> Nat {
        if let (NatRepr::Small(a), NatRepr::Small(b)) = (&self.0, &other.0) {
            return Nat::from_u64(a ^ b);
        }
        self.bitwise(other, |a, b| a ^ b)
    }

    /// `self <<< shift`, or `None` when the result would exceed `max_bits` bits.
    pub fn shift_left(&self, shift: &Nat, max_bits: u64) -> Option<Nat> {
        if self.is_zero() {
            return Some(Nat::zero());
        }
        let s = shift.to_u64()?;
        let new_bits = self.bits().checked_add(s)?;
        if new_bits > max_bits {
            return None;
        }
        if let NatRepr::Small(v) = self.0 {
            if new_bits <= 64 {
                return Some(Nat::from_u64(v << s));
            }
        }
        Some(self.shl_bits(s))
    }

    fn shl_bits(&self, s: u64) -> Nat {
        let limb_shift = (s / 32) as usize;
        let bit_shift = (s % 32) as u32;
        self.with_limbs(|limbs| {
            let mut out = vec![0u32; limb_shift];
            if bit_shift == 0 {
                out.extend_from_slice(limbs);
            } else {
                let mut carry = 0u32;
                for &limb in limbs {
                    out.push((limb << bit_shift) | carry);
                    carry = limb >> (32 - bit_shift);
                }
                out.push(carry);
            }
            Nat::from_limbs(out)
        })
    }

    pub fn shift_right(&self, shift: &Nat) -> Nat {
        let s = match shift.to_u64() {
            Some(s) if s < self.bits() => s,
            _ => return Nat::zero(),
        };
        if let NatRepr::Small(v) = self.0 {
            return Nat::from_u64(v >> s);
        }
        let limb_shift = (s / 32) as usize;
        let bit_shift = (s % 32) as u32;
        self.with_limbs(|limbs| {
            let src = &limbs[limb_shift..];
            let mut out = Vec::with_capacity(src.len());
            for i in 0..src.len() {
                let lo = src[i] >> bit_shift;
                let hi = if bit_shift == 0 {
                    0
                } else {
                    src.get(i + 1).map_or(0, |&n| n << (32 - bit_shift))
                };
                out.push(lo | hi);
            }
            Nat::from_limbs(out)
        })
    }

    /// Floor of the base-2 logarithm, with `log2 0 = 0`.
    #[inline]
    pub fn log2(&self) -> Nat {
        Nat::from_u64(self.bits().saturating_sub(1))
    }

    /// Canonical little-endian base-2^32 limbs (empty for zero).
    pub(crate) fn as_limbs_for_bin(&self) -> Vec<u32> {
        self.with_limbs(|l| l.to_vec())
    }

    pub(crate) fn from_limbs_bin(limbs: Vec<u32>) -> Nat {
        Nat::from_limbs(limbs)
    }
}

/// Knuth's algorithm D for a divisor of at least two limbs.
fn knuth_divmod(u: &[u32], v: &[u32]) -> (Nat, Nat) {
    let n = v.len();
    let m = u.len();
    let s = v[n - 1].leading_zeros();
    let shl = |x: &[u32], extra: bool| -> Vec<u32> {
        let mut out = Vec::with_capacity(x.len() + 1);
        if s == 0 {
            out.extend_from_slice(x);
            if extra {
                out.push(0);
            }
        } else {
            let mut carry = 0u32;
            for &limb in x {
                out.push((limb << s) | carry);
                carry = limb >> (32 - s);
            }
            if extra {
                out.push(carry);
            }
        }
        out
    };
    let vn = shl(v, false);
    let mut un = shl(u, true);
    let mut q = vec![0u32; m - n + 1];
    let b: u64 = 1 << 32;
    for j in (0..=m - n).rev() {
        let num = ((un[j + n] as u64) << 32) | un[j + n - 1] as u64;
        let mut qhat = num / vn[n - 1] as u64;
        let mut rhat = num % vn[n - 1] as u64;
        while qhat >= b || qhat * vn[n - 2] as u64 > ((rhat << 32) | un[j + n - 2] as u64) {
            qhat -= 1;
            rhat += vn[n - 1] as u64;
            if rhat >= b {
                break;
            }
        }
        let mut k: i64 = 0;
        for i in 0..n {
            let p = qhat * vn[i] as u64;
            let t = un[i + j] as i64 - k - (p & 0xFFFF_FFFF) as i64;
            un[i + j] = t as u32;
            k = (p >> 32) as i64 - (t >> 32);
        }
        let t = un[j + n] as i64 - k;
        un[j + n] = t as u32;
        if t < 0 {
            qhat -= 1;
            let mut c = 0u64;
            for i in 0..n {
                let t = un[i + j] as u64 + vn[i] as u64 + c;
                un[i + j] = t as u32;
                c = t >> 32;
            }
            un[j + n] = un[j + n].wrapping_add(c as u32);
        }
        q[j] = qhat as u32;
    }
    let mut r = vec![0u32; n];
    for i in 0..n {
        r[i] = if s == 0 {
            un[i]
        } else {
            (un[i] >> s) | (un[i + 1] << (32 - s))
        };
    }
    (Nat::from_limbs(q), Nat::from_limbs(r))
}

impl Ord for Nat {
    #[inline]
    fn cmp(&self, other: &Nat) -> Ordering {
        match (&self.0, &other.0) {
            (NatRepr::Small(a), NatRepr::Small(b)) => a.cmp(b),
            (NatRepr::Small(_), NatRepr::Big(_)) => Ordering::Less,
            (NatRepr::Big(_), NatRepr::Small(_)) => Ordering::Greater,
            (NatRepr::Big(a), NatRepr::Big(b)) => a
                .len()
                .cmp(&b.len())
                .then_with(|| a.iter().rev().cmp(b.iter().rev())),
        }
    }
}

impl PartialOrd for Nat {
    #[inline]
    fn partial_cmp(&self, other: &Nat) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Nat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let NatRepr::Small(v) = self.0 {
            return fmt::Display::fmt(&v, f);
        }
        let mut chunks = Vec::new();
        let mut n = self.clone();
        while !n.is_zero() {
            let (q, r) = n.divmod_small(1_000_000_000);
            chunks.push(r);
            n = q;
        }
        let mut out = chunks.pop().unwrap_or(0).to_string();
        for chunk in chunks.iter().rev() {
            out.push_str(&format!("{chunk:09}"));
        }
        f.write_str(&out)
    }
}

impl fmt::Debug for Nat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(text: &str) -> Nat {
        Nat::parse_decimal(text).expect("decimal")
    }

    #[test]
    fn decimal_round_trip() {
        for text in ["0", "1", "4294967295", "4294967296", "18446744073709551617"] {
            assert_eq!(n(text).to_string(), text);
        }
        let big = "123456789012345678901234567890123456789012345678901234567890";
        assert_eq!(n(big).to_string(), big);
        assert_eq!(n("000123").to_string(), "123");
        assert!(Nat::parse_decimal("").is_none());
        assert!(Nat::parse_decimal("12a").is_none());
    }

    #[test]
    fn arithmetic_matches_u128() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..2000 {
            let a = next() as u128 >> (next() % 64);
            let b = next() as u128 >> (next() % 64);
            let na = Nat::from_u64(a as u64);
            let nb = Nat::from_u64(b as u64);
            assert_eq!(na.add(&nb).to_string(), (a + b).to_string());
            assert_eq!(na.mul(&nb).to_string(), (a * b).to_string());
            assert_eq!(na.sub(&nb).to_string(), a.saturating_sub(b).to_string());
            if b != 0 {
                assert_eq!(na.div(&nb).to_string(), (a / b).to_string());
                assert_eq!(na.rem(&nb).to_string(), (a % b).to_string());
            }
            assert_eq!(na.land(&nb).to_string(), (a & b).to_string());
            assert_eq!(na.lor(&nb).to_string(), (a | b).to_string());
            assert_eq!(na.xor(&nb).to_string(), (a ^ b).to_string());
            assert_eq!(na.cmp(&nb), a.cmp(&b));
        }
    }

    #[test]
    fn multi_limb_division_reconstructs_the_dividend() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..300 {
            let a = Nat::from_u64(next())
                .mul(&Nat::from_u64(next()))
                .mul(&Nat::from_u64(next()));
            let b = Nat::from_u64(next() >> (next() % 40)).mul(&Nat::from_u64(next() | 1));
            let (q, r) = a.divmod(&b);
            assert!(r < b || b.is_zero());
            assert_eq!(q.mul(&b).add(&r), a);
        }
    }

    #[test]
    fn lean_conventions() {
        assert_eq!(n("7").div(&Nat::zero()), Nat::zero());
        assert_eq!(n("7").rem(&Nat::zero()), n("7"));
        assert_eq!(n("3").sub(&n("5")), Nat::zero());
        assert_eq!(Nat::zero().log2(), Nat::zero());
        assert_eq!(n("1024").log2(), n("10"));
        assert_eq!(n("1023").log2(), n("9"));
        assert_eq!(n("0").gcd(&n("12")), n("12"));
        assert_eq!(n("12").gcd(&n("18")), n("6"));
        assert_eq!(Nat::zero().pow(&Nat::zero(), 64), Some(n("1")));
    }

    #[test]
    fn powers_and_shifts() {
        let two = n("2");
        let p = two.pow(&n("64"), 1 << 20).expect("small");
        assert_eq!(p.to_string(), "18446744073709551616");
        assert_eq!(p.add(&n("1")).to_string(), "18446744073709551617");
        assert_eq!(
            n("3").pow(&n("40"), 1 << 20).map(|v| v.to_string()),
            Some("12157665459056928801".to_string())
        );
        assert!(two.pow(&n("100000"), 1000).is_none());
        assert_eq!(
            n("1").shift_left(&n("70"), 1 << 20).map(|v| v.to_string()),
            Some("1180591620717411303424".to_string())
        );
        assert_eq!(n("1180591620717411303424").shift_right(&n("70")), n("1"));
        assert_eq!(n("5").shift_right(&n("100")), Nat::zero());
        assert!(n("1").shift_left(&n("99999999"), 1000).is_none());
    }
}
