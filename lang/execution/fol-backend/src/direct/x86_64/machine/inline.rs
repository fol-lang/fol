//! Assembly routines that are written into their callers.

use super::super::emit::{inst1, label_item};
use super::code::{CALL_CLOBBERS, RSP};
use asma::ir::{Function, FunctionItem, Instruction, Operand, Reg, RegClass};

/// The body of an assembly routine and the registers it may change.
#[derive(Clone, Debug)]
pub struct InlineBody {
    items: Vec<FunctionItem>,
    labels: Vec<String>,
    pub clobbers: u32,
}

/// Instructions that touch no register but their operands.
const PLAIN: &[&str] = &[
    "adc",
    "adcx",
    "add",
    "adox",
    "and",
    "andn",
    "blsi",
    "blsmsk",
    "blsr",
    "bsf",
    "bsr",
    "bswap",
    "bt",
    "btc",
    "btr",
    "bts",
    "cmp",
    "crc32",
    "dec",
    "imul",
    "inc",
    "jmp",
    "lea",
    "lzcnt",
    "movabs",
    "movbe",
    "movd",
    "movdqa",
    "movdqu",
    "movq",
    "movsx",
    "movsxd",
    "movzx",
    "mov",
    "neg",
    "nop",
    "not",
    "or",
    "pdep",
    "pext",
    "popcnt",
    "ret",
    "rol",
    "ror",
    "rorx",
    "sar",
    "sarx",
    "sbb",
    "shl",
    "shlx",
    "shr",
    "shrx",
    "sub",
    "test",
    "tzcnt",
    "xor",
    "movaps",
    "movups",
    "movapd",
    "movupd",
    "movss",
    "movsd",
    "addsd",
    "subsd",
    "mulsd",
    "divsd",
    "sqrtsd",
    "addss",
    "subss",
    "mulss",
    "divss",
    "sqrtss",
    "addpd",
    "subpd",
    "mulpd",
    "divpd",
    "addps",
    "subps",
    "mulps",
    "divps",
    "xorps",
    "xorpd",
    "andps",
    "andpd",
    "orps",
    "orpd",
    "pxor",
    "por",
    "pand",
    "pandn",
    "paddb",
    "paddw",
    "paddd",
    "paddq",
    "psubb",
    "psubw",
    "psubd",
    "psubq",
    "pcmpeqb",
    "pcmpeqw",
    "pcmpeqd",
    "pcmpgtb",
    "pcmpgtw",
    "pcmpgtd",
    "pmovmskb",
    "pshufd",
    "pshufb",
    "aesenc",
    "aesenclast",
    "aesdec",
    "aesdeclast",
    "aesimc",
    "aeskeygenassist",
];

fn is_plain(inst: &Instruction) -> bool {
    let name = inst.mnemonic.as_str();
    let listed = match name {
        "imul" => inst.operands.len() > 1,
        name => PLAIN.contains(&name) || name.starts_with('j'),
    };
    let family = name.starts_with("set")
        || name.starts_with("cmov")
        || name.starts_with('v') && !name.starts_with("vzero") && !name.contains("str");
    listed || family
}

impl InlineBody {
    /// Takes in a routine if it can run in the middle of another one.
    pub fn new(function: &Function) -> Option<Self> {
        const MOST: usize = 32;
        let count = function.items.len();
        let mut body = Self {
            items: function.items.clone(),
            labels: Vec::new(),
            clobbers: 0,
        };
        let ends = |item: &FunctionItem| matches!(item, FunctionItem::Inst(inst) if inst.mnemonic == "ret");
        if count > MOST || !function.items.last().is_some_and(ends) {
            return None;
        }
        for item in &function.items {
            match item {
                FunctionItem::Label { name, .. } => body.labels.push(name.clone()),
                FunctionItem::Inst(inst) if inst.raw_bytes.is_empty() => {
                    if !is_plain(inst) {
                        body.clobbers |= CALL_CLOBBERS;
                    }
                    for operand in &inst.operands {
                        body.touch(operand)?;
                    }
                }
                FunctionItem::Align { .. } => {}
                _ => return None,
            }
        }
        let fits = body.clobbers & !CALL_CLOBBERS == 0 && !body.is_unusual();
        fits.then_some(body)
    }

