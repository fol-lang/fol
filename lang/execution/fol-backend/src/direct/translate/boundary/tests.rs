//! Calls in both directions between translated code and compiled C, over random
//! signatures. The x86-64 originals run against the host's C compiler first,
//! which checks where they take their values from.

use super::*;
use crate::direct::translate::{translate, Ordering};
use asma::target::TargetSpec;
use std::process::Command;

const SIGNATURES: usize = 200;

const GENERAL: [&str; 6] = ["rdi", "rsi", "rdx", "rcx", "r8", "r9"];

struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % limit
    }
}

/// A C type with a value of it.
struct Sample {
    value: CValue,
    name: String,
    definition: String,
    literal: String,
    /// The access paths of its scalars.
    fields: Vec<String>,
}

fn scalar(random: &mut Random, kind: u64) -> (&'static str, u64, bool, String) {
    let number = random.below(120) + 1;
    match kind {
        0 => ("signed char", 1, false, number.to_string()),
        1 => ("unsigned short", 2, false, (number * 500).to_string()),
        2 => {
            let number = number * 1_000_003;
            match random.below(3) {
                0 => ("int", 4, false, number.to_string()),
                1 => ("int", 4, false, format!("-{number}")),
                _ => (
                    "unsigned int",
                    4,
                    false,
                    format!("{}u", number + 3_000_000_000),
                ),
            }
        }
        3 => (
            "long long",
            8,
            false,
            format!("{}LL", number * 1_000_000_007_009),
        ),
        4 => ("float", 4, true, format!("{number}.25f")),
        _ => ("double", 8, true, format!("{number}.125")),
    }
}

fn sample(random: &mut Random, name: String) -> Sample {
    if random.below(2) == 0 {
        let kind = random.below(6);
        let (spelling, bytes, float, literal) = scalar(random, kind);
        return Sample {
            value: CValue::scalar(bytes, float),
            name: spelling.to_string(),
            definition: String::new(),
            literal,
            fields: vec![String::new()],
        };
    }
    let (large, raised) = (random.below(24) == 0, random.below(6) == 0);
    let alike = (random.below(2) == 0).then(|| 4 + random.below(2));
    let (mut end, mut align) = (0u64, 1);
    let (mut parts, mut members, mut literals, mut fields) = (vec![], vec![], vec![], vec![]);
    for index in 0..random.below(5) + 1 {
        let kind = alike.unwrap_or_else(|| random.below(6));
        let (spelling, bytes, float, literal) = scalar(random, kind);
        end = align_up(end, bytes);
        align = align.max(bytes);
        parts.push(CPart {
            offset: end,
            bytes,
            float,
        });
        end += bytes;
        members.push(format!("{spelling} f{index};"));
        literals.push(literal);
        fields.push(format!(".f{index}"));
    }
    if large {
        parts.push(CPart {
            offset: end,
            bytes: 1,
            float: false,
        });
        end += 9001;
        members.push("char room[9001];".to_string());
        literals.push("{ [0] = 5, [9000] = 7 }".to_string());
        fields.extend([".room[0]", ".room[9000]"].map(str::to_string));
    }
    let whole = if raised { 16 } else { align };
    let attribute = if raised {
        " __attribute__((aligned(16)))"
    } else {
        ""
    };
    Sample {
        value: CValue::aggregate(align_up(end, whole), whole, parts).with_member_align(align),
        definition: format!(
            "typedef struct {{ {} }}{attribute} {name};\n",
            members.join(" ")
        ),
        name,
        literal: format!("{{{}}}", literals.join(", ")),
        fields,
    }
}

/// A signature with the two functions that use it on each side.
struct Case {
    shape: CShape,
    c: String,
    checks: String,
}

fn same(left: &str, right: &str, sample: &Sample) -> String {
    let terms: Vec<String> = sample
        .fields
        .iter()
        .map(|field| format!("{left}{field} == {right}{field}"))
        .collect();
    terms.join(" && ")
}

