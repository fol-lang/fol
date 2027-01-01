//! Runs compiled operations on an emulated Cortex-M4 and compares them with
//! the host.

use super::encode::{Access, Code, Cond, Op, Reg, R0, R1, R2, R3, SP};
use super::graphs::{compile_cases, compile_reference};
use super::postfix::{write_body, Support};
use super::{compile_module, Program};
use crate::direct::board::elf::{Contents, Executable, Part, Segment, EXECUTE, READ, WRITE};
use crate::direct::eligibility::DirectEligibilityPlan;
use crate::direct::translate::tests::{
    cases_module, compare, object, run as run_native, write_case, write_state, Random, STATE,
    X86_64_MAIN,
};
use crate::direct::wasm::encode::{
    Body, Code as Words, Export, Module, Op as Word, Signature, Type,
};
use crate::direct::wasm::tests::write_jumps;
use crate::direct::x86_64::emit_reference_module;
use crate::{BackendConfig, BackendSession};
use asma::target::TargetSpec;
use fol_types::tables::HashMap;
use std::process::{Command, Output};

const TEXT: u32 = 0x0001_0000;
const DATA: u32 = 0x0100_0000;

/// The operand and result types of a numeric operation.
fn types(op: u8) -> (Type, usize, Type) {
    use Type::{F32, F64, I32, I64};
    match op {
        0x45 => (I32, 1, I32),
        0x46..=0x4f => (I32, 2, I32),
        0x50 => (I64, 1, I32),
        0x51..=0x5a => (I64, 2, I32),
        0x5b..=0x60 => (F32, 2, I32),
        0x61..=0x66 => (F64, 2, I32),
        0x6a..=0x76 => (I32, 2, I32),
        0x79..=0x7b => (I64, 1, I64),
        0x7c..=0x8a => (I64, 2, I64),
        0x8c => (F32, 1, F32),
        0x92..=0x95 => (F32, 2, F32),
        0x99 | 0x9a => (F64, 1, F64),
        0xa0..=0xa3 => (F64, 2, F64),
        0xa7 => (I64, 1, I32),
        0xac | 0xad => (I32, 1, I64),
        0xb0 | 0xb1 => (F64, 1, I64),
        0xb4 | 0xb5 => (I64, 1, F32),
        0xb6 => (F64, 1, F32),
        0xb9 | 0xba => (I64, 1, F64),
        0xbb => (F32, 1, F64),
        other => panic!("operation {other:#x} is not tested"),
    }
}

const OPERATIONS: &[u8] = &[
    0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x4b, 0x4c, 0x4d, 0x4e, 0x4f, 0x50, 0x51, 0x52, 0x53, 0x54,
    0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x5b, 0x5c, 0x5d, 0x5e, 0x5f, 0x60, 0x61, 0x62, 0x63, 0x64,
    0x65, 0x66, 0x6a, 0x6b, 0x6c, 0x6e, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x79, 0x7a, 0x7b, 0x7c,
    0x7d, 0x7e, 0x7f, 0x80, 0x81, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x8c, 0x92,
    0x93, 0x94, 0x95, 0x99, 0x9a, 0xa0, 0xa1, 0xa2, 0xa3, 0xa7, 0xac, 0xad, 0xb0, 0xb1, 0xb4, 0xb5,
    0xb6, 0xb9, 0xba, 0xbb,
];

fn double(value: f64) -> u64 {
    if value.is_nan() {
        0x7ff8_0000_0000_0000
    } else {
        value.to_bits()
    }
}

fn single(value: f32) -> u64 {
    if value.is_nan() {
        0x7fc0_0000
    } else {
        u64::from(value.to_bits())
    }
}

