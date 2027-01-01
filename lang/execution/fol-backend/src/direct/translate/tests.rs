use super::*;
use asma::ir::Module;
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

use asma::target::TargetSpec;

const NATIVE: &str = include_str!("../../../../fol-runtime/src/aarch64/native.asm");

fn runtime_sources() -> Vec<(String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fol-runtime/src");
    let mut sources: Vec<(String, String)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|file| file.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "asm"))
        .map(|path| {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read_to_string(path).unwrap())
        })
        .collect();
    sources.sort();
    sources
}

#[test]
fn every_runtime_module_translates() {
    let mut failures = Vec::new();
    for (name, source) in runtime_sources() {
        let module = asma::syntax::parse_module(&source).unwrap();
        let translated = translate(
            &module,
            Arch::Aarch64,
            Ordering::Shared,
            &CBoundary::default(),
        )
        .and_then(|module| asma::assemble_module(&module).map_err(|error| error.to_string()));
        if let Err(error) = translated {
            failures.push(format!("{name}: {error}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Registers of the generated cases with their 32, 16 and 8-bit names; rbp holds
/// the address of the case's state.
const REGISTERS: [[&str; 4]; 14] = [
    ["rax", "eax", "ax", "al"],
    ["rcx", "ecx", "cx", "cl"],
    ["rdx", "edx", "dx", "dl"],
    ["rbx", "ebx", "bx", "bl"],
    ["rsi", "esi", "si", "sil"],
    ["rdi", "edi", "di", "dil"],
    ["r8", "r8d", "r8w", "r8b"],
    ["r9", "r9d", "r9w", "r9b"],
    ["r10", "r10d", "r10w", "r10b"],
    ["r11", "r11d", "r11w", "r11b"],
    ["r12", "r12d", "r12w", "r12b"],
    ["r13", "r13d", "r13w", "r13b"],
    ["r14", "r14d", "r14w", "r14b"],
    ["r15", "r15d", "r15w", "r15b"],
];
const GENERAL: usize = 14 * 8;
const VECTORS: usize = GENERAL + 16 * 16;
/// Where the scratch memory and the recorded conditions of a case start.
const MEMORY: usize = VECTORS;
const CONDITIONS: usize = MEMORY + 128;
pub const STATE: usize = CONDITIONS + 256;

const COMPARED: &[&str] = &[
    "b", "ae", "e", "ne", "be", "a", "s", "ns", "l", "ge", "le", "g", "o", "no",
];
const LOGICAL: &[&str] = &[
    "e", "ne", "s", "ns", "l", "ge", "le", "g", "b", "ae", "be", "a", "o", "no",
];
const RESULT: &[&str] = &["e", "ne", "s", "ns"];

pub struct Random(pub u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    pub fn below(&mut self, limit: usize) -> usize {
        (self.next() >> 20) as usize % limit
    }

    pub fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }

    fn word(&mut self) -> u64 {
        let value = self.next();
        match self.below(8) {
            0 => 0,
            1 => u64::MAX,
            2 => 1 << (value % 64),
            3 => (1 << (value % 64)) - 1,
            4 => value % 200,
            5 => (value % 200).wrapping_neg(),
            6 => value & 0xffff_ffff,
            _ => value,
        }
    }

    fn float(&mut self) -> f64 {
        let value = self.next();
        match self.below(9) {
            0 => 0.0,
            1 => -0.0,
            2 => f64::INFINITY,
            3 => f64::NEG_INFINITY,
            4 => f64::NAN,
            5 => (value % 1000) as f64 - 500.0,
            6 => (value as i64) as f64,
            7 => (value % 100_000) as f64 / 1024.0 - 40.0,
            _ => f64::from_bits(value),
        }
    }
}

struct Case<'a> {
    text: String,
    random: &'a mut Random,
    conditions: usize,
    labels: usize,
    /// How many vector registers hold more than a number.
    wide: usize,
}

impl Case<'_> {
    fn line(&mut self, text: std::fmt::Arguments<'_>) {
        let _ = writeln!(self.text, "    {text}");
    }

    fn register(&mut self, size: usize) -> &'static str {
        REGISTERS[self.random.below(14)][size]
    }

    /// A register other than rax, rcx and rdx.
    fn plain_register(&mut self, size: usize) -> &'static str {
        REGISTERS[3 + self.random.below(11)][size]
    }

    fn memory(&mut self, size: usize) -> String {
        let pointer = ["qword", "dword", "word", "byte"][size];
        let at = MEMORY + self.random.below(112);
        match self.random.below(4) {
            0 => {
                let index = self.plain_register(0);
                let low = self.random.below(4);
                self.line(format_args!("mov {index}, {low}"));
                let scale = 1 << self.random.below(4);
                let at = MEMORY + self.random.below(80);
                format!("{pointer} ptr [rbp + {index}*{scale} + {at}]")
            }
            1 => format!("{pointer} ptr [rip + @fol_scratch + {}]", at - MEMORY),
            _ => format!("{pointer} ptr [rbp + {at}]"),
        }
    }

    fn aligned_memory(&mut self, size: usize) -> String {
        let at = MEMORY + self.random.below(16) * 8;
        format!("{} ptr [rbp + {at}]", ["qword", "dword"][size])
    }

    fn place(&mut self, size: usize) -> String {
        if self.random.below(3) == 0 {
            self.memory(size)
        } else {
            self.register(size).to_string()
        }
    }

    fn immediate(&mut self, size: usize) -> i64 {
        let value = self.random.word() as i64;
        match size {
            3 => i64::from(value as i8),
            2 => i64::from(value as i16),
            _ => i64::from(value as i32),
        }
    }

    fn source(&mut self, size: usize, place: &str) -> String {
        match self.random.below(4) {
            0 => self.immediate(size).to_string(),
            1 if !place.contains('[') => {
                // An index register must not be the destination.
                format!(
                    "{} ptr [rbp + {}]",
                    ["qword", "dword", "word", "byte"][size],
                    MEMORY + self.random.below(112)
                )
            }
            _ => self.register(size).to_string(),
        }
    }

    /// Records some of the conditions an instruction defines.
    fn record(&mut self, conditions: &[&str]) {
        for _ in 0..self.random.below(4) {
            if self.conditions == 200 {
                return;
            }
            let condition = self.random.pick(conditions);
            let at = CONDITIONS + self.conditions;
            self.conditions += 1;
            match self.random.below(3) {
                0 => {
                    let label = format!(".t{}", self.conditions);
                    self.line(format_args!("mov byte ptr [rbp + {at}], 1"));
                    self.line(format_args!("j{condition} {label}"));
                    self.line(format_args!("mov byte ptr [rbp + {at}], 2"));
                    let _ = writeln!(self.text, "{label}:");
                }
                1 => {
                    let size = self.random.below(2);
                    let (to, from) = (self.register(size), self.register(size));
                    self.line(format_args!("cmov{condition} {to}, {from}"));
                }
                _ => self.line(format_args!("set{condition} byte ptr [rbp + {at}]")),
            }
        }
    }

    fn integer(&mut self) {
        let size = self.random.below(4);
        let wide = self.random.below(2);
        match self.random.below(31) {
            0..=3 => {
                let word = self.random.pick(&["add", "sub", "cmp"]);
                let to = self.place(size);
                let from = self.source(size, &to);
                self.line(format_args!("{word} {to}, {from}"));
                self.record(COMPARED);
            }
            4..=6 => {
                let word = self.random.pick(&["and", "or", "xor", "test"]);
                let to = self.place(size);
                let from = if word == "test" {
                    self.register(size).to_string()
                } else {
                    self.source(size, &to)
                };
                self.line(format_args!("{word} {to}, {from}"));
                self.record(LOGICAL);
            }
            7 => {
                let first = self.random.pick(&["add", "sub", "cmp"]);
                let word = self.random.pick(&["adc", "sbb"]);
                let (a, b) = (self.register(wide), self.register(wide));
                self.line(format_args!("{first} {a}, {b}"));
                for _ in 0..=self.random.below(2) {
                    let (a, b) = (self.register(wide), self.register(wide));
                    self.line(format_args!("{word} {a}, {b}"));
                }
                self.record(COMPARED);
            }
            8 => {
                let to = self.place(size);
                let word = self.random.pick(&["inc", "dec"]);
                self.line(format_args!("{word} {to}"));
                self.record(&["e", "ne", "s", "ns", "l", "ge", "le", "g", "o", "no"]);
            }
            9 => {
                let [a, b, c, d] = [0; 4].map(|_| self.register(wide));
                let counter = self.register(0);
                let first = self.random.pick(&["add", "cmp"]);
                let word = self.random.pick(&["inc", "dec"]);
                self.line(format_args!("{first} {a}, {b}"));
                // The carry may come from here, from there, or from either.
                match self.random.below(3) {
                    0 => {}
                    1 => {
                        let then = self.random.pick(&["adc", "sbb"]);
                        self.line(format_args!("{then} {c}, {d}"));
                    }
                    _ => {
                        self.labels += 1;
                        let label = format!(".c{}", self.labels);
                        let then = if first == "add" { "adc" } else { "sbb" };
                        self.line(format_args!("jae {label}"));
                        self.line(format_args!("{then} {c}, {d}"));
                        let _ = writeln!(self.text, "{label}:");
                    }
                }
                self.line(format_args!("{word} {counter}"));
                self.record(&["b", "ae", "e", "ne"]);
            }
            10 => {
                let to = self.place(size);
                self.line(format_args!("neg {to}"));
                self.record(COMPARED);
                let to = self.place(size);
                self.line(format_args!("not {to}"));
            }
            11 | 12 => {
                let word = self.random.pick(&["shl", "shr", "sar"]);
                let count = 1 + self.random.below([63, 31, 15, 7][size]);
                let to = self.place(size);
                self.line(format_args!("{word} {to}, {count}"));
                if self.random.below(2) == 0 {
                    self.record(&["b", "ae"]);
                } else {
                    self.record(RESULT);
                }
            }
            13 => {
                let word = self.random.pick(&["shl", "shr", "sar", "rol", "ror"]);
                let to = self.plain_register(wide);
                self.line(format_args!("{word} {to}, cl"));
            }
            14 => {
                let word = self.random.pick(&["rol", "ror"]);
                let count = self.random.below([64, 32, 16, 8][size]);
                let to = self.place(size);
                self.line(format_args!("{word} {to}, {count}"));
            }
            15 => {
                let (a, b) = (self.register(wide), self.register(wide));
                let to = self.register(wide);
                self.line(format_args!("cmp {a}, {b}"));
                self.line(format_args!("rcr {to}, 1"));
            }
            16 | 17 => {
                let size = self.random.below(3);
                let to = self.register(size);
                let from = self.register(size);
                if self.random.below(2) == 0 {
                    self.line(format_args!("imul {to}, {from}"));
                } else {
                    let by = self.immediate(size);
                    self.line(format_args!("imul {to}, {from}, {by}"));
                }
                self.record(&["o", "no"]);
            }
            18 => {
                let from = self.register(size);
                let word = self.random.pick(&["mul", "imul"]);
                self.line(format_args!("{word} {from}"));
                self.record(&["o", "no"]);
            }
            19 => {
                let by = self.plain_register(size);
                self.line(format_args!("or {by}, 1"));
                match size {
                    3 => self.line(format_args!("movzx eax, al")),
                    _ => self.line(format_args!("xor edx, edx")),
                }
                self.line(format_args!("div {by}"));
            }
            20 => {
                let by = self.plain_register(size);
                self.line(format_args!("or {by}, 1"));
                self.line(format_args!("sar {}, 1", REGISTERS[0][size]));
                self.line(format_args!("{}", ["cqo", "cdq", "cwd", "cbw"][size]));
                self.line(format_args!("idiv {by}"));
            }
            21 => {
                let by = self.plain_register(0);
                self.line(format_args!("bts {by}, 63"));
                self.line(format_args!("shr rdx, 1"));
                self.line(format_args!("div {by}"));
            }
            22 => {
                let word = self.random.pick(&["bt", "bts", "btr", "btc"]);
                let to = self.register(wide);
                if self.random.below(2) == 0 {
                    let at = self.random.below([64, 32][wide]);
                    self.line(format_args!("{word} {to}, {at}"));
                } else {
                    let at = self.register(wide);
                    self.line(format_args!("{word} {to}, {at}"));
                }
                self.record(&["b", "ae"]);
            }
            23 => {
                let to = self.register(wide);
                self.line(format_args!("bswap {to}"));
                let (to, from) = (self.register(wide), self.register(wide));
                let word = self
                    .random
                    .pick(&["bsf", "bsr", "tzcnt", "lzcnt", "popcnt"]);
                self.line(format_args!("or {from}, 256"));
                self.line(format_args!("{word} {to}, {from}"));
            }
            24 => {
                let small = 2 + self.random.below(2);
                let word = self.random.pick(&["movzx", "movsx"]);
                let from = self.place(small);
                let to = self.register(wide);
                self.line(format_args!("{word} {to}, {from}"));
                let (to, from) = (self.register(0), self.register(1));
                self.line(format_args!("movsxd {to}, {from}"));
            }
            25 => {
                let word = self.random.pick(&["cdqe", "cwde", "cqo", "cdq"]);
                self.line(format_args!("{word}"));
            }
            26 => {
                let (to, base, index) = (self.register(wide), self.register(0), self.register(0));
                let scale = 1 << self.random.below(4);
                let offset = self.immediate(1) >> self.random.below(28);
                self.line(format_args!(
                    "lea {to}, [{base} + {index}*{scale} {offset:+}]"
                ));
            }
            27 => {
                let (a, b, c) = (self.register(0), self.register(0), self.register(0));
                self.line(format_args!("push {a}"));
                self.line(format_args!("push {b}"));
                let by = self.random.word() as i8;
                self.line(format_args!("add qword ptr [rsp + 8], {by}"));
                self.line(format_args!("pop {c}"));
                self.line(format_args!("pop {a}"));
            }
            28 => {
                let (size, to) = if self.random.below(2) == 0 {
                    (wide, self.aligned_memory(wide))
                } else {
                    (size, self.register(size).to_string())
                };
                let from = self.plain_register(size);
                self.line(format_args!("xchg {to}, {from}"));
            }
            29 => {
                let word = self.random.pick(&["add", "sub", "and", "or", "xor"]);
                let to = self.aligned_memory(wide);
                let from = self.register(wide);
                self.line(format_args!("lock {word} {to}, {from}"));
                self.record(RESULT);
                let to = self.aligned_memory(wide);
                let from = self.register(wide);
                self.line(format_args!("lock xadd {to}, {from}"));
            }
            _ => {
                let to = self.aligned_memory(wide);
                let from = self.plain_register(wide);
                if self.random.below(2) == 0 {
                    self.line(format_args!("mov {}, {to}", REGISTERS[0][wide]));
                }
                self.line(format_args!("lock cmpxchg {to}, {from}"));
                self.record(&["e", "ne"]);
            }
        }
        if self.random.below(3) == 0 {
            let to = self.place(size);
            let from = self.source(size, &to);
            self.line(format_args!("mov {to}, {from}"));
        }
    }

    /// Clears what a scalar operation leaves above its result and gives a NaN one
    /// form, both of which differ.
    fn settle(&mut self, register: usize, kind: &str) {
        let word = if kind == "ss" { "movss" } else { "movsd" };
        let at = CONDITIONS + 248;
        self.line(format_args!("{word} [rbp + {at}], xmm{register}"));
        self.line(format_args!("{word} xmm{register}, [rbp + {at}]"));
        self.labels += 1;
        let label = format!(".n{}", self.labels);
        self.line(format_args!(
            "ucomi{} xmm{register}, xmm{register}",
            &word[3..]
        ));
        self.line(format_args!("jnp {label}"));
        self.line(format_args!("{word} xmm{register}, [rip + @fol_nan{word}]"));
        let _ = writeln!(self.text, "{label}:");
    }

    /// Operations on rows of numbers that only loops over them use.
    fn lanes(&mut self, [a, b, c]: [usize; 3], at: usize) {
        let word = self.random.pick(&[
            "paddd", "paddq", "psubb", "psubd", "psubq", "pandn", "pminub", "pmaxub",
        ]);
        match self.random.below(2) {
            0 => self.line(format_args!("{word} xmm{a}, xmm{b}")),
            _ => {
                self.line(format_args!("movups xmm{b}, [rbp + {at}]"));
                self.line(format_args!("{word} xmm{a}, xmm{b}"));
            }
        }
        let word = self.random.pick(&["psrad", "psrlq"]);
        let count = 1 + self.random.below(if word == "psrad" { 31 } else { 63 });
        self.line(format_args!("{word} xmm{c}, {count}"));
        let word = self.random.pick(&["cmppd", "cmpps"]);
        let kind = 1 + self.random.below(3);
        self.line(format_args!("{word} xmm{b}, xmm{a}, {kind}"));
        if a != c {
            // Zero stands for results that are no number, whose bits may differ.
            let word = self.random.pick(&["addps", "subps", "mulps"]);
            self.line(format_args!("{word} xmm{a}, xmm{b}"));
            self.line(format_args!("movaps xmm{c}, xmm{a}"));
            self.line(format_args!("cmpps xmm{c}, xmm{c}, 3"));
            self.line(format_args!("pandn xmm{c}, xmm{a}"));
            self.line(format_args!("movaps xmm{a}, xmm{c}"));
        }
    }

    fn vector(&mut self) {
        let action = self.random.below(11);
        let count = if action < 7 { 16 } else { self.wide };
        let [a, b, c] = [0; 3].map(|_| self.random.below(count));
        let at = MEMORY + self.random.below(8) * 16;
        let general = self.random.below(2);
        match action {
            0 | 1 => {
                let word = self.random.pick(&["add", "sub", "mul", "div"]);
                let kind = self.random.pick(&["sd", "ss"]);
                self.line(format_args!("{word}{kind} xmm{a}, xmm{b}"));
                self.settle(a, kind);
                self.line(format_args!("{word}{kind} xmm{c}, [rbp + {at}]"));
                self.settle(c, kind);
            }
            2 => {
                let kind = self.random.pick(&["sd", "ss"]);
                self.line(format_args!("sqrt{kind} xmm{a}, xmm{b}"));
                self.settle(a, kind);
            }
            3 | 4 => {
                let kind = self.random.pick(&["sd", "ss"]);
                self.line(format_args!("ucomi{kind} xmm{a}, xmm{b}"));
                self.record(&["b", "ae", "e", "ne", "be", "a", "p", "np"]);
            }
            5 => {
                let word = self.random.pick(&["cvtsd2ss", "cvtss2sd"]);
                self.line(format_args!("{word} xmm{a}, xmm{b}"));
                self.settle(a, &word[6..]);
                let word = self.random.pick(&["cvtsi2sd", "cvtsi2ss"]);
                let from = self.register(general);
                self.line(format_args!("{word} xmm{c}, {from}"));
                self.settle(c, &word[6..]);
            }
            6 => {
                let word = self.random.pick(&["cvttsd2si", "cvttss2si"]);
                let to = self.register(general);
                self.line(format_args!("{word} {to}, xmm{a}"));
            }
            7 | 8 => {
                let word = self.random.pick(&[
                    "xorpd",
                    "pxor",
                    "andpd",
                    "pand",
                    "orpd",
                    "por",
                    "paddb",
                    "paddw",
                    "psubw",
                    "pmullw",
                    "pcmpeqb",
                    "pcmpeqd",
                    "pcmpgtb",
                    "punpcklbw",
                    "punpckhbw",
                    "punpcklwd",
                    "punpckhwd",
                    "packuswb",
                ]);
                self.line(format_args!("{word} xmm{a}, xmm{b}"));
                let word = self.random.pick(&["psrlw", "psllw"]);
                let count = 1 + self.random.below(15);
                self.line(format_args!("{word} xmm{c}, {count}"));
                if self.wide == 16 {
                    self.lanes([a, b, c], at);
                }
            }
            9 => {
                let word = self.random.pick(&["pshufd", "pshuflw"]);
                let order = self.random.below(256);
                self.line(format_args!("{word} xmm{a}, xmm{b}, {order}"));
                let to = self.register(1);
                self.line(format_args!("pmovmskb {to}, xmm{c}"));
            }
            _ => {
                let to = self.register(0);
                let from = self.register(0);
                self.line(format_args!("movq {to}, xmm{a}"));
                self.line(format_args!("movq xmm{b}, {from}"));
                self.line(format_args!(
                    "movdqu [rbp + {}], xmm{c}",
                    at.min(MEMORY + 109)
                ));
                self.line(format_args!("movsd xmm{a}, xmm{b}"));
                self.line(format_args!("movsd xmm{c}, [rbp + {at}]"));
                self.line(format_args!("movss [rbp + {at}], xmm{b}"));
                self.line(format_args!("movdqu xmm{b}, [rbp + {at}]"));
            }
        }
    }
}

