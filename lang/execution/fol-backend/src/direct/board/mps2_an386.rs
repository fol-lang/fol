//! Links a program with the support code of Arm's MPS2 board with the AN386
//! Cortex-M4 image.

use super::elf::{Contents, Executable, Part, Segment, Symbol, EXECUTE, READ, WRITE};
use super::reject;
use crate::direct::thumb::encode::{
    Access, Assembled, Code, Cond, Op, LR, R0, R1, R12, R2, R3, SP,
};
use crate::direct::thumb::{Program, CONSTANTS, GLOBALS, STACK_LIMIT};
use crate::BackendResult;
use fol_types::tables::HashMap;

const BOOT_BYTES: u32 = 4 * 1024 * 1024;
const RAM: u32 = 0x2000_0000;
const STACK_TOP: u32 = RAM + 64 * 1024;
const STACK_GUARD: u32 = STACK_TOP - 16 * 1024;
const FAULT_RESERVE: u32 = 512;
const GUARD_WORD: u32 = 0x464f_4c21;
const VECTOR_BYTES: u32 = 192;
const UART: u32 = 0x4000_4000;
const UART_STATE: u32 = 4;
const UART_CONTROL: u32 = 8;
const UART_BAUD: u32 = 16;
const SYSTICK: u32 = 0xe000_e010;
const EM_ARM: u16 = 40;
const EABI5_SOFT_FLOAT: u32 = 0x0500_0200;

const RESET: &str = "__fol_reset";
const FAULT: &str = "__fol_board_fault";
const TICK: &str = "__fol_systick";
const HALT: &str = "__fol_board_halt";
const UART_INIT: &str = "__fol_uart_init";
const TICKS: &str = "__fol_ticks";
const BSS_END: &str = "__fol_bss_end";

const DISABLE_INTERRUPTS: u32 = 0xb672;
const ENABLE_INTERRUPTS: u32 = 0xb662;
const WAIT_FOR_INTERRUPT: u32 = 0xbf30;

pub(super) fn link(mut program: Program) -> BackendResult<Executable> {
    let entry = program.roots.concat();
    program.functions.extend(support(&entry).map_err(reject)?);
    program.keep_reachable(&[RESET, FAULT, TICK]);
    let vectors = vectors().map_err(reject)?;
    if !program.initial.is_empty() {
        return Err(reject("has data that starts with a value"));
    }

    let mut symbols = Vec::new();
    let mut define = |name: &str, address: u32, size: u32, is_function: bool| {
        symbols.push(Symbol {
            name: name.to_string(),
            address: u64::from(address),
            size: u64::from(size),
            is_function,
        });
    };
    let mut code = vec![vectors];
    code.extend(program.functions);
    code.push(program.routines);
    code.push(Assembled {
        name: CONSTANTS.to_string(),
        bytes: program.constants,
        relocations: Vec::new(),
    });
    // The addresses of functions and the constants come last.
    const DATA_PIECES: usize = 2;
    let mut starts = Vec::new();
    let mut end = 0u32;
    let mut code_end = 0;
    for (index, piece) in code.iter().enumerate() {
        let size = piece.bytes.len() as u32;
        let is_function = index != 0 && index + DATA_PIECES < code.len();
        starts.push(end);
        if size > 0 {
            define(&piece.name, end | u32::from(is_function), size, is_function);
        }
        end = (end + size).next_multiple_of(8);
        if index + DATA_PIECES < code.len() {
            code_end = end;
        }
    }
    if end > BOOT_BYTES {
        return Err(reject(format!("needs {end} bytes of code and has 4 MiB")));
    }
    let globals = RAM + 16;
    let bss_end = (globals + program.static_bytes).next_multiple_of(8);
    if bss_end > STACK_GUARD || program.static_bytes > STACK_TOP - RAM {
        return Err(reject(format!(
            "needs {} bytes of static data and has 48 KiB",
            program.static_bytes
        )));
    }
    define(TICKS, RAM, 4, false);
    define(GLOBALS, globals, program.static_bytes, false);
    define(BSS_END, bss_end, 0, false);
    define("__fol_stack_guard", STACK_GUARD, 0, false);
    define(STACK_LIMIT, bss_end + FAULT_RESERVE, 0, false);
    define("__fol_stack_top", STACK_TOP, 0, false);

    let mut addresses = HashMap::default();
    for symbol in &symbols {
        if addresses
            .insert(symbol.name.as_str(), symbol.address as u32)
            .is_some()
        {
            return Err(reject(format!("defines '{}' twice", symbol.name)));
        }
    }
    let resolve = |symbol: &str| {
        let (name, more) = symbol.split_once('+').unwrap_or((symbol, "0"));
        Some(addresses.get(name)?.wrapping_add(more.parse().ok()?))
    };
    let mut bytes = Vec::new();
    for (piece, start) in code.iter_mut().zip(starts) {
        piece.relocate(start, resolve).map_err(reject)?;
        bytes.resize(start as usize, 0);
        bytes.extend_from_slice(&piece.bytes);
    }
    bytes[..4].copy_from_slice(&STACK_TOP.to_le_bytes());
    bytes.resize(end as usize, 0);

    let entry = addresses[RESET];
    let table = bytes.split_off(code_end as usize);
    let text = bytes.split_off(VECTOR_BYTES as usize);
    let part = |name, address, contents| Part {
        name,
        address: u64::from(address),
        contents,
    };
    let mut fixed = vec![
        part(".vectors", 0, Contents::Bytes(bytes)),
        part(".text", VECTOR_BYTES, Contents::Bytes(text)),
    ];
    if !table.is_empty() {
        fixed.push(part(".rodata", code_end, Contents::Bytes(table)));
    }
    Ok(Executable {
        wide: false,
        machine: EM_ARM,
        flags: EABI5_SOFT_FLOAT,
        entry: u64::from(entry),
        page: 4,
        segments: vec![
            Segment {
                flags: READ | EXECUTE,
                load_address: 0,
                parts: fixed,
            },
            Segment {
                flags: READ | WRITE,
                load_address: u64::from(RAM),
                parts: vec![
                    part(".bss", RAM, Contents::Zero(u64::from(bss_end - RAM))),
                    part(
                        ".stack",
                        STACK_GUARD,
                        Contents::Zero(u64::from(STACK_TOP - STACK_GUARD)),
                    ),
                ],
            },
        ],
        symbols,
    })
}