/// What the operation gives, or nothing when the emitter never asks for it.
fn expected(op: u8, a: u64, b: u64) -> Option<u64> {
    let (i, j) = (a as i64, b as i64);
    let (p, q) = (a as u32, b as u32);
    let (r, s) = (p as i32, q as i32);
    let (x, y) = (f64::from_bits(a), f64::from_bits(b));
    let (f, g) = (f32::from_bits(p), f32::from_bits(q));
    let order = |less: bool, equal: bool, more: bool, which: u8| match which {
        0 => less,
        1 => more,
        2 => less || equal,
        _ => more || equal,
    };
    let truth = |value: bool| u64::from(value);
    let word = |value: u32| u64::from(value);
    Some(match op {
        0x45 => truth(p == 0),
        0x46 => truth(p == q),
        0x47 => truth(p != q),
        0x48 | 0x4a | 0x4c | 0x4e => truth(order(r < s, r == s, r > s, (op - 0x48) / 2)),
        0x49 | 0x4b | 0x4d | 0x4f => truth(order(p < q, p == q, p > q, (op - 0x49) / 2)),
        0x50 => truth(a == 0),
        0x51 => truth(a == b),
        0x52 => truth(a != b),
        0x53 | 0x55 | 0x57 | 0x59 => truth(order(i < j, i == j, i > j, (op - 0x53) / 2)),
        0x54 | 0x56 | 0x58 | 0x5a => truth(order(a < b, a == b, a > b, (op - 0x54) / 2)),
        0x5b => truth(f == g),
        0x5c => truth(f != g),
        0x5d..=0x60 => truth(order(f < g, f == g, f > g, op - 0x5d)),
        0x61 => truth(x == y),
        0x62 => truth(x != y),
        0x63..=0x66 => truth(order(x < y, x == y, x > y, op - 0x63)),
        0x6a => word(p.wrapping_add(q)),
        0x6b => word(p.wrapping_sub(q)),
        0x6c => word(p.wrapping_mul(q)),
        0x6e => word(p.checked_div(q)?),
        0x71 => word(p & q),
        0x72 => word(p | q),
        0x73 => word(p ^ q),
        0x74 => word(p.wrapping_shl(q)),
        0x75 => word(r.wrapping_shr(q) as u32),
        0x76 => word(p.wrapping_shr(q)),
        0x79 => u64::from(a.leading_zeros()),
        0x7a => u64::from(a.trailing_zeros()),
        0x7b => u64::from(a.count_ones()),
        0x7c => a.wrapping_add(b),
        0x7d => a.wrapping_sub(b),
        0x7e => a.wrapping_mul(b),
        0x7f => i.checked_div(j)? as u64,
        0x80 => a.checked_div(b)?,
        0x81 => i.checked_rem(j)? as u64,
        0x82 => a.checked_rem(b)?,
        0x83 => a & b,
        0x84 => a | b,
        0x85 => a ^ b,
        0x86 => a.wrapping_shl(q),
        0x87 => i.wrapping_shr(q) as u64,
        0x88 => a.wrapping_shr(q),
        0x89 => a.rotate_left(q % 64),
        0x8a => a.rotate_right(q % 64),
        0x8c => word(p ^ 1 << 31),
        0x92 => single(f + g),
        0x93 => single(f - g),
        0x94 => single(f * g),
        0x95 => single(f / g),
        0x99 => a & !(1 << 63),
        0x9a => a ^ 1 << 63,
        0xa0 => double(x + y),
        0xa1 => double(x - y),
        0xa2 => double(x * y),
        0xa3 => double(x / y),
        0xa7 => word(p),
        0xac => i64::from(r) as u64,
        0xad => word(p),
        0xb0 if x.abs() < 9.2e18 => x as i64 as u64,
        0xb1 if (0.0..1.8e19).contains(&x) => x as u64,
        0xb0 | 0xb1 => return None,
        0xb4 => single(i as f32),
        0xb5 => single(a as f32),
        0xb6 => single(x as f32),
        0xb9 => double(i as f64),
        0xba => double(a as f64),
        0xbb => double(f64::from(f)),
        _ => return None,
    })
}

/// How the test function gets its second operand and uses the result.
#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Plain,
    Constant(u64),
    FirstConstant(u64),
    Pressed,
    Branched,
}

