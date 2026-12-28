//! Support functions for 64-bit division and software floating point.

use super::postfix::{write_body, Support};
use crate::direct::wasm::encode::{Body, Signature};

const SUPPORT: &[Support] = &[
    Support {
        name: "__fol_popcount",
        params: "a",
        locals: "",
        body: "a a 1 >> 0x5555555555555555 & - =a
            a 0x3333333333333333 & a 2 >> 0x3333333333333333 & + =a
            a a 4 >> + 0x0f0f0f0f0f0f0f0f & 0x0101010101010101 * 56 >>",
        gives: true,
    },
    Support {
        name: "__fol_div_u",
        params: "a b",
        locals: "q n r",
        body: "b zero if trap end
            a b | 32 >> zero if a b div32 return end
            a b <u if 0 return end
            b 0x10000 <u if
                a 32 >> b div32 =q
                a 32 >> q b * - 16 << a 16 >> 0xffff & | =r
                r b div32 =n
                q 16 << n + =q
                r n b * - 16 << a 0xffff & | b div32
                q 16 << +
                return
            end
            b clz a clz - =n
            b n << =b
            0 =q
            loop
                q 1 << =q
                a b >=u if a b - =a q 1 | =q end
                b 1 >> =b
                n 1 - =n
                n 0 >=s brif:0
            end
            q",
        gives: true,
    },
    Support {
        name: "__fol_rem_u",
        params: "a b",
        locals: "",
        body: "a a b call:__fol_div_u b * -",
        gives: true,
    },
    Support {
        name: "__fol_div_s",
        params: "a b",
        locals: "s",
        body: "a b ^ 63 >>s =s
            a a 63 >>s ^ a 63 >>s -
            b b 63 >>s ^ b 63 >>s -
            call:__fol_div_u s ^ s -",
        gives: true,
    },
    Support {
        name: "__fol_rem_s",
        params: "a b",
        locals: "",
        body: "a a b call:__fol_div_s b * -",
        gives: true,
    },
    // Shifts right and keeps a one at the bottom when any bit was lost.
    Support {
        name: "__fol_shift_sticky",
        params: "x n",
        locals: "",
        body: "n zero if x return end
            n 63 >u if x 0 != wide return end
            x n >> x 64 n - << 0 != wide |",
        gives: true,
    },
    // Packs a sign bit, a biased exponent less one, and a fraction whose first
    // bit is bit 62.
    Support {
        name: "__fol_f64_pack",
        params: "s e x",
        locals: "n",
        body: "e 0 <s if x 0 e - call:__fol_shift_sticky =x 0 =e end
            e 0x7fd >u if s 0x7ff0000000000000 | return end
            x 0x200 + 10 >> x 0x3ff & 0x200 == wide -1 ^ & =n
            s e 52 << + n +",
        gives: true,
    },
    Support {
        name: "__fol_f64_normal",
        params: "s e x",
        locals: "n",
        body: "x zero if s return end
            x clz 1 - =n
            s e n - x n << call:__fol_f64_pack",
        gives: true,
    },
    Support {
        name: "__fol_f64_add",
        params: "a b",
        locals: "s t x y d",
        body: "a 1 << b 1 << <u if a =t b =a t =b end
            a 0x8000000000000000 & =s
            a b ^ 63 >> =t
            a 52 >> 0x7ff & =d
            a 0xfffffffffffff & =x
            d 0x7ff == if
                x zero b 1 << 0xffe0000000000000 == t zero not and and
                x zero not or if 0x7ff8000000000000 return end
                a return
            end
            d zero if 1 =d else x 0x10000000000000 | =x end
            b 0xfffffffffffff & =y
            b 52 >> 0x7ff & =b
            b zero if 1 =b else y 0x10000000000000 | =y end
            x 10 << =x
            y 10 << d b - call:__fol_shift_sticky =y
            t zero if
                x y + =x
                x 0 <s if x 1 >> x 1 & | =x d 1 + =d end
                s d 1 - x call:__fol_f64_pack return
            end
            x y - =x
            x zero if 0 return end
            s d 1 - x call:__fol_f64_normal",
        gives: true,
    },
    Support {
        name: "__fol_f64_sub",
        params: "a b",
        locals: "",
        body: "a b 0x8000000000000000 ^ call:__fol_f64_add",
        gives: true,
    },
    // The fraction of a number that is not zero, with its first bit at bit 52.
    Support {
        name: "__fol_f64_fraction",
        params: "a",
        locals: "x",
        body: "a 0xfffffffffffff & =x
            a 52 >> 0x7ff & zero if x x clz 11 - << return end
            x 0x10000000000000 |",
        gives: true,
    },
    Support {
        name: "__fol_f64_exponent",
        params: "a",
        locals: "e",
        body: "a 52 >> 0x7ff & =e
            e zero if 12 a 0xfffffffffffff & clz - return end
            e",
        gives: true,
    },
    Support {
        name: "__fol_f64_mul",
        params: "a b",
        locals: "s x y e l h m",
        body: "a b ^ 0x8000000000000000 & =s
            a 0x7fffffffffffffff & =a
            b 0x7fffffffffffffff & =b
            a b <u if a =x b =a x =b end
            a 0x7ff0000000000000 >=u if
                a 0x7ff0000000000000 >u b zero or if 0x7ff8000000000000 return end
                s a | return
            end
            b zero if s return end
            a call:__fol_f64_exponent b call:__fol_f64_exponent + 0x3ff - =e
            a call:__fol_f64_fraction 10 << =x
            b call:__fol_f64_fraction 11 << =y
            x low y low * =l
            x 32 >> y low * =m
            m x low y 32 >> * + =h
            h m <u wide 32 << h 32 >> + x 32 >> y 32 >> * + =m
            l h 32 << + =x
            m x l <u wide + =m
            m x 0 != wide | =m
            m 1 << 0 >=s if m 1 << =m e 1 - =e end
            s e m call:__fol_f64_pack",
        gives: true,
    },
    Support {
        name: "__fol_f64_div",
        params: "a b",
        locals: "s x y e q n",
        body: "a b ^ 0x8000000000000000 & =s
            a 0x7fffffffffffffff & =a
            b 0x7fffffffffffffff & =b
            a 0x7ff0000000000000 >u b 0x7ff0000000000000 >u or
            a b == a zero a 0x7ff0000000000000 == or and or if
                0x7ff8000000000000 return
            end
            a 0x7ff0000000000000 == b zero or if s 0x7ff0000000000000 | return end
            a zero b 0x7ff0000000000000 == or if s return end
            a call:__fol_f64_exponent b call:__fol_f64_exponent - 0x3fe + =e
            a call:__fol_f64_fraction =x
            b call:__fol_f64_fraction =y
            x y <u if x 1 << =x e 1 - =e end
            0 =q
            55 =n
            loop
                q 1 << =q
                x y >=u if x y - =x q 1 | =q end
                x 1 << =x
                n 1 - =n
                n 0 != brif:0
            end
            s e q 8 << x 0 != wide | call:__fol_f64_pack",
        gives: true,
    },
    // Finds the root bit by bit and rounds it by what is left.
    Support {
        name: "__fol_f64_sqrt",
        params: "a",
        locals: "e x q s r t",
        body: "a 1 << zero a 0x7ff0000000000000 == or if a return end
            a 0 <s a 0x7ff0000000000000 >u or if 0x7ff8000000000000 return end
            a call:__fol_f64_exponent 1023 - =e
            a call:__fol_f64_fraction =x
            e 1 & zero not if x 1 << =x e 1 - =e end
            x 1 << =x
            0x20000000000000 =r
            loop
                s r + =t
                x t >=u if t r + =s x t - =x q r + =q end
                x 1 << =x
                r 1 >> =r
                r 0 != brif:0
            end
            q x 0 != wide q & + 1 >> e 1 >>s 0x3fe + 52 << +",
        gives: true,
    },
    // Gives 0 for equal, 1 for below, 2 for above and 3 for unordered.
    Support {
        name: "__fol_f64_compare",
        params: "a b",
        locals: "",
        body: "a 1 << 0xffe0000000000000 >u b 1 << 0xffe0000000000000 >u or if 3 return end
            a b == a b | 1 << zero or if 0 return end
            a b & 0 <s if a b >u if 1 return end 2 return end
            a b <s if 1 return end
            2",
        gives: true,
    },
    Support {
        name: "__fol_f64_to_int",
        params: "a",
        locals: "e x",
        body: "a 52 >> 0x7ff & 0x433 - =e
            a 0xfffffffffffff & 0x10000000000000 | =x
            e 0 <s if
                e -52 <s if 0 return end
                x 0 e - >> =x
            else
                x e << =x
            end
            x a 63 >>s ^ a 63 >>s -",
        gives: true,
    },
    Support {
        name: "__fol_uint_to_f64",
        params: "a",
        locals: "",
        body: "a 0 <s if 0 0x43d a 1 >> a 1 & | call:__fol_f64_pack return end
            0 0x43c a call:__fol_f64_normal",
        gives: true,
    },
    Support {
        name: "__fol_int_to_f64",
        params: "a",
        locals: "",
        body: "a 0 <s if 0 a - call:__fol_uint_to_f64 0x8000000000000000 | return end
            a call:__fol_uint_to_f64",
        gives: true,
    },
    // Integers above 53 bits keep a sticky bit, so that they are rounded once.
    Support {
        name: "__fol_uint_to_f32",
        params: "a",
        locals: "",
        body: "a 0x1fffffffffffff >u if
                a -2048 & a 0x7ff & 0 != wide 11 << | =a
            end
            a call:__fol_uint_to_f64 call:__fol_f64_to_f32",
        gives: true,
    },
    Support {
        name: "__fol_int_to_f32",
        params: "a",
        locals: "",
        body: "a 0 <s if 0 a - call:__fol_uint_to_f32 0x80000000 | return end
            a call:__fol_uint_to_f32",
        gives: true,
    },
    Support {
        name: "__fol_f64_to_f32",
        params: "a",
        locals: "s e x",
        body: "a 32 >> 0x80000000 & =s
            a 52 >> 0x7ff & =e
            a 0xfffffffffffff & =x
            e 0x7ff == if
                x zero if s 0x7f800000 | return end
                0x7fc00000 return
            end
            e zero if s return end
            x 0x10000000000000 | 22 call:__fol_shift_sticky =x
            e 897 - =e
            e 0 <s if x 0 e - call:__fol_shift_sticky =x 0 =e end
            e 0xfd >u if s 0x7f800000 | return end
            x 0x40 + 7 >> x 0x7f & 0x40 == wide -1 ^ & =x
            s e 23 << + x +",
        gives: true,
    },
    Support {
        name: "__fol_f32_to_f64",
        params: "a",
        locals: "s e x",
        body: "a 0x80000000 & 32 << =s
            a 23 >> 0xff & =e
            a 0x7fffff & =x
            e 0xff == if
                x zero if s 0x7ff0000000000000 | return end
                0x7ff8000000000000 return
            end
            e zero if s 0x380 x 39 << call:__fol_f64_normal return end
            s e 896 + 52 << | x 29 << |",
        gives: true,
    },
];

/// A support function ready for the compiler.
pub(super) struct Function {
    pub name: &'static str,
    pub signature: Signature,
    pub body: Body,
}

/// Every support function. `index_of` numbers the functions they call.
pub(super) fn functions(index_of: impl Fn(&str) -> Option<u32>) -> Result<Vec<Function>, String> {
    SUPPORT
        .iter()
        .map(|support| {
            Ok(Function {
                name: support.name,
                signature: support.signature(),
                body: write_body(support, &index_of)?,
            })
        })
        .collect()
}

pub(super) fn names() -> impl Iterator<Item = &'static str> {
    SUPPORT.iter().map(|support| support.name)
}
