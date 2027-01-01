//! Condition flags across a translated function.
//!
//! x86-64 and AArch64 set their flags differently, most visibly the carry after
//! a subtraction. The pass finds which flags are read after each instruction and
//! which kind of instruction set them.

use crate::direct::x86_64::machine::JUMP_TABLE;
use asma::ir::{FunctionItem, Instruction, Operand};
use fol_types::tables::HashMap;

pub const CF: u8 = 1;
pub const ZF: u8 = 2;
pub const SF: u8 = 4;
pub const OF: u8 = 8;
pub const PF: u8 = 16;
pub const ALL: u8 = 31;

/// How the carry flag is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carry {
    /// C is the carry.
    Set,
    /// C is the inverted borrow.
    Clear,
    /// Z is clear when there was a carry.
    NotZero,
    /// There was none.
    None,
}

/// What NZCV holds after a flag-setting instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Sub,
    Add,
    /// The same for operations that also took a carry.
    SubCarry,
    AddCarry,
    /// N and Z of a result, with neither carry nor overflow.
    Logic,
    /// A comparison of floats.
    Float,
    /// Z is clear when a multiplication overflowed.
    Product,
    /// Z is clear when the tested bit was set.
    Bit,
    /// The carry of an earlier instruction, with the result in the flag register.
    Result(Carry),
}

impl Kind {
    /// The kind for a processor whose own flags tell the same with a carry and
    /// without one.
    pub fn without_carry(self) -> Self {
        match self {
            Self::SubCarry => Self::Sub,
            Self::AddCarry => Self::Add,
            other => other,
        }
    }

    /// Where the carry is; `None` when no single flag tells it.
    pub fn carry(self) -> Option<Carry> {
        Some(match self {
            Self::Sub | Self::SubCarry => Carry::Clear,
            Self::Add | Self::AddCarry => Carry::Set,
            Self::Logic => Carry::None,
            Self::Float => return None,
            Self::Product | Self::Bit => Carry::NotZero,
            Self::Result(carry) => carry,
        })
    }
}

/// The condition of a `jcc`, `setcc` or `cmovcc` in its shortest spelling.
pub fn condition(mnemonic: &str) -> Option<&'static str> {
    let suffix = mnemonic
        .strip_prefix("set")
        .or_else(|| mnemonic.strip_prefix("cmov"))
        .or_else(|| mnemonic.strip_prefix('j').filter(|rest| *rest != "mp"))?;
    Some(match suffix {
        "o" => "o",
        "no" => "no",
        "b" | "c" | "nae" => "b",
        "ae" | "nc" | "nb" => "ae",
        "e" | "z" => "e",
        "ne" | "nz" => "ne",
        "be" | "na" => "be",
        "a" | "nbe" => "a",
        "s" => "s",
        "ns" => "ns",
        "p" | "pe" => "p",
        "np" | "po" => "np",
        "l" | "nge" => "l",
        "ge" | "nl" => "ge",
        "le" | "ng" => "le",
        "g" | "nle" => "g",
        _ => return None,
    })
}

fn condition_reads(condition: &str) -> u8 {
    match condition {
        "o" | "no" => OF,
        "b" | "ae" => CF,
        "e" | "ne" => ZF,
        "be" | "a" => CF | ZF,
        "s" | "ns" => SF,
        "p" | "np" => PF,
        "l" | "ge" => SF | OF,
        _ => ZF | SF | OF,
    }
}

fn reads(inst: &Instruction) -> u8 {
    match inst.mnemonic.as_str() {
        "adc" | "sbb" | "rcr" | "rcl" => CF,
        other => condition(other).map_or(0, condition_reads),
    }
}

fn writes(inst: &Instruction) -> u8 {
    match inst.mnemonic.as_str() {
        "add" | "adc" | "sub" | "sbb" | "cmp" | "neg" | "and" | "or" | "xor" | "test" | "shl"
        | "sal" | "shr" | "sar" | "imul" | "mul" | "div" | "idiv" | "ucomisd" | "ucomiss"
        | "comisd" | "comiss" | "cmpxchg" | "xadd" | "bsf" | "bsr" | "popcnt" | "tzcnt"
        | "lzcnt" | "call" | "syscall" => ALL,
        "inc" | "dec" => ALL & !CF,
        "bt" | "bts" | "btr" | "btc" => CF,
        "rol" | "ror" | "rcr" | "rcl" => CF | OF,
        _ => 0,
    }
}