fn push(code: &mut Words, kind: Type, local: u32) {
    code.get(local);
    if matches!(kind, Type::I32 | Type::F32) {
        code.op(Word::WRAP);
    }
}

fn push_constant(code: &mut Words, kind: Type, value: u64) {
    match kind {
        Type::I32 | Type::F32 => code.int(Type::I32, value as i64),
        _ => code.int(Type::I64, value as i64),
    }
}

/// A function from two 64-bit values to one that applies `op`.
fn function(op: u8, shape: Shape) -> Body {
    let (operand, count, result) = types(op);
    let mut code = Words::default();
    let kept = 2;
    let pressure = if shape == Shape::Pressed { 7 } else { 0 };
    for index in 0..pressure {
        code.get(index % 2);
        code.int(Type::I64, i64::from(index) * 0x1_0000_0001);
        code.op(Word::ADD64);
    }
    match shape {
        Shape::FirstConstant(value) => push_constant(&mut code, operand, value),
        _ => push(&mut code, operand, 0),
    }
    if count == 2 {
        match shape {
            Shape::Constant(value) => push_constant(&mut code, operand, value),
            _ => push(&mut code, operand, 1),
        }
    }
    code.op(Word(u16::from(op)));
    if shape == Shape::Branched {
        code.if_();
        code.int(Type::I64, 1);
        code.set(kept);
        code.else_();
        code.int(Type::I64, 0);
        code.set(kept);
        code.end();
        code.get(kept);
    } else if matches!(result, Type::I32 | Type::F32) {
        code.op(Word::EXTEND_U);
    }
    if pressure > 0 {
        code.set(kept);
        code.int(Type::I64, 0);
        code.set(1);
        for _ in 1..pressure {
            code.op(Word::XOR64);
        }
        code.get(kept);
        code.op(Word::ADD64);
    }
    code.return_();
    Body {
        locals: vec![Type::I64],
        code,
        ..Body::default()
    }
}

/// The sum that `Shape::Pressed` adds to the result.
fn pressed(a: u64, b: u64) -> u64 {
    (0..7u64)
        .map(|index| [a, b][index as usize % 2].wrapping_add(index * 0x1_0000_0001))
        .fold(0, |sum, value| sum ^ value)
}

fn samples() -> Vec<(u64, u64)> {
    let special = [
        0u64,
        1,
        2,
        31,
        32,
        33,
        63,
        64,
        255,
        0x7fff_ffff,
        0x8000_0000,
        0xffff_ffff,
        0x1_0000_0000,
        0x7fff_ffff_ffff_ffff,
        0x8000_0000_0000_0000,
        u64::MAX,
        0x3ff0_0000_0000_0000,
        0xbff8_0000_0000_0000,
        0x7ff0_0000_0000_0000,
        0xfff0_0000_0000_0000,
        0x7ff8_0000_0000_0000,
        0x000f_ffff_ffff_ffff,
        0x0010_0000_0000_0000,
        0x7fef_ffff_ffff_ffff,
        0x433f_ffff_ffff_ffff,
        0x3f80_0000,
        0x7f80_0000,
        0x7fc0_0000,
        0x007f_ffff,
        0xff80_0000,
        0x7f7f_ffff,
        0x380f_ffff_ffff_ffff,
        0x47ef_ffff_f000_0000,
        0x0020_0000_0000_0001,
    ];
    let mut pairs: Vec<(u64, u64)> = special
        .iter()
        .flat_map(|&a| special.iter().map(move |&b| (a, b)))
        .collect();
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for index in 0..1500u32 {
        let (a, b) = (next(), next());
        pairs.push(match index % 5 {
            0 => (a, b),
            1 => (a >> (b % 64), b >> (a % 64)),
            2 => (
                a & 0x000f_ffff_ffff_ffff | (1000 + b % 60) << 52,
                b & 0x800f_ffff_ffff_ffff | (1000 + a % 60) << 52,
            ),
            3 => (
                a & 0x807f_ffff | (100 + b % 60) << 23,
                b & 0x807f_ffff | (100 + a % 60) << 23,
            ),
            _ => (
                a & 0x801f_ffff_ffff_ffff,
                b & 0xffff | 0x3ff0_0000_0000_0000,
            ),
        });
    }
    pairs
}