/// A case that loads its state, runs random instructions and stores it again.
pub fn write_case(index: usize, random: &mut Random, wide: usize) -> String {
    let steps = 1 + random.below(5);
    let vectors = random.below(3) == 0;
    let mut case = Case {
        text: format!("fn case_{index}() {{\n"),
        random,
        conditions: 0,
        labels: 0,
        wide,
    };
    for register in ["rbx", "rbp", "r12", "r13", "r14", "r15"] {
        case.line(format_args!("push {register}"));
    }
    case.line(format_args!("mov rbp, rdi"));
    if vectors {
        for id in 0..16 {
            let at = GENERAL + id * 16;
            let word = if id < wide { "movdqu" } else { "movsd" };
            case.line(format_args!("{word} xmm{id}, [rbp + {at}]"));
        }
    }
    for (id, names) in REGISTERS.iter().enumerate() {
        case.line(format_args!("mov {}, [rbp + {}]", names[0], id * 8));
    }
    for _ in 0..steps {
        if vectors && case.random.below(2) == 0 {
            case.vector();
        } else {
            case.integer();
        }
    }
    for (id, names) in REGISTERS.iter().enumerate() {
        case.line(format_args!("mov [rbp + {}], {}", id * 8, names[0]));
    }
    if vectors {
        for id in 0..16 {
            let at = GENERAL + id * 16;
            let word = if id < wide { "movdqu" } else { "movsd" };
            case.line(format_args!("{word} [rbp + {at}], xmm{id}"));
        }
    }
    for register in ["r15", "r14", "r13", "r12", "rbp", "rbx"] {
        case.line(format_args!("pop {register}"));
    }
    case.line(format_args!("ret"));
    case.text.push_str("}\n");
    case.text
}

