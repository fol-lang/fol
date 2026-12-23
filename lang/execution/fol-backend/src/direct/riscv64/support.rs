//! Compiles postfix support functions for 64-bit RISC-V.

use super::emit::*;
use super::instr::emit_soft_clz;
use super::make_asma_function;
use crate::direct::postfix::{number, Support};
use crate::direct::wide;
use asma::ir::{Function, Operand};

/// Registers that hold the operand stack.
const STACK: [u8; 8] = [A0, A1, A2, A3, A4, A5, A6, A7];

enum Open {
    Loop(String),
    If { otherwise: String, depth: usize },
    Else { done: String, depth: usize },
}

fn three(b: &mut FnBuilder, mnemonic: &str, to: u8, left: u8, right: u8) {
    b.emit3(
        mnemonic,
        Operand::Reg(rgpr(to)),
        Operand::Reg(rgpr(left)),
        Operand::Reg(rgpr(right)),
    );
}

fn with_number(b: &mut FnBuilder, mnemonic: &str, to: u8, value: i64) {
    b.emit3(
        mnemonic,
        Operand::Reg(rgpr(to)),
        Operand::Reg(rgpr(to)),
        Operand::Imm(value),
    );
}

fn truth(b: &mut FnBuilder, mnemonic: &str, to: u8) {
    b.emit2(mnemonic, Operand::Reg(rgpr(to)), Operand::Reg(rgpr(to)));
}

/// Applies a word that takes two values and gives one.
fn binary(b: &mut FnBuilder, word: &str, to: u8, left: u8, right: u8) -> bool {
    let (mnemonic, swapped) = match word {
        "+" => ("add", false),
        "-" | "==" | "!=" => ("sub", false),
        "*" => ("mul", false),
        "/u" => ("divu", false),
        "&" | "and" => ("and", false),
        "|" | "or" => ("or", false),
        "^" => ("xor", false),
        "<<" => ("sll", false),
        ">>" => ("srl", false),
        ">>s" => ("sra", false),
        "<u" | ">=u" => ("sltu", false),
        ">u" => ("sltu", true),
        "<s" | ">=s" => ("slt", false),
        _ if word.strip_prefix("call:") == Some(wide::HIGH) => ("mulhu", false),
        _ => return false,
    };
    let (left, right) = if swapped {
        (right, left)
    } else {
        (left, right)
    };
    three(b, mnemonic, to, left, right);
    match word {
        "==" => truth(b, "seqz", to),
        "!=" => truth(b, "snez", to),
        ">=u" | ">=s" => with_number(b, "xori", to, 1),
        _ => {}
    }
    true
}

/// Writes a support function that calls no other function.
pub(super) fn write(support: &Support) -> Result<Function, String> {
    let params = support.params.split_whitespace().count();
    let names: Vec<&str> = support
        .params
        .split_whitespace()
        .chain(support.locals.split_whitespace())
        .collect();
    let place = |name: &str| {
        names
            .iter()
            .position(|&known| known == name)
            .map(|index| -(RV64_CALLEE_SAVED_BYTES as i64) - 8 * (index as i64 + 1))
    };
    let frame = (names.len() as u64 * 8).next_multiple_of(16);
    let mut b = FnBuilder::new(support.name);
    b.emit_prologue(frame);
    for (index, name) in names.iter().enumerate() {
        let from = if index < params { STACK[index] } else { ZERO };
        b.store_gpr_to_mem(S0, place(name).unwrap_or_default(), from, 8);
    }

    let mut depth = 0usize;
    let mut open = Vec::new();
    for word in support.body.split_whitespace() {
        let wrong = || format!("'{word}' does not fit in {}", support.name);
        let top = |depth: usize, below: usize| {
            depth
                .checked_sub(below + 1)
                .and_then(|index| STACK.get(index).copied())
                .ok_or_else(wrong)
        };
        let value = word.strip_prefix('@').unwrap_or(word);
        if let Some(offset) = place(value) {
            depth += 1;
            b.load_u64_from_mem(top(depth, 0)?, S0, offset);
            continue;
        }
        if let Some(constant) = number(word) {
            depth += 1;
            b.emit_mov_i64(top(depth, 0)?, constant);
            continue;
        }
        if let Some(name) = word.strip_prefix('=').filter(|name| place(name).is_some()) {
            b.store_gpr_to_mem(S0, place(name).ok_or_else(wrong)?, top(depth, 0)?, 8);
            depth -= 1;
            continue;
        }
        match word {
            "clz" => emit_soft_clz(&mut b, top(depth, 0)?),
            "zero" | "not" => truth(&mut b, "seqz", top(depth, 0)?),
            "wide" => {}
            "low" => {
                with_number(&mut b, "slli", top(depth, 0)?, 32);
                with_number(&mut b, "srli", top(depth, 0)?, 32);
            }
            "!0" | "!8" => {
                let offset = if word == "!0" { 0 } else { 8 };
                b.store_gpr_to_mem(top(depth, 1)?, offset, top(depth, 0)?, 8);
                depth -= 2;
            }
            "if" => {
                let otherwise = b.fresh_label("else");
                b.b_far("beq", top(depth, 0)?, ZERO, otherwise.clone());
                depth -= 1;
                open.push(Open::If { otherwise, depth });
            }
            "else" => {
                let Some(Open::If {
                    otherwise,
                    depth: before,
                }) = open.pop()
                else {
                    return Err(wrong());
                };
                let done = b.fresh_label("done");
                b.j_label(done.clone());
                b.label(otherwise);
                depth = before;
                open.push(Open::Else { done, depth });
            }
            "loop" => {
                let again = b.fresh_label("loop");
                b.label(again.clone());
                open.push(Open::Loop(again));
            }
            "brif:0" => {
                let Some(Open::Loop(again)) = open.last() else {
                    return Err(wrong());
                };
                b.b_far("bne", top(depth, 0)?, ZERO, again.clone());
                depth -= 1;
            }
            "end" => match open.pop().ok_or_else(wrong)? {
                Open::Loop(_) => {}
                Open::If {
                    otherwise: label,
                    depth: before,
                }
                | Open::Else {
                    done: label,
                    depth: before,
                } => {
                    b.label(label);
                    depth = before;
                }
            },
            "return" => {
                b.mov_rr(A0, top(depth, 0)?);
                b.j_label(b.epilogue_label.clone());
            }
            "trap" => b.emit_trap(),
            _ => {
                let (left, right) = (top(depth, 1)?, top(depth, 0)?);
                if !binary(&mut b, word, left, left, right) {
                    return Err(wrong());
                }
                depth -= 1;
            }
        }
    }
    if !open.is_empty() || depth != usize::from(support.gives) {
        return Err(format!("{} is not balanced", support.name));
    }
    b.emit_epilogue(frame);
    Ok(make_asma_function(support.name.to_string(), false, b.items))
}