/// Runs each function on every pair and gives the results in order.
fn run(name: &str, functions: Vec<Body>, pairs: &[(u64, u64)]) -> Option<Vec<u64>> {
    let kind = Signature {
        params: vec![Type::I64; 2],
        results: vec![Type::I64],
    };
    let count = functions.len();
    let module = Module {
        is_wide: false,
        imports: Vec::new(),
        names: (0..count).map(|index| format!("case{index}")).collect(),
        functions: functions
            .into_iter()
            .map(|body| (kind.clone(), body))
            .collect(),
        signatures: Vec::new(),
        exports: vec![("case0".to_string(), Export::Function(0))],
        table: (0..count as u32).collect(),
        first_address: 1,
        throws: false,
        pages: (0, 0),
        data: Vec::new(),
        ends: (0, 0),
    };
    let mut program = compile_module(module, false).expect("the module compiles");
    program.functions.push(
        driver(count, pairs.len())
            .assemble("start")
            .expect("driver"),
    );
    let data: Vec<u64> = pairs.iter().flat_map(|&(a, b)| [a, b]).collect();
    let image = link(program, &data, count * pairs.len() * 8);
    let output = emulate(name, &image)?;
    assert!(output.status.success(), "{output:?}");
    let results = words(&output.stdout);
    assert_eq!(results.len(), count * pairs.len());
    Some(results)
}

fn words(bytes: &[u8]) -> Vec<u64> {
    bytes
        .chunks_exact(8)
        .map(|bytes| u64::from_le_bytes(bytes.try_into().expect("eight bytes")))
        .collect()
}

/// Runs an image, or skips the test when there is no emulator.
fn emulate(name: &str, image: &[u8]) -> Option<Output> {
    let fixture = fol_testkit::TempFixture::new(name);
    std::fs::create_dir_all(fixture.path()).expect("fixture");
    let path = fixture.path().join("cases");
    std::fs::write(&path, image).expect("image");
    let chmod = Command::new("chmod").arg("+x").arg(&path).status();
    assert!(chmod.is_ok_and(|status| status.success()));
    let output = Command::new("qemu-arm")
        .args(["-cpu", "cortex-m4"])
        .arg(&path)
        .current_dir(fixture.path())
        .output();
    if output.is_err() {
        fol_testkit::skip("qemu-arm is not on PATH");
    }
    output.ok()
}