pub fn write_state(random: &mut Random) -> Vec<u8> {
    let mut state = Vec::new();
    for _ in 0..14 {
        state.extend(random.word().to_le_bytes());
    }
    while state.len() < CONDITIONS {
        match random.below(3) {
            0 => state.extend((random.float() as f32).to_le_bytes().repeat(2)),
            1 => state.extend(random.word().to_le_bytes()),
            _ => state.extend(random.float().to_le_bytes()),
        }
    }
    state.resize(STATE, 0);
    state
}

/// The cases, and a function that runs each on its state.
pub fn cases_module(cases: &[String], states: &[Vec<u8>]) -> Module {
    let mut source = String::from(".arch x86_64\n.abi naked\n.section .text, align=16\n");
    for case in cases {
        source.push_str(case);
    }
    source
        .push_str(".export fn fol_run_cases() {\n    push rbx\n    lea rbx, [rip + @fol_states]\n");
    for index in 0..cases.len() {
        let _ = write!(
            source,
            "    lea rdi, [rbx + {}]\n    call @case_{index}\n",
            index * STATE
        );
    }
    source.push_str("    pop rbx\n    ret\n}\n.section .data, align=16\n.export .sym fol_states\n");
    for state in states {
        for word in state.chunks(8) {
            let word = u64::from_le_bytes(word.try_into().unwrap());
            let _ = writeln!(source, "    .u64 {word}");
        }
    }
    source.push_str(".export .sym fol_nanmovsd\n    .u64 0x7ff8000000000000\n");
    source.push_str(".export .sym fol_nanmovss\n    .u64 0x7fc00000\n");
    source.push_str(".export .sym fol_scratch\n    .zero 128\n");
    asma::syntax::parse_module(&source).unwrap()
}

