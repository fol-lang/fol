use super::link::{link, Input, Public};
use super::Width;
use crate::direct::translate::tests::{
    cases_module, compare, object, run, write_case, write_state, Random, STATE, X86_64_MAIN,
};
use asma::target::TargetSpec;
use std::fmt::Write as _;
use std::process::Command;

/// Runs a script with an engine that is at hand.
fn script(text: &str, dir: &std::path::Path) -> Option<Vec<u8>> {
    let path = dir.join("run.mjs");
    std::fs::write(&path, text).unwrap();
    let engines: [(&str, &[&str]); 3] = [
        ("node", &[]),
        ("deno", &["run", "--allow-all"]),
        ("bun", &["run"]),
    ];
    for (engine, args) in engines {
        let Ok(output) = Command::new(engine).args(args).arg(&path).output() else {
            continue;
        };
        assert!(
            output.status.success(),
            "{engine}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        return Some(output.stdout);
    }
    fol_testkit::skip("no engine for WebAssembly");
    None
}

fn match_the_processor(width: Width, write: &dyn Fn(usize, &mut Random) -> String) {
    let rounds: u64 = std::env::var("FOL_TRANSLATE_ROUNDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1);
    let Some(host) = fol_testkit::interop_gcc() else {
        fol_testkit::skip("no C compiler");
        return;
    };
    let name = if width.is_wide { "wasm64" } else { "wasm32" };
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
        let expected = run(fixture.path(), "native", &host, None, &objects);

        let input = Input {
            modules: vec![("cases", module)],
            fixed: Vec::new(),
            width,
            stack: 65536,
            pages: 1024,
            exports: vec![Public {
                symbol: "fol_run_cases".to_string(),
                name: "run".to_string(),
                takes: Vec::new(),
                gives: Vec::new(),
            }],
            places: vec!["fol_states"],
            entries: Vec::new(),
            public: Default::default(),
            is_native: false,
        };
        let bytes = link(input).unwrap();
        std::fs::write(fixture.path().join("cases.wasm"), &bytes).unwrap();
        let text = format!(
            "import {{ readFileSync, writeSync }} from 'node:fs';
const bytes = readFileSync(new URL('cases.wasm', import.meta.url));
const {{ instance }} = await WebAssembly.instantiate(bytes);
const {{ run, fol_states, memory }} = instance.exports;
run();
const all = new Uint8Array(memory.buffer, Number(fol_states()), {length});
for (let at = 0; at < all.length;) at += writeSync(1, all.subarray(at));
"
        );
        let Some(found) = script(&text, fixture.path()) else {
            return;
        };
        assert_eq!(found.len(), length);
        compare(&cases, &expected, &found, round);
    }
}

#[test]
fn wasm32_instructions_match_the_processor() {
    let width = Width { is_wide: false };
    match_the_processor(width, &|index, random| write_case(index, random, 16));
}

#[test]
fn wasm64_instructions_match_the_processor() {
    let width = Width { is_wide: true };
    match_the_processor(width, &|index, random| write_case(index, random, 16));
}

/// Every function of the runtime has a form for WebAssembly.
#[test]
fn the_whole_runtime_becomes_wasm() {
    let mut refused = std::collections::BTreeMap::<String, Vec<String>>::new();
    let mut done = 0;
    for (name, module) in super::library::Library::get().all() {
        let module = module.unwrap();
        for function in module.functions() {
            match super::link::try_lift(function) {
                Ok(()) => done += 1,
                Err(error) => {
                    let reason = error.rsplit(": ").next().unwrap_or_default().to_string();
                    let list = refused.entry(reason).or_default();
                    list.push(format!("{name}/{error}"));
                }
            }
        }
    }
    let count: usize = refused.values().map(Vec::len).sum();
    let mut text = format!("{done} translate, {count} do not\n");
    for (reason, functions) in &refused {
        text.push_str(&format!(
            "{} {reason} e.g. {}\n",
            functions.len(),
            functions[0]
        ));
    }
    assert!(refused.is_empty(), "{text}");
}

/// Functions of the runtime read no register that a call before leaves open. This
/// links all of them at once, which checks each.
#[test]
fn the_whole_runtime_keeps_the_convention() {
    let mut exports = Vec::new();
    for (_, module) in super::library::Library::get().all() {
        for function in module.unwrap().functions().filter(|one| one.export) {
            exports.push(Public {
                symbol: function.name.clone(),
                name: function.name.clone(),
                takes: Vec::new(),
                gives: Vec::new(),
            });
        }
    }
    let main =
        ".arch x86_64\n.abi sysv64\n.section .text, align=16\n.export fn main() {\n    ret\n}\n";
    let bytes = super::product::with_runtime(
        asma::syntax::parse_module(main).unwrap(),
        &["main.fol".to_string()],
        Width { is_wide: false },
        exports,
    );
    let bytes = bytes.unwrap();
    let fixture = fol_testkit::TempFixture::new("wasm_runtime");
    std::fs::create_dir_all(fixture.path()).unwrap();
    std::fs::write(fixture.path().join("all.wasm"), bytes).unwrap();
    let text = "import { readFileSync } from 'node:fs';
const bytes = readFileSync(new URL('all.wasm', import.meta.url));
try {
  await WebAssembly.compile(bytes);
} catch {
  (await import('node:v8')).setFlagsFromString('--experimental-wasm-exnref');
  await WebAssembly.compile(bytes);
}
";
    script(text, fixture.path());
}

/// A case whose jumps go anywhere, into the middle of loops too. It ends when it
/// has run through a number of blocks.
pub fn write_jumps(index: usize, random: &mut Random) -> String {
    const REGISTERS: [&str; 6] = ["rax", "rcx", "rdx", "rsi", "r8", "r9"];
    let mut text = format!(
        "fn case_{index}() {{\n    mov r11d, {}\n",
        40 + random.below(200)
    );
    for (at, register) in REGISTERS.iter().enumerate() {
        let _ = writeln!(text, "    mov {register}, [rdi + {}]", at * 8);
    }
    let count = 2 + random.below(14);
    for block in 0..count {
        let (a, b) = (random.pick(&REGISTERS), random.pick(&REGISTERS));
        let (by, one, two) = (random.below(1000), random.below(count), random.below(count));
        let word = random.pick(&["add", "sub", "xor", "imul"]);
        let jump = random.pick(&["jb", "ja", "jl", "jg", "je", "jne", "js"]);
        let _ = write!(
            text,
            ".b{block}:
    {word} {a}, {b}
    add {b}, {by}
    dec r11d
    jz .end
    test {a}, {}
    {jump} .b{one}
",
            1 << random.below(9)
        );
        if random.below(2) == 0 {
            let _ = writeln!(text, "    jmp .b{two}");
        }
    }
    text.push_str("    jmp .b0\n.end:\n");
    for (at, register) in REGISTERS.iter().enumerate() {
        let _ = writeln!(text, "    mov [rdi + {}], {register}", at * 8);
    }
    text.push_str("    ret\n}\n");
    text
}

#[test]
fn jumps_into_loops_match_the_processor() {
    match_the_processor(Width { is_wide: false }, &write_jumps);
}