/// A global with room for whole registers.
fn global(name: &str, sample: &Sample, filled: bool) -> String {
    let literal = if filled { &sample.literal } else { "" };
    let filled = if filled {
        format!(" = {{ .value = {literal} }}")
    } else {
        String::new()
    };
    format!(
        "union {{ {} value; long long room[8]; }} {name}{filled};\n",
        sample.name
    )
}

fn write_case(index: usize, random: &mut Random) -> Case {
    let params: Vec<Sample> = (0..random.below(12))
        .map(|at| sample(random, format!("P{index}_{at}")))
        .collect();
    let result = (random.below(6) != 0).then(|| sample(random, format!("R{index}")));
    let mut c = String::new();
    let mut declared = Vec::new();
    let (mut arrived, mut seen, mut given) = (vec!["1".to_string()], vec!["1".to_string()], vec![]);
    for (at, param) in params.iter().enumerate() {
        c.push_str(&param.definition);
        c.push_str(&global(&format!("arg_{index}_{at}"), param, true));
        c.push_str(&global(&format!("seen_{index}_{at}"), param, false));
        declared.push(format!("{} p{at}", param.name));
        let argument = format!("arg_{index}_{at}.value");
        arrived.push(same(&format!("p{at}"), &argument, param));
        seen.push(same(&format!("seen_{index}_{at}.value"), &argument, param));
        given.push(argument);
    }
    let declared = if declared.is_empty() {
        "void".to_string()
    } else {
        declared.join(", ")
    };
    let (mut returned, mut answer, mut keep, mut agree) =
        ("void", String::new(), String::new(), String::new());
    if let Some(result) = &result {
        c.push_str(&result.definition);
        c.push_str(&global(&format!("result_{index}"), result, true));
        c.push_str(&global(&format!("got_{index}"), result, false));
        returned = &result.name;
        answer = format!(" return result_{index}.value;");
        keep = format!("{returned} back = ");
        let expected = format!("result_{index}.value");
        let got = same(&format!("got_{index}.value"), &expected, result);
        let back = same("back", &expected, result);
        agree = format!(
            "    if (!({got})) fail({index}, \"result from C\");\n    if (!({back})) fail({index}, \"result to C\");\n"
        );
    }
    let _ = write!(
        c,
        "{returned} CROSSING callee_{index}({declared}) {{ if (!({})) fail({index}, \"arguments to C\");{answer} }}\n\
         {returned} CROSSING entry_{index}({declared});\nvoid call_{index}(void);\n",
        arrived.join(" && ")
    );
    let checks = format!(
        "  {{ call_{index}();\n    {keep}entry_{index}({});\n    if (!({})) fail({index}, \"arguments from C\");\n{agree}  }}\n",
        given.join(", "),
        seen.join(" && ")
    );
    Case {
        shape: CShape {
            params: params.into_iter().map(|param| param.value).collect(),
            result: result.map(|result| result.value),
        },
        c,
        checks,
    }
}

fn pieces(convention: &Convention) -> Vec<(usize, Piece)> {
    let mut all: Vec<(usize, Piece)> = convention
        .params
        .iter()
        .enumerate()
        .flat_map(|(at, passing)| match passing {
            Passing::Pieces(pieces) => pieces.iter().map(|piece| (at, *piece)).collect(),
            Passing::Pointer(_) => Vec::new(),
        })
        .collect();
    all.sort_by_key(|(_, piece)| !matches!(piece.place, Place::Stack(_)));
    all
}