pub fn object(module: &Module, target: TargetSpec) -> Vec<u8> {
    let mut module = asma::assemble_module(module).unwrap();
    super::emit(&mut module, target).unwrap()
}

pub const X86_64_MAIN: &str = "
.arch x86_64
.abi naked
.section .text, align=16
.export fn _start() {
    call @fol_run_cases
    mov eax, 1
    mov edi, 1
    lea rsi, [rip + @fol_states]
    mov edx, LENGTH
    syscall
    mov eax, 60
    xor edi, edi
    syscall
    ud2
}
";

const AARCH64_MAIN: &str = "
.fn_end
.export fn _start() {
    mov x28, sp
    bl @fol_run_cases
    movz x8, #64
    movz x0, #1
    adrp x1, @fol_states
    add x1, x1, lo12(@fol_states)
    movz x2, #LOW
    movk x2, #HIGH, lsl #16
    svc #0
    movz x8, #93
    movz x0, #0
    svc #0
    brk #1
}
";

const RISCV64_MAIN: &str = "
.export fn _start() {
    call @fol_run_cases
    li a7, 64
    li a0, 1
    la a1, @fol_states
    li a2, LENGTH
    ecall
    li a7, 93
    li a0, 0
    ecall
    ebreak
}
";

/// The entry of a program with the native routines of a processor.
fn riscv64_start(length: usize) -> Module {
    const NATIVE: &str = include_str!("../../../../fol-runtime/src/riscv64/bits.asm");
    let start = RISCV64_MAIN.replace("LENGTH", &length.to_string());
    let mut module = asma::syntax::parse_module(&format!("{NATIVE}{start}")).unwrap();
    for section in &mut module.sections {
        section
            .functions
            .iter_mut()
            .for_each(riscv64::expand_addresses);
    }
    module
}

