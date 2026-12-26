//! 128-bit integers and float remainders for targets without a runtime.
//!
//! A 128-bit value is two parameters, the lower half first. A mode of 1 checks
//! an unsigned result and a mode of 2 a signed one. For a division, 1 asks for
//! the remainder and 2 for a signed result.

use super::postfix::Support;
use fol_lower::{LoweredBinaryOp, LoweredBuiltinType, LoweredOperand, LoweredType};
use fol_types::IntWidth;

const ADD: &str = "__fol_wide_add";
pub(super) const SUB: &str = "__fol_wide_sub";
pub(super) const MUL: &str = "__fol_wide_mul";
const DIV: &str = "__fol_wide_div";
pub(super) const COMPARE: &str = "__fol_wide_compare";
pub(super) const HIGH: &str = "__fol_wide_high";
pub(super) const FLOAT_REM: &str = "__fol_float_rem";

/// Whether a 128-bit integer type is signed.
pub(super) fn signedness(ty: Option<&LoweredType>) -> Option<bool> {
    match ty {
        Some(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I128))) => Some(true),
        Some(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::U128))) => Some(false),
        _ => None,
    }
}

/// The lower and upper half of an integer constant.
pub(super) fn halves(operand: &LoweredOperand) -> Option<(i64, i64)> {
    let value = match operand {
        LoweredOperand::Int(value) => *value as u128,
        LoweredOperand::UInt(value) => *value,
        _ => return None,
    };
    Some((value as i64, (value >> 64) as i64))
}

/// The function that computes `op`, and its mode.
pub(super) fn binary(
    op: LoweredBinaryOp,
    signed: bool,
    checked: bool,
) -> Option<(&'static str, i64)> {
    let mode = overflow_mode(checked, signed);
    let division = if signed { 2 } else { 0 };
    match op {
        LoweredBinaryOp::Add => Some((ADD, mode)),
        LoweredBinaryOp::Sub => Some((SUB, mode)),
        LoweredBinaryOp::Mul => Some((MUL, mode)),
        LoweredBinaryOp::Div => Some((DIV, division)),
        LoweredBinaryOp::Mod => Some((DIV, division | 1)),
        _ => None,
    }
}

pub(super) fn support(name: &str) -> Option<&'static Support> {
    SUPPORT.iter().find(|support| support.name == name)
}

/// The mode for a sum, a difference or a product.
pub(super) fn overflow_mode(checked: bool, signed: bool) -> i64 {
    match (checked, signed) {
        (false, _) => 0,
        (true, false) => 1,
        (true, true) => 2,
    }
}