/// The initial stack pointer's place, the reset address, the core exceptions
/// and the device interrupts.
fn vectors() -> Result<Assembled, String> {
    let mut code = Code::default();
    code.wide(0);
    for index in 1..VECTOR_BYTES / 4 {
        code.word(match index {
            1 => RESET,
            15 => TICK,
            _ => FAULT,
        });
    }
    code.assemble("__fol_vectors")
}

fn support(entry: &str) -> Result<Vec<Assembled>, String> {
    Ok(vec![
        reset(entry).assemble(RESET)?,
        uart_init().assemble(UART_INIT)?,
        tick().assemble(TICK)?,
        fault().assemble(FAULT)?,
        halt().assemble(HALT)?,
        ticks(false).assemble("__fol_board_ticks")?,
        ticks(true).assemble("__fol_board_idle")?,
        stack_ok().assemble("__fol_board_stack_ok")?,
        uart_try_read().assemble("__fol_board_uart_try_read")?,
        uart_try_write().assemble("__fol_board_uart_try_write")?,
    ])
}

/// Clears the static data, starts the devices and runs the program.
fn reset(entry: &str) -> Code {
    let mut code = Code::default();
    let (next, done) = (code.fresh(), code.fresh());
    code.narrow(DISABLE_INTERRUPTS);
    code.constant(R0, RAM);
    code.address(R1, BSS_END);
    code.constant_any(R2, 0);
    code.place(next);
    code.compare(R0, R1);
    code.branch_if(Cond::Hs, done);
    code.store(Access::Word, R2, R0, 0);
    code.op_constant(Op::Add, false, R0, R0, 4);
    code.branch(next);
    code.place(done);

    code.constant(R0, STACK_GUARD);
    code.constant(R1, GUARD_WORD);
    code.store(Access::Word, R1, R0, 0);
    code.call(UART_INIT);
    code.constant(R0, SYSTICK);
    code.constant(R1, 24_999);
    code.store(Access::Word, R1, R0, 4);
    code.constant_any(R1, 0);
    code.store(Access::Word, R1, R0, 8);
    code.constant_any(R1, 7);
    code.store(Access::Word, R1, R0, 0);
    code.narrow(ENABLE_INTERRUPTS);

    code.call(entry);
    code.call(HALT);
    code
}

fn uart_init() -> Code {
    let mut code = Code::default();
    code.constant(R0, UART);
    code.constant_any(R1, 217);
    code.store(Access::Word, R1, R0, UART_BAUD);
    code.constant_any(R1, 3);
    code.store(Access::Word, R1, R0, UART_CONTROL);
    code.return_to(LR);
    code
}