fn aarch64_start(length: usize) -> Module {
    let start = AARCH64_MAIN
        .replace(".fn_end\n", "")
        .replace("LOW", &(length & 0xffff).to_string())
        .replace("HIGH", &(length >> 16).to_string());
    asma::syntax::parse_module(&format!("{NATIVE}{start}")).unwrap()
}

/// Links objects into a static program and returns what it prints.
pub fn run(
    dir: &Path,
    name: &str,
    linker: &str,
    runner: Option<&str>,
    objects: &[Vec<u8>],
) -> Vec<u8> {
    let program = dir.join(name);
    let mut link = Command::new(linker);
    link.args(["-static", "-nostdlib", "-o"]).arg(&program);
    for (index, bytes) in objects.iter().enumerate() {
        let path = dir.join(format!("{name}{index}.o"));
        std::fs::write(&path, bytes).unwrap();
        link.arg(path);
    }
    let linked = link.output().unwrap();
    assert!(
        linked.status.success(),
        "{}",
        String::from_utf8_lossy(&linked.stderr)
    );
    let mut command = match runner {
        Some(runner) => {
            let mut command = Command::new(runner);
            command.arg(&program);
            command
        }
        None => Command::new(&program),
    };
    let output = command.output().unwrap();
    assert!(output.status.success(), "{name}: {:?}", output.status);
    output.stdout
}