const SUPPORT: &[Support] = &[
    Support {
        name: ADD,
        params: "dst a ah b bh mode",
        locals: "l h c",
        body: "a b + =l
            l a <u wide =c
            ah bh + =h
            mode 1 == if h ah <u h c + h <u or if trap end end
            h c + =h
            mode 2 == if ah h ^ bh h ^ & 0 <s if trap end end
            @dst l !0
            @dst h !8",
        gives: false,
    },
    Support {
        name: SUB,
        params: "dst a ah b bh mode",
        locals: "h c",
        body: "a b <u wide =c
            ah bh - c - =h
            mode 1 == if ah bh <u ah bh == a b <u and or if trap end end
            mode 2 == if ah bh ^ ah h ^ & 0 <s if trap end end
            @dst a b - !0
            @dst h !8",
        gives: false,
    },
    // The upper half of the product of two unsigned numbers.
    Support {
        name: HIGH,
        params: "a b",
        locals: "m h",
        body: "a low b low * 32 >> =m
            a 32 >> b low * m + =h
            a low b 32 >> * h low + =m
            a 32 >> b 32 >> * h 32 >> + m 32 >> +",
        gives: true,
    },
    Support {
        name: MUL,
        params: "dst a ah b bh mode",
        locals: "s x l h",
        body: "mode 2 == if
                ah bh ^ 63 >> =s
                ah 0 <s if 0 a - =a ah -1 ^ a zero wide + =ah end
                bh 0 <s if 0 b - =b bh -1 ^ b zero wide + =bh end
            end
            ah b * a bh * + =x
            a b * =l
            a b call:__fol_wide_high x + =h
            mode 0 != if
                ah 0 != bh 0 != and
                ah b call:__fol_wide_high 0 != or
                a bh call:__fol_wide_high 0 != or
                h x <u or if trap end
                mode 2 == if
                    h 0 <s if
                        s zero h 0x8000000000000000 != or l 0 != or if trap end
                    end
                end
            end
            s 0 != if 0 l - =l h -1 ^ l zero wide + =h end
            @dst l !0
            @dst h !8",
        gives: false,
    },
    Support {
        name: DIV,
        params: "dst a ah b bh mode",
        locals: "s t n q p r",
        body: "b bh | zero if trap end
            mode 2 & 0 != if
                a zero ah 0x8000000000000000 == and b bh & -1 == and if trap end
                ah 63 >> =t
                ah bh ^ 63 >> =s
                ah 0 <s if 0 a - =a ah -1 ^ a zero wide + =ah end
                bh 0 <s if 0 b - =b bh -1 ^ b zero wide + =bh end
            end
            ah bh | zero if
                a b /u =q
                a q b * - =a
            else
                ah bh <u ah bh == a b <u and or not if
                    bh zero if b clz 64 + =n else bh clz =n end
                    ah zero if n a clz 64 + - =n else n ah clz - =n end
                    n 64 & 0 != if b =bh 0 =b end
                    n 63 & 0 != if
                        bh n 63 & << b 64 n 63 & - >> | =bh
                        b n 63 & << =b
                    end
                    loop
                        p 1 << q 63 >> | =p
                        q 1 << =q
                        ah bh <u ah bh == a b <u and or not if
                            a b <u wide =r
                            ah bh - r - =ah
                            a b - =a
                            q 1 | =q
                        end
                        b 1 >> bh 63 << | =b
                        bh 1 >> =bh
                        n 1 - =n
                        n 0 >=s brif:0
                    end
                end
            end
            mode 1 & 0 != if a =q ah =p t =s end
            s 0 != if 0 q - =q p -1 ^ q zero wide + =p end
            @dst q !0
            @dst p !8",
        gives: false,
    },
    // Gives -1, 0 or 1.
    Support {
        name: COMPARE,
        params: "a ah b bh signed",
        locals: "",
        body: "signed 0 != if
                ah 0x8000000000000000 ^ =ah
                bh 0x8000000000000000 ^ =bh
            end
            ah bh == if
                a b == if 0 return end
                a =ah
                b =bh
            end
            ah bh <u if -1 return end
            1",
        gives: true,
    },
    // The bits of the remainder of two 64-bit floats, which is always exact.
    Support {
        name: FLOAT_REM,
        params: "a b",
        locals: "s d e n",
        body: "a 0x8000000000000000 & =s
            a 0x7fffffffffffffff & =a
            b 0x7fffffffffffffff & =b
            a 0x7ff0000000000000 >=u b 0x7ff0000000000000 >u or b zero or if
                0x7ff8000000000000 return
            end
            a b <u if a s | return end
            a 52 >> =d
            a 0xfffffffffffff & =a
            d zero if
                a clz 11 - =n
                a n << =a
                1 n - =d
            else a 0x10000000000000 | =a end
            b 52 >> =e
            b 0xfffffffffffff & =b
            e zero if
                b clz 11 - =n
                b n << =b
                1 n - =e
            else b 0x10000000000000 | =b end
            loop
                a b >=u if a b - =a end
                d e - =n
                n 0 != if a 1 << =a end
                d 1 - =d
                n 0 != brif:0
            end
            a zero if s return end
            a clz 11 - =n
            a n << =a
            e n - =e
            e 1 <s if a 1 e - >> s | return end
            a 0xfffffffffffff & e 52 << | s |",
        gives: true,
    },
];