/// Runs a program on many arguments with both WebAssembly and Thumb code and
/// compares the results and traps.
pub(in crate::direct) fn agrees_with_webassembly(
    session: &BackendSession,
    config: &BackendConfig,
    plan: &DirectEligibilityPlan,
    wasm: &[u8],
) {
    let module = || emit_reference_module(session, config, plan).expect("native module");
    let count = 4;
    let mut calls: Vec<Vec<u64>> = Vec::new();
    for op in 0..40u64 {
        for rest in [
            [7, 3, 5],
            [-9i64 as u64, 4, 2],
            [0, 1 << 40, 255],
            [1, 0, 0],
        ] {
            calls.push([op].into_iter().chain(rest).take(count).collect());
        }
    }

    let fixture = fol_testkit::TempFixture::new("fol_thumb_program");
    std::fs::create_dir_all(fixture.path()).expect("fixture");
    let path = fixture.path().join("module.wasm");
    std::fs::write(&path, wasm).expect("module");
    let list = calls
        .iter()
        .map(|call| {
            let mut four = call.clone();
            four.resize(4, 0);
            format!(
                "[{}]",
                four.iter()
                    .map(|value| format!("{}n", *value as i64))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let script = format!(
        "const module = new WebAssembly.Module(await Bun.file(process.env.WASM_PATH).arrayBuffer());
         for (const call of [{list}]) {{
             const instance = new WebAssembly.Instance(module, {{}});
             try {{ console.log(String(instance.exports.fol_dispatch(...call))); }}
             catch (error) {{ console.log('trap'); }}
         }}"
    );
    let output = Command::new("bun")
        .args(["-e", &script])
        .env("WASM_PATH", &path)
        .output();
    let Ok(output) = output else {
        fol_testkit::skip("bun is not on PATH");
        return;
    };
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).expect("text");
    let wanted: Vec<Option<u64>> = text
        .lines()
        .map(|line| line.parse::<i64>().ok().map(|value| value as u64))
        .collect();
    assert_eq!(wanted.len(), calls.len());

    let mut results = Vec::new();
    while results.len() < calls.len() {
        let rest = &calls[results.len()..];
        let mut program = compile_reference(module()).expect("the program compiles");
        let start = caller(&program.roots[0], count as u32, rest.len() as u32);
        program
            .functions
            .push(start.assemble("start").expect("driver"));
        let image = link(program, &rest.concat(), 0);
        let Some(output) = emulate("fol_thumb_program", &image) else {
            return;
        };
        results.extend(words(&output.stdout).into_iter().map(Some));
        if !output.status.success() {
            results.push(None);
        }
    }
    for ((call, wanted), result) in calls.iter().zip(wanted).zip(results) {
        // Processors choose the sign of a float that is no number.
        let plain = |value: Option<u64>| {
            let is_nan = |bits: u64| f64::from_bits(bits).is_nan();
            value.map(|bits| if is_nan(bits) { u64::MAX } else { bits })
        };
        let (result, wanted) = (plain(result), plain(wanted));
        assert_eq!(result, wanted, "{call:?}");
    }
}

const SYSTEM_CALL: u32 = 0xdf00;

/// Calls the entry routine once for each argument list and writes each result
/// as soon as it is known.
fn caller(entry: &str, params: u32, calls: u32) -> Code {
    const NEXT: Reg = 4;
    const LEFT: Reg = 5;
    let mut code = Code::default();
    let again = code.fresh();
    code.move_stack(-32);
    code.constant(NEXT, DATA);
    code.constant(LEFT, calls);
    code.place(again);
    for word in 4..params * 2 {
        code.load(Access::Word, R0, NEXT, word * 4);
        code.store(Access::Word, R0, SP, (word - 4) * 4);
    }
    for word in 0..(params * 2).min(4) {
        code.load(Access::Word, word as Reg, NEXT, word * 4);
    }
    code.call(entry);
    code.store(Access::Word, R0, SP, 24);
    code.store(Access::Word, R1, SP, 28);
    code.constant(7, 4);
    code.constant(R0, 1);
    code.offset(R1, SP, 24);
    code.constant(R2, 8);
    code.narrow(SYSTEM_CALL);
    code.offset(NEXT, NEXT, params as i32 * 8);
    code.op_constant(Op::Sub, true, LEFT, LEFT, 1);
    code.branch_if(Cond::Ne, again);
    code.constant(7, 1);
    code.constant(R0, 0);
    code.narrow(SYSTEM_CALL);
    code
}

/// Calls every routine on every pair, then writes the results out.
fn driver(functions: usize, pairs: usize) -> Code {
    const ROUTINE: Reg = 4;
    const PAIR: Reg = 5;
    const OUT: Reg = 6;
    const PAIRS_END: Reg = 8;
    const ROUTINES_END: Reg = 9;
    let mut code = Code::default();
    let (outer, inner) = (code.fresh(), code.fresh());
    let table = DATA;
    let results = table + pairs as u32 * 16;
    let bytes = (functions * pairs * 8) as u32;
    code.address(ROUTINE, super::ROUTINES);
    code.op_constant(Op::Add, false, ROUTINE, ROUTINE, 4);
    code.constant(R0, functions as u32 * 4);
    code.op(Op::Add, ROUTINES_END, ROUTINE, R0);
    code.constant(OUT, results);
    code.constant(PAIRS_END, results);
    code.place(outer);
    code.constant(PAIR, table);
    code.place(inner);
    for (register, offset) in [(R0, 0), (R1, 4), (R2, 8), (R3, 12)] {
        code.load(Access::Word, register, PAIR, offset);
    }
    code.load(Access::Word, 10, ROUTINE, 0);
    code.call_register(10);
    code.store(Access::Word, R0, OUT, 0);
    code.store(Access::Word, R1, OUT, 4);
    code.op_constant(Op::Add, false, OUT, OUT, 8);
    code.op_constant(Op::Add, false, PAIR, PAIR, 16);
    code.compare(PAIR, PAIRS_END);
    code.branch_if(Cond::Ne, inner);
    code.op_constant(Op::Add, false, ROUTINE, ROUTINE, 4);
    code.compare(ROUTINE, ROUTINES_END);
    code.branch_if(Cond::Ne, outer);

    let (more, done) = (code.fresh(), code.fresh());
    code.constant(4, results);
    code.constant(5, bytes);
    code.place(more);
    code.constant(7, 4);
    code.constant(R0, 1);
    code.mov(R1, 4);
    code.mov(R2, 5);
    code.narrow(SYSTEM_CALL);
    code.compare_constant(R0, 0);
    code.branch_if(Cond::Le, done);
    code.op(Op::Add, 4, 4, R0);
    code.op_flags(Op::Sub, 5, 5, R0);
    code.branch_if(Cond::Ne, more);
    code.place(done);
    code.constant(7, 1);
    code.mov(R0, 5);
    code.narrow(SYSTEM_CALL);
    code.offset(SP, SP, 0);
    code
}

/// Links an image whose data starts with `data`, followed by `room` zero bytes
/// and the program's static data.
fn link(program: Program, data: &[u64], room: usize) -> Vec<u8> {
    let mut pieces = program.functions;
    pieces.push(program.routines);
    let constants = !program.constants.is_empty();
    pieces.extend(constants.then(|| super::Assembled {
        name: super::CONSTANTS.to_string(),
        bytes: program.constants,
        relocations: Vec::new(),
    }));
    let mut data: Vec<u8> = data.iter().flat_map(|word| word.to_le_bytes()).collect();
    let has_values = !program.initial.is_empty();
    data.extend(&program.initial);
    let results = DATA + data.len() as u32;
    let globals = match has_values {
        true => DATA,
        false => (results + room as u32).next_multiple_of(16),
    };
    let mut addresses = HashMap::from_iter([(super::GLOBALS.to_string(), globals)]);
    let mut end = TEXT + 0x1000;
    for piece in &pieces {
        let is_data = [super::ROUTINES, super::CONSTANTS].contains(&piece.name.as_str());
        let function = u32::from(!is_data);
        addresses.insert(piece.name.clone(), end | function);
        end = (end + piece.bytes.len() as u32).next_multiple_of(16);
    }
    let mut text = Vec::new();
    for piece in &mut pieces {
        let address = addresses[&piece.name] & !1;
        piece
            .relocate(address, |symbol| {
                let (name, more) = symbol.split_once('+').unwrap_or((symbol, "0"));
                Some(addresses.get(name)?.wrapping_add(more.parse::<u32>().ok()?))
            })
            .expect("every symbol is defined");
        text.resize((address - TEXT - 0x1000) as usize, 0);
        text.extend_from_slice(&piece.bytes);
    }
    let part = |name, address: u32, contents| Part {
        name,
        address: u64::from(address),
        contents,
    };
    Executable {
        wide: false,
        machine: 40,
        flags: 0x0500_0200,
        entry: u64::from(addresses["start"]),
        page: 4096,
        segments: vec![
            Segment {
                flags: READ | EXECUTE,
                load_address: u64::from(TEXT + 0x1000),
                parts: vec![part(".text", TEXT + 0x1000, Contents::Bytes(text))],
            },
            Segment {
                flags: READ | WRITE,
                load_address: u64::from(DATA),
                parts: vec![
                    part(".data", DATA, Contents::Bytes(data)),
                    part(
                        ".bss",
                        results,
                        Contents::Zero(u64::from(
                            (globals + program.static_bytes + 16).max(results + 16) - results,
                        )),
                    ),
                ],
            },
        ],
        symbols: Vec::new(),
    }
    .write()
}

/// Compares every operation in the given shapes with the host.
fn check(name: &str, cases: &[(u8, Shape)], pairs: &[(u64, u64)]) {
    let functions = cases
        .iter()
        .map(|&(op, shape)| function(op, shape))
        .collect();
    let Some(results) = run(name, functions, pairs) else {
        return;
    };
    let mut results = results.into_iter();
    for &(op, shape) in cases {
        let mut wrong = Vec::new();
        for &(a, b) in pairs {
            let got = results.next().expect("a result for each pair");
            let (first, second) = match shape {
                Shape::Constant(value) => (a, value),
                Shape::FirstConstant(value) => (value, b),
                _ => (a, b),
            };
            let Some(mut want) = expected(op, first, second) else {
                continue;
            };
            if shape == Shape::Pressed {
                want = want.wrapping_add(pressed(a, b));
            }
            if got != want {
                wrong.push(format!(
                    "({first:#x}, {second:#x}): {got:#x}, not {want:#x}"
                ));
            }
        }
        wrong.truncate(4);
        let shape = match shape {
            Shape::Plain => "plain".to_string(),
            Shape::Constant(value) => format!("constant {value:#x}"),
            Shape::FirstConstant(value) => format!("first constant {value:#x}"),
            Shape::Pressed => "pressed".to_string(),
            Shape::Branched => "branched".to_string(),
        };
        assert!(wrong.is_empty(), "{op:#x} {shape}: {}", wrong.join("; "));
    }
}

/// Whether the operation traps for some operands.
fn divides(op: u8) -> bool {
    matches!(op, 0x6e | 0x7f..=0x82)
}

#[test]
fn operations_agree_with_the_host() {
    let pairs = samples();
    for shape in [Shape::Plain, Shape::Pressed] {
        let safe: Vec<(u8, Shape)> = OPERATIONS
            .iter()
            .filter(|&&op| !divides(op))
            .map(|&op| (op, shape))
            .collect();
        check("fol_thumb_operations", &safe, &pairs);
        let divisions: Vec<(u8, Shape)> = OPERATIONS
            .iter()
            .filter(|&&op| divides(op))
            .map(|&op| (op, shape))
            .collect();
        let divisible: Vec<(u64, u64)> = pairs
            .iter()
            .copied()
            .filter(|&(_, b)| b as u32 != 0)
            .collect();
        check("fol_thumb_divisions", &divisions, &divisible);
    }
}

#[test]
fn comparisons_choose_branches() {
    let cases: Vec<(u8, Shape)> = (0x45..=0x66).map(|op| (op, Shape::Branched)).collect();
    check("fol_thumb_branches", &cases, &samples());
}

#[test]
fn constant_operands_agree_with_the_host() {
    let constants = [
        0u64,
        1,
        5,
        31,
        32,
        40,
        63,
        200,
        255,
        256,
        4095,
        4096,
        0xffff_ffff,
        0x1_0000_0000,
        0x00ab_00ab_00ab_00ab,
        0x1234_5678_9abc_def0,
        0x3ff8_0000_0000_0000,
        0x7fff_ffff_ffff_ffff,
        0x8000_0000_0000_0000,
        u64::MAX - 4,
        u64::MAX,
    ];
    let pairs: Vec<(u64, u64)> = samples().into_iter().step_by(17).collect();
    for value in constants {
        let mut cases = Vec::new();
        for &op in OPERATIONS.iter().filter(|&&op| types(op).1 == 2) {
            if !divides(op) || value as u32 != 0 {
                cases.push((op, Shape::Constant(value)));
            }
            if !divides(op) {
                cases.push((op, Shape::FirstConstant(value)));
            }
        }
        check("fol_thumb_constants", &cases, &pairs);
    }
}

fn postfix(params: &'static str, locals: &'static str, body: String) -> Body {
    let support = Support {
        name: "case",
        params,
        locals,
        body: body.leak(),
        gives: true,
    };
    write_body(&support, |_| None).expect("known words")
}

#[test]
fn locals_start_at_zero_when_a_branch_leaves_them_unset() {
    let fill = "a =c a =d a =e a =f c d + e + f +".to_string();
    let cases = [
        fill,
        "b 5 <u if a =c end c".to_string(),
        "b 5 <u if a =d else c =e end d e +".to_string(),
        "loop f 1 + =f f b <u brif:0 end f".to_string(),
    ];
    let functions = cases
        .into_iter()
        .map(|body| postfix("a b", "c d e f", body))
        .collect();
    let pairs = [(u64::MAX, 3), (77, 9)];
    let Some(results) = run("fol_thumb_locals", functions, &pairs) else {
        return;
    };
    assert_eq!(results[2..], [u64::MAX, 0, u64::MAX, 0, 3, 9]);
}

/// Runs random x86-64 code on the host and, after its way through graphs, on the
/// emulated processor.
fn match_the_processor(name: &str, write: &dyn Fn(usize, &mut Random) -> String) {
    let rounds = std::env::var("FOL_TRANSLATE_ROUNDS").ok();
    let rounds: u64 = rounds.and_then(|value| value.parse().ok()).unwrap_or(1);
    let Some(host) = fol_testkit::interop_gcc() else {
        fol_testkit::skip("no C compiler");
        return;
    };
    let fixture = fol_testkit::TempFixture::new(name);
    std::fs::create_dir_all(fixture.path()).unwrap();
    for round in 0..rounds {
        let mut random = Random(0x9e37_79b9_7f4a_7c15 ^ (round << 32 | round));
        let cases: Vec<String> = (0..1500).map(|index| write(index, &mut random)).collect();
        let states: Vec<Vec<u8>> = cases.iter().map(|_| write_state(&mut random)).collect();
        let module = cases_module(&cases, &states);
        let length = cases.len() * STATE;
        let start = X86_64_MAIN.replace("LENGTH", &length.to_string());
        let start = asma::syntax::parse_module(&start).unwrap();
        let spec = TargetSpec::X86_64_LINUX_ELF;
        let objects = [object(&module, spec), object(&start, spec)];
        let expected = run_native(fixture.path(), "native", &host, None, &objects);

        let mut program = compile_cases(module).expect("the cases compile");
        let mut code = Code::default();
        code.call(program.roots[0].clone());
        code.constant(7, 4);
        code.constant(R0, 1);
        code.constant(R1, DATA);
        code.constant(R2, length as u32);
        code.narrow(SYSTEM_CALL);
        code.constant(7, 1);
        code.constant(R0, 0);
        code.narrow(SYSTEM_CALL);
        let start = code.assemble("start").expect("driver");
        program.functions.push(start);
        let Some(output) = emulate(name, &link(program, &[], 0)) else {
            return;
        };
        assert!(output.status.success(), "{:?}", output.status);
        assert_eq!(output.stdout.len(), length);
        compare(&cases, &expected, &output.stdout, round);
    }
}

#[test]
fn instructions_match_the_host() {
    match_the_processor("thumb_instructions", &|index, random| loop {
        let case = write_case(index, random, 16);
        if !case.contains("xmm") {
            return case;
        }
    });
}

#[test]
fn jumps_into_loops_match_the_host() {
    match_the_processor("thumb_jumps", &write_jumps);
}