/// The x86-64 function that calls C, and the one that C calls.
fn write_functions(out: &mut String, index: usize, mark: &str, shape: &CShape) {
    let convention = sysv(shape);
    let _ = writeln!(
        out,
        ".export fn call_{index}() {{\n    push rbp\n    mov rbp, rsp"
    );
    put!(out, "sub rsp, {}", convention.stack + 16);
    put!(out, "call @use_stack");
    for (at, piece) in pieces(&convention) {
        put!(out, "lea rax, [rip + @arg_{index}_{at}]");
        match piece.place {
            Place::General(id) => {
                put!(
                    out,
                    "mov {}, [rax + {}]",
                    GENERAL[id as usize],
                    piece.offset
                );
            }
            Place::Vector(id) => put!(out, "movsd xmm{id}, [rax + {}]", piece.offset),
            Place::Stack(to) => {
                put!(out, "mov rax, [rax + {}]", piece.offset);
                put!(out, "mov [rsp + {to}], rax");
            }
        }
    }
    if convention.result.is_none() {
        put!(out, "lea rdi, [rip + @got_{index}]");
    }
    let _ = writeln!(out, "{mark}:");
    put!(out, "call @callee_{index}");
    for piece in convention.result.iter().flatten() {
        put!(out, "lea rcx, [rip + @got_{index}]");
        match piece.place {
            Place::General(id) => {
                put!(
                    out,
                    "mov [rcx + {}], {}",
                    piece.offset,
                    ["rax", "rdx"][id as usize]
                );
            }
            Place::Vector(id) => put!(out, "movsd [rcx + {}], xmm{id}", piece.offset),
            Place::Stack(_) => unreachable!(),
        }
    }
    let _ = writeln!(out, "    mov rsp, rbp\n    pop rbp\n    ret\n}}");

    let _ = writeln!(
        out,
        ".export fn entry_{index}() {{\n    push rbp\n    mov rbp, rsp"
    );
    let mut taken = pieces(&convention);
    taken.reverse();
    for (at, piece) in taken {
        put!(out, "lea rax, [rip + @seen_{index}_{at}]");
        match piece.place {
            Place::General(id) => {
                put!(
                    out,
                    "mov [rax + {}], {}",
                    piece.offset,
                    GENERAL[id as usize]
                );
            }
            Place::Vector(id) => put!(out, "movsd [rax + {}], xmm{id}", piece.offset),
            Place::Stack(from) => {
                put!(out, "mov r10, [rbp + {}]", from + 16);
                put!(out, "mov [rax + {}], r10", piece.offset);
            }
        }
    }
    match (&convention.result, &shape.result) {
        (None, Some(value)) => {
            put!(out, "lea r10, [rip + @result_{index}]");
            for word in 0..value.words() {
                put!(out, "mov rax, [r10 + {}]", word * 8);
                put!(out, "mov [rdi + {}], rax", word * 8);
            }
            put!(out, "mov rax, rdi");
        }
        (Some(places), _) => {
            for piece in places {
                put!(out, "lea r10, [rip + @result_{index}]");
                match piece.place {
                    Place::General(id) => {
                        put!(
                            out,
                            "mov {}, [r10 + {}]",
                            ["rax", "rdx"][id as usize],
                            piece.offset
                        );
                    }
                    Place::Vector(id) => put!(out, "movsd xmm{id}, [r10 + {}]", piece.offset),
                    Place::Stack(_) => unreachable!(),
                }
            }
        }
        (None, None) => unreachable!(),
    }
    let _ = writeln!(out, "    pop rbp\n    ret\n}}");
}

#[test]
fn random_signatures_cross_both_ways() {
    let spec = TargetSpec::AARCH64_LINUX_ELF;
    cross_both_ways(spec, fol_testkit::aarch64_c_compiler(), "qemu-aarch64");
}

#[test]
fn random_signatures_cross_both_ways_on_riscv64() {
    let spec = TargetSpec::RISCV64_ELF;
    cross_both_ways(spec, fol_testkit::riscv64_c_compiler(), "qemu-riscv64");
}

/// The compiler for this computer also knows the convention of Windows, so the
/// adapters for that run here.
#[test]
fn random_signatures_cross_both_ways_on_windows() {
    use crate::direct::x86_64::win64;

    let Some(compiler) = fol_testkit::interop_gcc() else {
        fol_testkit::skip("no C compiler with the convention of Windows");
        return;
    };
    let cases = write_cases();
    let mut assembly = format!("{HEAD}fn[naked] __fol_win_ready_stack() {{\n    ret\n}}\n");
    for (index, case) in cases.iter().enumerate() {
        let mut functions = String::new();
        write_functions(&mut functions, index, ".c_call", &case.shape);
        let call = format!("call @callee_{index}\n");
        let adapted = format!("lea rax, [rip + @callee_{index}]\n    call @to_c_{index}\n");
        assembly.push_str(&functions.replace(&call, &adapted));
        assembly.push_str(&win64::call_adapter(&format!("to_c_{index}"), &case.shape));
        assembly.push_str(&win64::entry_adapter(
            &format!("entry_{index}"),
            &case.shape,
        ));
    }
    let c = write_program(&cases, "__attribute__((ms_abi))");
    let c = c.replace(" entry_", &format!(" {}entry_", win64::ENTRY));
    let fixture = fol_testkit::TempFixture::new("boundary_windows");
    let module = asma::syntax::parse_module(&assembly).unwrap();
    let spec = TargetSpec::X86_64_LINUX_ELF;
    check(fixture.path(), &compiler, &c, &module, spec, None);
}

