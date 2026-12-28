//! Privileged RISC-V instructions and address pseudo-instructions, turned into
//! forms the assembler encodes.

use asma::arch::riscv64::regs::gpr;
use asma::ir::{
    DataItem, Function, FunctionItem, Instruction, MemAddr, Operand, Reg, RelocModifier, SymbolRef,
};
use asma::target::Arch;

/// Rewrites the privileged and address instructions of `function`.
pub(super) fn lower(function: &mut Function) -> Result<(), String> {
    let mut items = Vec::with_capacity(function.items.len());
    for item in std::mem::take(&mut function.items) {
        let FunctionItem::Inst(inst) = &item else {
            items.push(item);
            continue;
        };
        if let Some(word) = privileged(inst)? {
            items.push(FunctionItem::Data(DataItem::U32(word)));
            continue;
        }
        match (inst.mnemonic.as_str(), inst.operands.as_slice()) {
            ("la", [Operand::Reg(target), Operand::Symbol(symbol)]) => {
                items.extend(address(target, symbol));
            }
            ("call.t0", [Operand::Symbol(symbol)]) => {
                let link = gpr(T0);
                items.extend(address(&link, symbol));
                items.push(instruction(
                    "jalr",
                    vec![
                        Operand::Reg(link.clone()),
                        Operand::Mem(MemAddr {
                            base: Some(link),
                            ..MemAddr::default()
                        }),
                    ],
                ));
            }
            _ => items.push(item),
        }
    }
    function.items = items;
    Ok(())
}

/// Loads the address of `symbol` with an `auipc` and `addi` pair.
fn address(target: &Reg, symbol: &SymbolRef) -> [FunctionItem; 2] {
    let with = |modifier| {
        Operand::Symbol(SymbolRef {
            modifier,
            ..symbol.clone()
        })
    };
    [
        instruction(
            "auipc",
            vec![Operand::Reg(target.clone()), with(RelocModifier::PcrelHi)],
        ),
        instruction(
            "addi",
            vec![
                Operand::Reg(target.clone()),
                Operand::Reg(target.clone()),
                with(RelocModifier::PcrelLo),
            ],
        ),
    ]
}

fn csr_number(name: &str) -> Option<u32> {
    Some(match name {
        "fflags" => 0x001,
        "frm" => 0x002,
        "fcsr" => 0x003,
        "sstatus" => 0x100,
        "sie" => 0x104,
        "stvec" => 0x105,
        "scounteren" => 0x106,
        "sscratch" => 0x140,
        "sepc" => 0x141,
        "scause" => 0x142,
        "stval" => 0x143,
        "sip" => 0x144,
        "satp" => 0x180,
        "cycle" => 0xc00,
        "time" => 0xc01,
        "instret" => 0xc02,
        _ => return None,
    })
}

/// Encodes a system instruction, or gives nothing for any other.
fn privileged(inst: &Instruction) -> Result<Option<u32>, String> {
    let fixed = match inst.mnemonic.as_str() {
        "sret" => Some(0x1020_0073),
        "wfi" => Some(0x1050_0073),
        "sfence.vma" => Some(0x1200_0073),
        "fence.i" => Some(0x0000_100f),
        _ => None,
    };
    if fixed.is_some() && inst.operands.is_empty() {
        return Ok(fixed);
    }
    if !inst.mnemonic.starts_with("csr") {
        return Ok(None);
    }

    let refuse = || format!("invalid operands for {}", inst.mnemonic);
    let register = |reg: &Reg| u32::from(reg.id);
    let (target, name, source, immediate) = match inst.operands.as_slice() {
        [Operand::Reg(target), Operand::SysReg(name)] if inst.mnemonic == "csrr" => {
            (register(target), name, 0, false)
        }
        [Operand::SysReg(name), Operand::Reg(source)] => (0, name, register(source), false),
        [Operand::SysReg(name), Operand::Imm(value)] => (0, name, *value as u32, true),
        [Operand::Reg(target), Operand::SysReg(name), Operand::Reg(source)] => {
            (register(target), name, register(source), false)
        }
        [Operand::Reg(target), Operand::SysReg(name), Operand::Imm(value)] => {
            (register(target), name, *value as u32, true)
        }
        _ => return Err(refuse()),
    };
    let operation = match (inst.mnemonic.as_str(), immediate) {
        ("csrw" | "csrrw", false) => 1,
        ("csrr" | "csrs" | "csrrs", false) => 2,
        ("csrc" | "csrrc", false) => 3,
        ("csrwi" | "csrrwi", true) => 5,
        ("csrsi" | "csrrsi", true) => 6,
        ("csrci" | "csrrci", true) => 7,
        _ => return Err(refuse()),
    };
    if source > 31 {
        return Err(refuse());
    }
    let number = csr_number(name).ok_or_else(|| format!("unknown control register '{name}'"))?;
    Ok(Some(
        number << 20 | source << 15 | operation << 12 | target << 7 | 0x73,
    ))
}

const T0: u8 = 5;

fn instruction(mnemonic: &str, operands: Vec<Operand>) -> FunctionItem {
    FunctionItem::Inst(Instruction::new(Arch::Riscv64, mnemonic, operands))
}