fn tick() -> Code {
    let mut code = Code::default();
    code.address(R0, TICKS);
    code.load(Access::Word, R1, R0, 0);
    code.op_constant(Op::Add, false, R1, R1, 1);
    code.store(Access::Word, R1, R0, 0);
    code.return_to(LR);
    code
}

/// Reports a fault on the serial port from a fresh stack and stops.
fn fault() -> Code {
    let mut code = Code::default();
    code.narrow(DISABLE_INTERRUPTS);
    code.constant(R0, STACK_TOP);
    code.mov(SP, R0);
    code.call(UART_INIT);
    for octet in *b"FOL-TRAP\n" {
        let (again, sent) = (code.fresh(), code.fresh());
        code.constant(R2, 1024);
        code.place(again);
        code.constant_any(R0, u32::from(octet));
        code.constant_any(R1, 0);
        code.push(&[R2, R3]);
        code.call("__fol_board_uart_try_write");
        code.pop(&[R2, R3]);
        code.compare_constant(R0, 0);
        code.branch_if(Cond::Ne, sent);
        code.op_constant(Op::Sub, true, R2, R2, 1);
        code.branch_if(Cond::Ne, again);
        code.place(sent);
    }
    code.call(HALT);
    code
}

fn halt() -> Code {
    let mut code = Code::default();
    let again = code.fresh();
    code.narrow(DISABLE_INTERRUPTS);
    code.constant(R0, SYSTICK);
    code.constant_any(R1, 0);
    code.store(Access::Word, R1, R0, 0);
    code.place(again);
    code.narrow(WAIT_FOR_INTERRUPT);
    code.branch(again);
    code
}

fn ticks(waits: bool) -> Code {
    let mut code = Code::default();
    if waits {
        code.narrow(WAIT_FOR_INTERRUPT);
    }
    code.address(R0, TICKS);
    code.load(Access::Word, R0, R0, 0);
    code.return_to(LR);
    code
}

fn stack_ok() -> Code {
    let mut code = Code::default();
    code.constant(R0, STACK_GUARD);
    code.load(Access::Word, R0, R0, 0);
    code.constant(R1, GUARD_WORD);
    code.compare(R0, R1);
    code.truth(R0, Cond::Eq);
    code.return_to(LR);
    code
}

/// Gives a byte, or -1 when there is none and -2 when some were lost.
fn uart_try_read() -> Code {
    let mut code = Code::default();
    let (kept, drained, ready) = (code.fresh(), code.fresh(), code.fresh());
    let failure = |code: &mut Code, value: i32| {
        code.constant(R0, value as u32);
        code.constant(R1, u32::MAX);
        code.return_to(LR);
    };
    code.constant(R3, UART);
    code.load(Access::Word, R2, R3, UART_STATE);
    code.op_constant(Op::And, true, R12, R2, 8);
    code.branch_if(Cond::Eq, kept);
    code.constant_any(R0, 8);
    code.store(Access::Word, R0, R3, UART_STATE);
    code.op_constant(Op::And, true, R12, R2, 2);
    code.branch_if(Cond::Eq, drained);
    code.load(Access::Word, R0, R3, 0);
    code.place(drained);
    failure(&mut code, -2);
    code.place(kept);
    code.op_constant(Op::And, true, R12, R2, 2);
    code.branch_if(Cond::Ne, ready);
    failure(&mut code, -1);
    code.place(ready);
    code.load(Access::Word, R0, R3, 0);
    code.op_constant(Op::And, false, R0, R0, 255);
    code.constant_any(R1, 0);
    code.return_to(LR);
    code
}

/// Takes a 64-bit value and gives whether it was a byte and was accepted.
fn uart_try_write() -> Code {
    let mut code = Code::default();
    let refused = code.fresh();
    code.op_constant(Op::Bic, false, R2, R0, 255);
    code.op_flags(Op::Orr, R2, R2, R1);
    code.branch_if(Cond::Ne, refused);
    code.constant(R3, UART);
    code.load(Access::Word, R2, R3, UART_STATE);
    code.op_constant(Op::And, true, R2, R2, 1);
    code.branch_if(Cond::Ne, refused);
    code.store(Access::Word, R0, R3, 0);
    code.constant_any(R0, 1);
    code.return_to(LR);
    code.place(refused);
    code.constant_any(R0, 0);
    code.return_to(LR);
    code
}