const HEAD: &str = ".arch x86_64\n.abi naked\n.section .text, align=16\n\
     fn use_stack() {\n    push rbx\n    push r12\n    pop r12\n    pop rbx\n    ret\n}\n";

fn write_cases() -> Vec<Case> {
    let mut random = Random(20_261_223);
    let cases = (0..SIGNATURES).map(|index| write_case(index, &mut random));
    cases.collect()
}

/// The C side, whose functions on the boundary have an attribute.
fn write_program(cases: &[Case], attribute: &str) -> String {
    let mut c = format!(
        "#include <stdio.h>\n#define CROSSING {attribute}\nstatic int failures;\n\
         static void fail(int index, const char *what) {{ failures++; printf(\"%d: %s\\n\", index, what); }}\n",
    );
    for case in cases {
        c.push_str(&case.c);
    }
    c.push_str("int main(void) {\n");
    for case in cases {
        c.push_str(&case.checks);
    }
    c.push_str("  return failures != 0;\n}\n");
    c
}

/// Builds both sides into a program and runs it.
fn check(
    directory: &std::path::Path,
    compiler: &str,
    c: &str,
    module: &asma::ir::Module,
    spec: TargetSpec,
    emulator: Option<&str>,
) {
    std::fs::create_dir_all(directory).unwrap();
    let [source, object, program] =
        ["cases.c", "cases.o", "cases"].map(|name| directory.join(name));
    std::fs::write(&source, c).unwrap();
    let mut assembled = asma::assemble_module(module).unwrap();
    let bytes = crate::direct::translate::emit(&mut assembled, spec).unwrap();
    std::fs::write(&object, bytes).unwrap();
    let built = Command::new(compiler)
        .args(["-O2", "-w", "-no-pie", "-o"])
        .args([&program, &source, &object])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&built.stderr);
    assert!(built.status.success(), "{error}");
    let mut command = Command::new(emulator.unwrap_or(program.to_str().unwrap()));
    if emulator.is_some() {
        command.arg(&program);
    }
    let run = command.output().unwrap();
    let text = String::from_utf8_lossy(&run.stdout);
    assert!(run.status.success(), "{compiler}: {:?}\n{text}", run.status);
}

fn cross_both_ways(spec: TargetSpec, compiler: Option<String>, emulator: &str) {
    let (Some(host), Some(target)) = (fol_testkit::interop_gcc(), compiler) else {
        fol_testkit::skip("no C compilers for both processors");
        return;
    };
    let cases = write_cases();
    let mut assembly = String::from(HEAD);
    let mut boundary = CBoundary::default();
    for (index, case) in cases.iter().enumerate() {
        let mark = boundary.mark_call(case.shape.clone());
        write_functions(&mut assembly, index, &mark, &case.shape);
        boundary.add_entry(format!("call_{index}"), CShape::registers(), true);
        boundary.add_entry(format!("entry_{index}"), case.shape.clone(), true);
    }
    let c = write_program(&cases, "");
    let fixture = fol_testkit::TempFixture::new(&format!("boundary_{emulator}"));
    let module = asma::syntax::parse_module(&assembly).unwrap();
    let translated = translate(&module, spec.arch, Ordering::Symbols, &boundary).unwrap();
    let own = TargetSpec::X86_64_LINUX_ELF;
    check(fixture.path(), &host, &c, &module, own, None);
    check(
        fixture.path(),
        &target,
        &c,
        &translated,
        spec,
        Some(emulator),
    );
}