    /// Whether the body does what only a routine of its own can do.
    fn is_unusual(&self) -> bool {
        const KEPT: [&str; 10] = [
            "call", "push", "pop", "pushfq", "popfq", "leave", "enter", "syscall", "int3", "cpuid",
        ];
        self.items.iter().any(|item| match item {
            FunctionItem::Inst(inst) => {
                let is_jump = inst.mnemonic.starts_with('j');
                let goes_away = is_jump
                    && !matches!(inst.operands.first(), Some(Operand::Label(name)) if self.labels.contains(name));
                let text = inst.operands.iter().filter(|operand| matches!(operand, Operand::Mem(_)));
                let points_inside = text
                    .map(|operand| format!("{operand:?}"))
                    .any(|text| self.labels.iter().any(|label| text.contains(label.as_str())));
                goes_away || points_inside || KEPT.contains(&inst.mnemonic.as_str())
            }
            _ => false,
        })
    }

    fn touch(&mut self, operand: &Operand) -> Option<()> {
        match operand {
            Operand::Reg(reg) => self.touch_register(reg),
            Operand::Mem(mem) => {
                let parts = mem.base.iter().chain(&mem.index);
                parts
                    .into_iter()
                    .try_for_each(|reg| self.touch_register(reg))
            }
            _ => Some(()),
        }
    }

    fn touch_register(&mut self, reg: &Reg) -> Option<()> {
        let bit = match reg.class {
            RegClass::Gpr if reg.high_byte => u32::from(reg.id & 3),
            RegClass::Gpr if reg.id == RSP => return None,
            RegClass::Gpr => u32::from(reg.id),
            RegClass::Vec if reg.id < 16 => 16 + u32::from(reg.id),
            RegClass::Vec => return Some(()),
            _ => return None,
        };
        self.clobbers |= 1 << bit;
        Some(())
    }

    /// Writes the body with labels of its own.
    pub fn write(&self, prefix: &str, out: &mut Vec<FunctionItem>) {
        let own = |name: &str| format!("{prefix}_{}", name.trim_start_matches('.'));
        let end = format!("{prefix}_end");
        let last = self.items.len() - 1;
        let mut leaves = false;
        for (at, item) in self.items.iter().enumerate() {
            match item {
                FunctionItem::Label { name, .. } => out.push(label_item(own(name))),
                FunctionItem::Inst(inst) if inst.mnemonic == "ret" => {
                    if at != last {
                        out.push(inst1("jmp", Operand::Label(end.clone())));
                        leaves = true;
                    }
                }
                FunctionItem::Inst(inst) => {
                    let mut inst = inst.clone();
                    for operand in &mut inst.operands {
                        if let Operand::Label(name) = operand {
                            *name = own(name);
                        }
                    }
                    out.push(FunctionItem::Inst(inst));
                }
                other => out.push(other.clone()),
            }
        }
        if leaves {
            out.push(label_item(end));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::InlineBody;
    use asma::ir::{AbiSignature, AbiType};
    use asma::target::{Arch, CallingConv};

    fn body(text: &str) -> Option<InlineBody> {
        let sig = AbiSignature::new(Vec::new(), AbiType::Void, CallingConv::SysV64);
        let context = asma::syntax::BodyParseContext::default();
        let function = asma::syntax::parse_function_body("f", Arch::X86_64, sig, text, &context);
        InlineBody::new(&function.expect("valid assembly"))
    }

    #[test]
    fn bodies_list_the_registers_they_change() {
        let count = body("xor eax, eax\npopcnt rax, rdi\nret").expect("inline");
        assert_eq!(count.clobbers, 1 | 1 << 7);
        let wide = body("mov rax, rdi\nmul rsi\nret").expect("inline");
        assert_eq!(wide.clobbers, super::CALL_CLOBBERS);
    }

    #[test]
    fn bodies_that_need_a_frame_stay_routines() {
        assert!(body("push rbx\npop rbx\nret").is_none());
        assert!(body("mov rax, [rsp + 8]\nret").is_none());
        assert!(body("mov rbx, rdi\nret").is_none());
    }

    #[test]
    fn early_returns_jump_to_the_end() {
        let early = body("test rdi, rdi\njz .none\nmov rax, rdi\nret\n.none:\nxor eax, eax\nret");
        let mut out = Vec::new();
        early.expect("inline").write(".La", &mut out);
        let text = format!("{out:?}");
        assert!(text.contains(".La_none") && text.contains(".La_end"));
        assert!(!text.contains("\"ret\""));
    }
}