/// Whether two words agree, taking every NaN of a width for the same.
fn same_word(left: u64, right: u64) -> bool {
    let halves = |word: u64| [word as u32, (word >> 32) as u32];
    left == right
        || (f64::from_bits(left).is_nan() && f64::from_bits(right).is_nan())
        || halves(left)
            .iter()
            .zip(halves(right))
            .all(|(&left, right)| {
                left == right || (f32::from_bits(left).is_nan() && f32::from_bits(right).is_nan())
            })
}

#[test]
fn aarch64_instructions_match_the_processor() {
    let translate = |module: &Module| {
        super::translate(
            module,
            Arch::Aarch64,
            Ordering::Symbols,
            &CBoundary::default(),
        )
        .unwrap()
    };
    let spec = TargetSpec::AARCH64_LINUX_ELF;
    let compiler = fol_testkit::aarch64_c_compiler();
    match_the_processor(
        spec,
        compiler,
        "qemu-aarch64",
        16,
        &translate,
        &aarch64_start,
    );
}

#[test]
fn riscv64_instructions_match_the_processor() {
    // Everything that the cases use has a form for RISC-V.
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let refused: std::collections::BTreeSet<String> = (0..3000)
        .map(|index| cases_module(&[write_case(index, &mut random, 8)], &[]))
        .filter_map(|module| {
            let (case, _) = module.functions().next().map(|case| (case.clone(), ()))?;
            let options = riscv64::Options {
                ordering: Ordering::Symbols,
                translated: &|_| true,
                boundary: &CBoundary::default(),
            };
            let error = riscv64::Translator::new(&options).function(&case).err()?;
            Some(error.split_once(": ")?.1.to_string())
        })
        .collect();
    assert!(refused.is_empty(), "{refused:#?}");
    let translate = |module: &Module| {
        super::translate(
            module,
            Arch::Riscv64,
            Ordering::Symbols,
            &CBoundary::default(),
        )
        .unwrap()
    };
    let spec = TargetSpec::RISCV64_ELF;
    let compiler = fol_testkit::riscv64_c_compiler();
    match_the_processor(
        spec,
        compiler,
        "qemu-riscv64",
        8,
        &translate,
        &riscv64_start,
    );
}

