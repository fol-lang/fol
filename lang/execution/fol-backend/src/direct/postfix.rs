//! Support functions written as postfix words.
//!
//! Locals, parameters and results are 64 bits wide; comparisons give a 32-bit
//! truth for `if` and `brif`.

use super::wasm32::encode::{BlockType, FuncType, ValType, WasmBody};

pub(super) struct Support {
    pub name: &'static str,
    pub params: &'static str,
    pub locals: &'static str,
    pub body: &'static str,
    /// Whether the function gives a value.
    pub gives: bool,
}

impl Support {
    pub fn signature(&self) -> FuncType {
        FuncType {
            params: vec![ValType::I64; self.params.split_whitespace().count()],
            results: vec![ValType::I64; usize::from(self.gives)],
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
) -> Result<Vec<u8>, String> {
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
    let mut b = WasmBody::new(params.len() as u32);
    for _ in params.len()..names.len() {
        b.add_local(ValType::I64);
    }
    let divisor = support
        .body
        .contains("div32")
        .then(|| b.add_local(ValType::I32));
    for word in support.body.split_whitespace() {
        match word {
            "+" => b.i64_add(),
            "-" => b.i64_sub(),
            "*" => b.i64_mul(),
            "&" => b.i64_and(),
            "|" => b.i64_or(),
            "^" => b.i64_xor(),
            "<<" => b.i64_shl(),
            ">>" => b.i64_shr_u(),
            ">>s" => b.i64_shr_s(),
            "clz" => b.i64_clz(),
            "==" => b.i64_eq(),
            "!=" => b.i64_ne(),
            "<u" => b.i64_lt_u(),
            ">u" => b.i64_gt_u(),
            ">=u" => b.i64_ge_u(),
            "<s" => b.i64_lt_s(),
            ">=s" => b.i64_ge_s(),
            "zero" => b.i64_eqz(),
            "not" => b.i32_eqz(),
            "and" => b.i32_and(),
            "or" => b.i32_or(),
            "wide" => b.i64_extend_i32_u(),
            "low" => {
                b.i64_const(0xffff_ffff);
                b.i64_and();
            }
            "/u" => b.i64_div_u(),
            "!0" => b.i64_store(0),
            "!8" => b.i64_store(8),
            "div32" => {
                let divisor = divisor.unwrap_or(0);
                b.i32_wrap_i64();
                b.local_set(divisor);
                b.i32_wrap_i64();
                b.local_get(divisor);
                b.i32_div_u();
                b.i64_extend_i32_u();
            }
            "if" => b.if_block(BlockType::Empty),
            "else" => b.else_block(),
            "loop" => b.loop_block(BlockType::Empty),
            "end" => b.end(),
            "brif:0" => b.br_if(0),
            "return" => b.ret(),
            "trap" => b.unreachable(),
            _ => {
                if let Some(index) = local(word) {
                    b.local_get(index);
                } else if let Some(value) = number(word) {
                    b.i64_const(value);
                } else if let Some(name) = word.strip_prefix('=') {
                    b.local_set(local(name).ok_or_else(|| unknown(word))?);
                } else if let Some(name) = word.strip_prefix('@') {
                    b.local_get(local(name).ok_or_else(|| unknown(word))?);
                    b.i32_wrap_i64();
                } else {
                    let index = word
                        .strip_prefix("call:")
                        .and_then(&index_of)
                        .ok_or_else(|| unknown(word))?;
                    b.call(index);
                }
            }
        }
    }
    Ok(b.finish())
}