/// The kind an instruction leaves, given the kind before it and what is read
/// after it.
fn leaves(inst: &Instruction, before: Option<Kind>, live: u8) -> Option<Kind> {
    match inst.mnemonic.as_str() {
        "adc" => Some(Kind::AddCarry),
        "sbb" => Some(Kind::SubCarry),
        "add" | "xadd" => Some(Kind::Add),
        "sub" | "cmp" | "neg" | "cmpxchg" => Some(Kind::Sub),
        "inc" | "dec" if live & CF != 0 => Some(Kind::Result(before?.carry()?)),
        "inc" => Some(Kind::Add),
        "dec" => Some(Kind::Sub),
        "and" | "or" | "xor" | "test" | "bsf" | "bsr" | "popcnt" | "tzcnt" | "lzcnt" => {
            Some(Kind::Logic)
        }
        "shl" | "sal" | "shr" | "sar" if live & CF != 0 => Some(Kind::Bit),
        "shl" | "sal" | "shr" | "sar" => Some(Kind::Logic),
        "rol" | "ror" | "rcr" | "rcl" if live & CF != 0 => Some(Kind::Bit),
        "bt" | "bts" | "btr" | "btc" if live & CF != 0 => Some(Kind::Bit),
        "imul" | "mul" => Some(Kind::Product),
        "ucomisd" | "ucomiss" | "comisd" | "comiss" => Some(Kind::Float),
        "div" | "idiv" | "call" | "syscall" => None,
        _ => before,
    }
}

pub struct Flags {
    /// The flags read after each item before they are set again.
    pub live_after: Vec<u8>,
    /// The kind of the flags before each item; `None` when they are not known.
    pub before: Vec<Option<Kind>>,
}

/// The local labels a jump may go to and whether the next item may follow.
pub fn successors(inst: &Instruction) -> (Vec<&str>, bool) {
    let labels = inst.operands.iter().filter_map(|operand| match operand {
        Operand::Label(label) => Some(label.as_str()),
        _ => None,
    });
    match inst.mnemonic.as_str() {
        "jmp" | JUMP_TABLE => (labels.collect(), false),
        "ret" | "ud2" => (Vec::new(), false),
        name if condition(name).is_some() && name.starts_with('j') => (labels.collect(), true),
        _ => (Vec::new(), true),
    }
}

impl Flags {
    pub fn of(items: &[FunctionItem]) -> Self {
        let labels: HashMap<&str, usize> = items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| match item {
                FunctionItem::Label { name, .. } => Some((name.as_str(), index)),
                _ => None,
            })
            .collect();
        let edges: Vec<(Vec<usize>, bool)> = items
            .iter()
            .map(|item| match item {
                FunctionItem::Inst(inst) => {
                    let (ways, falls) = successors(inst);
                    let ways = ways.iter().filter_map(|name| labels.get(name).copied());
                    (ways.collect(), falls)
                }
                _ => (Vec::new(), true),
            })
            .collect();

        let count = items.len();
        let mut live_after = vec![0_u8; count];
        let mut live_before = vec![0_u8; count + 1];
        let mut changed = true;
        while changed {
            changed = false;
            for index in (0..count).rev() {
                let (ways, falls) = (&edges[index].0, edges[index].1);
                let mut live = ways.iter().fold(0, |live, &way| live | live_before[way]);
                if falls {
                    live |= live_before[index + 1];
                }
                live_after[index] = live;
                let entering = match &items[index] {
                    FunctionItem::Inst(inst) => (live & !writes(inst)) | reads(inst),
                    _ => live,
                };
                changed |= live_before[index] != entering;
                live_before[index] = entering;
            }
        }

        // Kinds that disagree at a label are not known there.
        let mut reached = vec![false; count + 1];
        let mut before: Vec<Option<Kind>> = vec![None; count + 1];
        let mut pending = vec![0_usize];
        reached[0] = true;
        while let Some(index) = pending.pop() {
            if index == count {
                continue;
            }
            let after = match &items[index] {
                FunctionItem::Inst(inst) => leaves(inst, before[index], live_after[index]),
                _ => before[index],
            };
            let (ways, falls) = (&edges[index].0, edges[index].1);
            for next in ways.iter().copied().chain(falls.then_some(index + 1)) {
                let joined = match (before[next], after) {
                    _ if !reached[next] => after,
                    (known, new) if known == new => new,
                    (Some(known), Some(new))
                        if live_before[next] == CF && known.carry() == new.carry() =>
                    {
                        new.carry().map(Kind::Result)
                    }
                    _ => None,
                };
                if !reached[next] || before[next] != joined {
                    reached[next] = true;
                    before[next] = joined;
                    pending.push(next);
                }
            }
        }
        before.truncate(count);
        Self { live_after, before }
    }
}