/// Runs random instructions on this processor, and translated ones in an emulator.
fn match_the_processor(
    spec: TargetSpec,
    compiler: Option<String>,
    emulator: &str,
    wide: usize,
    translate: &dyn Fn(&Module) -> Module,
    start_of: &dyn Fn(usize) -> Module,
) {
    let rounds: u64 = std::env::var("FOL_TRANSLATE_ROUNDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1);
    let (Some(host), Some(target)) = (fol_testkit::interop_gcc(), compiler) else {
        fol_testkit::skip("no C compilers for both processors");
        return;
    };
    let fixture = fol_testkit::TempFixture::new(emulator);
    std::fs::create_dir_all(fixture.path()).unwrap();
    for round in 0..rounds {
        let mut random = Random(0x9e37_79b9_7f4a_7c15 ^ (round << 32 | round));
        let cases: Vec<String> = (0..1500)
            .map(|index| write_case(index, &mut random, wide))
            .collect();
        let states: Vec<Vec<u8>> = cases.iter().map(|_| write_state(&mut random)).collect();
        let module = cases_module(&cases, &states);
        let length = cases.len() * STATE;

        let start = X86_64_MAIN.replace("LENGTH", &length.to_string());
        let expected = run(
            fixture.path(),
            "native",
            &host,
            None,
            &[
                object(&module, TargetSpec::X86_64_LINUX_ELF),
                object(
                    &asma::syntax::parse_module(&start).unwrap(),
                    TargetSpec::X86_64_LINUX_ELF,
                ),
            ],
        );
        let (translated, native) = (translate(&module), start_of(length));
        let found = run(
            fixture.path(),
            "translated",
            &target,
            Some(emulator),
            &[object(&translated, spec), object(&native, spec)],
        );
        assert_eq!(expected.len(), length);
        assert_eq!(found.len(), length);
        compare(&cases, &expected, &found, round);
    }
}

/// Compares the states that cases left on two processors.
pub fn compare(cases: &[String], expected: &[u8], found: &[u8], round: u64) {
    let mut wrong = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let body = case
            .split_once("mov r15, [rbp + 104]\n")
            .and_then(|(_, rest)| rest.split_once("    mov [rbp + 0], rax"))
            .map_or(case.as_str(), |(body, _)| body);
        let range = index * STATE..(index + 1) * STATE;
        let words = |bytes: &[u8]| -> Vec<u64> {
            bytes[range.clone()]
                .chunks(8)
                .map(|word| u64::from_le_bytes(word.try_into().unwrap()))
                .collect()
        };
        let (left, right) = (words(expected), words(found));
        for (at, (left, right)) in left.iter().zip(&right).enumerate() {
            if !same_word(*left, *right) {
                wrong.push(format!(
                    "round {round}, word {at}: {left:#x} became {right:#x}\n{body}"
                ));
                break;
            }
        }
    }
    // The shortest cases tell the most.
    wrong.sort_by_key(String::len);
    assert!(
        wrong.is_empty(),
        "{} cases differ; the first are\n{}",
        wrong.len(),
        wrong[..wrong.len().min(14)].join("\n")
    );
}

/// Every function of the runtime has a form for RISC-V, and the assembler takes
/// it.
#[test]
fn the_whole_runtime_translates_to_riscv64() {
    let mut refused = std::collections::BTreeMap::<String, Vec<String>>::new();
    let mut done = 0;
    for (name, source) in crate::direct::runtime_archive::runtime_sources() {
        if ["unwind", "x86_64/sha"].contains(name) {
            continue;
        }
        let module = asma::syntax::parse_module(source).unwrap();
        for function in module.functions() {
            let mut alone = asma::ir::Module::new(module.arch, asma::target::CallingConv::SysV64);
            let mut section = asma::ir::Section::text(module.arch);
            section.functions.push(function.clone());
            alone.sections.push(section);
            let result = super::translate(
                &alone,
                Arch::Riscv64,
                Ordering::Shared,
                &CBoundary::default(),
            )
            .and_then(|module| asma::assemble_module(&module).map_err(|error| error.to_string()));
            match result {
                Ok(_) => done += 1,
                Err(error) => {
                    let error: String = error.chars().take(170).collect();
                    let reason = error.rsplit(": ").next().unwrap_or_default().to_string();
                    refused
                        .entry(reason)
                        .or_default()
                        .push(format!("{name}/{error}"));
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
