//! Support functions written as postfix words.
//!
//! Locals, parameters and results are 64 bits wide; comparisons give a 32-bit
//! truth for `if` and `brif`.

use crate::direct::wasm::encode::{Body, Code, Op, Signature, Type};

pub(super) struct Support {
    pub name: &'static str,
    pub params: &'static str,
    pub locals: &'static str,
    pub body: &'static str,
    /// Whether the function gives a value.
    pub gives: bool,
}

impl Support {
    pub fn signature(&self) -> Signature {
        Signature {
            params: vec![Type::I64; self.params.split_whitespace().count()],
            results: vec![Type::I64; usize::from(self.gives)],
        }
    }
}

pub(super) fn number(word: &str) -> Option<i64> {
    match word.strip_prefix("0x") {
        Some(digits) => u64::from_str_radix(digits, 16)
            .ok()
            .map(|value| value as i64),
        None => word.parse().ok(),
    }
}

/// Writes the words of a function as WebAssembly operations.
pub(super) fn write_body(
    support: &Support,
    index_of: impl Fn(&str) -> Option<u32>,
) -> Result<Body, String> {
    let unknown = |word: &str| format!("unknown word '{word}' in {}", support.name);
    let params: Vec<&str> = support.params.split_whitespace().collect();
    let names: Vec<&str> = params
        .iter()
        .copied()
        .chain(support.locals.split_whitespace())
        .collect();
    let local = |name: &str| {
        names
            .iter()
            .position(|&known| known == name)
            .map(|index| index as u32)
    };
    let mut code = Code::default();
    let mut kinds = vec![Type::I64; names.len() - params.len()];
    let divisor = names.len() as u32;
    if support.body.contains("div32") {
        kinds.push(Type::I32);
    }
    for word in support.body.split_whitespace() {
        match word {
            "+" => code.op(Op::ADD64),
            "-" => code.op(Op::SUB64),
            "*" => code.op(Op::MUL64),
            "&" => code.op(Op::AND64),
            "|" => code.op(Op::OR64),
            "^" => code.op(Op::XOR64),
            "<<" => code.op(Op::SHL64),
            ">>" => code.op(Op::SHR_U64),
            ">>s" => code.op(Op::SHR_S64),
            "clz" => code.op(Op::CLZ64),
            "==" => code.op(Op::EQ64),
            "!=" => code.op(Op::NE64),
            "<u" => code.op(Op::LT_U64),
            ">u" => code.op(Op::GT_U64),
            ">=u" => code.op(Op::GE_U64),
            "<s" => code.op(Op::LT_S64),
            ">=s" => code.op(Op::GE_S64),
            "zero" => code.op(Op::EQZ64),
            "not" => code.op(Op::EQZ32),
            "and" => code.op(Op::AND32),
            "or" => code.op(Op::OR32),
            "wide" => code.op(Op::EXTEND_U),
            "low" => {
                code.int(Type::I64, 0xffff_ffff);
                code.op(Op::AND64);
            }
            "div32" => {
                code.op(Op::WRAP);
                code.set(divisor);
                code.op(Op::WRAP);
                code.get(divisor);
                code.op(Op::DIV_U32);
                code.op(Op::EXTEND_U);
            }
            "if" => code.if_(),
            "else" => code.else_(),
            "loop" => code.loop_(),
            "end" => code.end(),
            "brif:0" => code.br_if(0),
            "return" => code.return_(),
            "trap" => code.unreachable(),
            _ => {
                if let Some(index) = local(word) {
                    code.get(index);
                } else if let Some(value) = number(word) {
                    code.int(Type::I64, value);
                } else if let Some(name) = word.strip_prefix('=') {
                    code.set(local(name).ok_or_else(|| unknown(word))?);
                } else {
                    let index = word
                        .strip_prefix("call:")
                        .and_then(&index_of)
                        .ok_or_else(|| unknown(word))?;
                    code.call(index);
                }
            }
        }
    }
    code.return_();
    Ok(Body {
        locals: kinds,
        code,
        ..Body::default()
    })
}
