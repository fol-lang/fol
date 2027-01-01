//! The code of a routine as the optimizer sees it: blocks of instructions over
//! numbered values.

use super::inline::InlineBody;
use super::region::Kind;
use super::CallNote;
use asma::diag::Span;
use asma::ir::{FunctionItem, Instruction, MemAddr, Operand, Reg, RegClass};
use fol_types::tables::HashMap;

/// A value or, below `FIRST_VALUE`, a variable that is set more than once.
pub type Val = u32;
pub const NO_VAL: Val = u32::MAX;
/// General registers are the variables 0 to 15, vector registers 16 to 31.
pub const XMM0: Val = 16;
const SPARE: Val = 32;
pub const FIRST_VALUE: Val = 64;

pub const RAX: u8 = 0;
pub const RCX: u8 = 1;
pub const RDX: u8 = 2;
pub const RSP: u8 = 4;
pub const RBP: u8 = 5;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Base {
    None,
    Val(Val),
    /// A piece of the frame.
    Object(u32),
    Symbol(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Mem {
    pub base: Base,
    pub index: Val,
    pub scale: u8,
    pub disp: i64,
}

impl Mem {
    /// The values that the address is made of. Either one can be an address.
    pub fn values(&self) -> impl Iterator<Item = Val> {
        let base = match self.base {
            Base::Val(val) => val,
            _ => NO_VAL,
        };
        [base, self.index].into_iter().filter(|&val| val != NO_VAL)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Arg {
    None,
    Val(Val),
    Imm(i64),
    Mem(Mem),
    Symbol(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Alu {
    Add,
    Or,
    Adc,
    Sbb,
    And,
    Sub,
    Xor,
}

/// A condition by its machine code; the lowest bit negates it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Cond(pub u8);

const CONDS: [&str; 16] = [
    "o", "no", "b", "ae", "e", "ne", "be", "a", "s", "ns", "p", "np", "l", "ge", "le", "g",
];

impl Cond {
    pub const E: Self = Self(4);
    pub const NE: Self = Self(5);

    pub fn parse(name: &str) -> Option<Self> {
        let name = match name {
            "z" => "e",
            "nz" => "ne",
            "c" | "nae" => "b",
            "nc" | "nb" => "ae",
            "na" => "be",
            "nbe" => "a",
            "nge" => "l",
            "nl" => "ge",
            "ng" => "le",
            "nle" => "g",
            other => other,
        };
        CONDS
            .iter()
            .position(|cond| *cond == name)
            .map(|at| Self(at as u8))
    }

    pub fn name(self) -> &'static str {
        CONDS[self.0 as usize]
    }

    pub fn not(self) -> Self {
        Self(self.0 ^ 1)
    }

    /// The condition that holds when the compared operands trade places.
    pub fn swapped(self) -> Option<Self> {
        Some(Self(match self.0 {
            2 => 7,
            3 => 6,
            6 => 3,
            7 => 2,
            12 => 15,
            13 => 14,
            14 => 13,
            15 => 12,
            4 | 5 => self.0,
            _ => return None,
        }))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Op {
    /// Copies, loads or sets a value. 32 bits clear the rest of a register.
    Mov,
    /// Replaces the lowest bits of the first operand by the second.
    Insert,
    Zext,
    Sext,
    Lea,
    /// Writes the second operand to the first.
    Store,
    Alu(Alu),
    AluMem(Alu),
    Not,
    Neg,
    /// Turns the order of the bytes around.
    Turn,
    Shift(&'static str),
    Mul,
    Bit(&'static str),
    Cmp,
    Test,
    /// Tells whether a bit of the first operand is set, by its number.
    Has,
    FCmp(&'static str),
    Set(Cond),
    Cmov(Cond),
    /// An instruction whose operands sit in the registers it names.
    Wide(&'static str),
    FZero,
    /// A vector operation that replaces its first operand.
    FAlu(&'static str),
    /// An operation that sets a register from one operand.
    Convert(&'static str),
    Call,
    /// Sets up the register in which `Pick` works out the address.
    Table,
    /// Goes to the entry with the given number in the table after it.
    Pick,
    Phi,
    Entry,
    Return,
    Nop,
}

/// Operands in given registers, or by predecessor for a phi.
#[derive(Clone, Default, Debug)]
pub struct Fixed {
    pub uses: Vec<(u16, Val)>,
    pub defs: Vec<(u16, Val)>,
    /// The registers whose value is lost.
    pub clobbers: u32,
    /// Whether the read registers were guessed.
    pub guessed: bool,
    /// Whether no address that a call gets is still known after it.
    pub forgets: bool,
    /// The source place of a call.
    pub place: Option<Span>,
}

#[derive(Clone, Debug)]
pub struct Ins {
    pub op: Op,
    pub kind: Kind,
    pub bits: u16,
    /// The width of the operand of an extension.
    pub from: u16,
    pub def: Val,
    pub args: [Arg; 3],
    pub fixed: Option<Box<Fixed>>,
}

impl Ins {
    pub fn new(op: Op, bits: u16, def: Val, args: [Arg; 3]) -> Self {
        Self {
            op,
            kind: Kind::Unknown,
            bits,
            from: bits,
            def,
            args,
            fixed: None,
        }
    }

    #[inline]
    pub fn is_phi(&self) -> bool {
        matches!(self.op, Op::Phi)
    }

    pub fn copy(def: Val, from: Val) -> Self {
        Self::new(Op::Mov, 64, def, [Arg::Val(from), Arg::None, Arg::None])
    }

    /// Whether the result takes the register of the first operand.
    pub fn is_tied(&self) -> bool {
        match self.op {
            Op::Alu(_) | Op::Not | Op::Neg | Op::Turn | Op::Shift(_) | Op::Bit(_) => true,
            Op::Insert | Op::Set(_) => self.args[0] != Arg::None,
            Op::Cmov(_) | Op::FAlu(_) => true,
            Op::Mul => !matches!(self.args[1], Arg::Imm(_)),
            _ => false,
        }
    }

    pub fn sets_flags(&self) -> bool {
        match self.op {
            Op::Alu(_) | Op::AluMem(_) | Op::Neg | Op::Shift(_) | Op::Mul | Op::Bit(_) => true,
            Op::Cmp | Op::Test | Op::Has | Op::FCmp(_) | Op::Call => true,
            Op::Wide(name) => !matches!(name, "cqo" | "cdq" | "cwd" | "cbw"),
            _ => false,
        }
    }

    pub fn reads_flags(&self) -> bool {
        matches!(
            self.op,
            Op::Set(_)
                | Op::Cmov(_)
                | Op::Alu(Alu::Adc | Alu::Sbb)
                | Op::AluMem(Alu::Adc | Alu::Sbb)
        )
    }

    /// Whether all registers that calls may change lose their value.
    pub fn is_full_call(&self) -> bool {
        let clobbers = self.fixed.as_ref().map_or(0, |fixed| fixed.clobbers);
        self.op == Op::Call && clobbers & CALL_CLOBBERS == CALL_CLOBBERS
    }

    pub fn writes_memory(&self) -> bool {
        matches!(self.op, Op::Store | Op::AluMem(_) | Op::Call)
    }

    /// The width of the memory operand.
    pub fn memory_bits(&self) -> u16 {
        match self.op {
            Op::Zext | Op::Sext | Op::Convert(_) => self.from,
            Op::Call => 64,
            _ => self.bits,
        }
    }

    /// Whether the instruction does more than set its result and the flags.
    pub fn has_effect(&self) -> bool {
        self.writes_memory()
            || matches!(
                self.op,
                Op::Entry | Op::Return | Op::Pick | Op::Wide("div" | "idiv")
            )
    }

    /// Visits what it takes from registers apart from addresses.
    pub fn each_operand(&self, mut seen: impl FnMut(Val)) {
        for arg in &self.args {
            if let Arg::Val(val) = arg {
                seen(*val);
            }
        }
        if let Some(fixed) = &self.fixed {
            fixed.uses.iter().for_each(|&(_, val)| seen(val));
        }
    }

    pub fn each_use(&self, mut seen: impl FnMut(Val)) {
        for arg in &self.args {
            match arg {
                Arg::Val(val) => seen(*val),
                Arg::Mem(mem) => {
                    if let Base::Val(val) = mem.base {
                        seen(val);
                    }
                    if mem.index != NO_VAL {
                        seen(mem.index);
                    }
                }
                _ => {}
            }
        }
        if let Some(fixed) = &self.fixed {
            fixed.uses.iter().for_each(|&(_, val)| seen(val));
        }
    }

    pub fn each_use_mut(&mut self, mut change: impl FnMut(&mut Val)) {
        for arg in &mut self.args {
            match arg {
                Arg::Val(val) => change(val),
                Arg::Mem(mem) => {
                    if let Base::Val(val) = &mut mem.base {
                        change(val);
                    }
                    if mem.index != NO_VAL {
                        change(&mut mem.index);
                    }
                }
                _ => {}
            }
        }
        if let Some(fixed) = &mut self.fixed {
            fixed.uses.iter_mut().for_each(|(_, val)| change(val));
        }
    }

    pub fn each_def(&self, mut seen: impl FnMut(Val)) {
        if self.def != NO_VAL {
            seen(self.def);
        }
        if let Some(fixed) = &self.fixed {
            fixed.defs.iter().for_each(|&(_, val)| seen(val));
        }
    }

    pub fn each_def_mut(&mut self, mut change: impl FnMut(&mut Val)) {
        if self.def != NO_VAL {
            change(&mut self.def);
        }
        if let Some(fixed) = &mut self.fixed {
            fixed.defs.iter_mut().for_each(|(_, val)| change(val));
        }
    }

    /// The bits of the operand at `at` that matter.
    pub fn use_bits(&self, at: usize) -> u16 {
        match self.op {
            Op::Zext | Op::Sext => self.from,
            Op::Insert | Op::Set(_) if at == 0 => 64,
            Op::Alu(_) | Op::Not | Op::Neg | Op::Shift(_) | Op::Bit(_) | Op::Cmov(_)
                if self.bits < 32 && at == 0 =>
            {
                64
            }
            Op::Shift(_) if at == 1 => 8,
            Op::Convert(_) => self.from,
            Op::Phi | Op::Call | Op::Entry | Op::Return => 64,
            _ => self.bits,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Term {
    Jump(u32),
    /// Goes to the first block if the condition holds.
    Branch(Cond, u32, u32),
    /// A place in a table of jumps: goes to the first block or on to the rest
    /// of the table, which are taken as often as the numbers say.
    Entry([u16; 2], u32, u32),
    Return,
    Trap,
}

impl Term {
    pub fn targets(self) -> impl Iterator<Item = u32> {
        let (one, two) = match self {
            Self::Jump(to) => (Some(to), None),
            Self::Branch(_, then, other) | Self::Entry(_, then, other) => (Some(then), Some(other)),
            _ => (None, None),
        };
        one.into_iter().chain(two)
    }

    pub fn each_target_mut(&mut self, mut change: impl FnMut(&mut u32)) {
        match self {
            Self::Jump(to) => change(to),
            Self::Branch(_, then, other) | Self::Entry(_, then, other) => {
                change(then);
                change(other);
            }
            _ => {}
        }
    }
}

#[derive(Clone, Debug)]
pub struct Block {
    pub ins: Vec<Ins>,
    pub term: Term,
    pub preds: Vec<u32>,
    pub depth: u32,
}

/// A piece of the frame.
#[derive(Clone, Debug)]
pub struct Object {
    pub size: u64,
    /// Where the piece must lie above the final stack pointer.
    pub pinned: Option<i64>,
    /// The caller's part of the stack.
    pub incoming: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    Gpr,
    Xmm,
}

/// Memory that a register leads to at the start and that is there until the
/// routine returns.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Reach {
    pub reg: u8,
    pub size: u64,
    /// Whether nothing changes it meanwhile.
    pub steady: bool,
}

pub struct Code {
    pub blocks: Vec<Block>,
    /// The registers that hold the addresses of lent parameters at the start.
    pub lent: u32,
    /// Those of them that lead to a record or container.
    pub records: u32,
    /// What the lent parameters lead to.
    pub reaches: Vec<Reach>,
    /// Whether `rdi` holds the address for the result at the start.
    pub returns_into: bool,
    pub objects: Vec<Object>,
    pub symbols: Vec<String>,
    /// The bodies of the routines that calls write out, by symbol.
    pub inlines: HashMap<u32, InlineBody>,
    pub classes: Vec<Class>,
    pub aim: Aim,
}

/// What the code is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aim {
    Machine,
    /// Translation for another processor, for which places and distances in x86-64
    /// code mean nothing.
    Processor,
    /// The same for one that works out each half of a vector on its own.
    Halves,
    /// The same for one without vectors, or jumps by a table.
    Small,
    /// The same for WebAssembly, which has jumps by a table of its own.
    Module,
}

impl Code {
    pub fn class(&self, val: Val) -> Class {
        match self.classes.get(val.wrapping_sub(FIRST_VALUE) as usize) {
            Some(class) => *class,
            None if (XMM0..XMM0 + 16).contains(&val) => Class::Xmm,
            None => Class::Gpr,
        }
    }

    pub fn fresh(&mut self, class: Class) -> Val {
        self.classes.push(class);
        FIRST_VALUE + self.classes.len() as u32 - 1
    }

    pub fn values(&self) -> usize {
        FIRST_VALUE as usize + self.classes.len()
    }

    /// The values that lead to such memory.
    pub fn reached(&self) -> Vec<(Val, Reach)> {
        let entry = self.blocks[0].ins.iter().find(|ins| ins.op == Op::Entry);
        let defs = entry.iter().flat_map(|ins| &ins.fixed);
        let defs = defs.flat_map(|fixed| &fixed.defs);
        let reach = |&(reg, val): &(u16, Val)| {
            let known = self.reaches.iter().find(|r| u16::from(r.reg) == reg);
            Some((val, *known?))
        };
        defs.filter_map(reach).collect()
    }

    /// Recomputes who jumps to each block that has no phis; the others have to
    /// be right already.
    pub fn link_like_before(&mut self) {
        let mut preds: Vec<Vec<u32>> = vec![Vec::new(); self.blocks.len()];
        for (at, block) in self.blocks.iter().enumerate() {
            for to in block.term.targets() {
                preds[to as usize].push(at as u32);
            }
        }
        for (block, preds) in self.blocks.iter_mut().zip(preds) {
            if block.ins.first().is_none_or(|ins| !ins.is_phi()) {
                block.preds = preds;
            }
        }
    }

    /// Recomputes who jumps to each block.
    pub fn link(&mut self) {
        for block in &mut self.blocks {
            block.preds.clear();
        }
        for at in 0..self.blocks.len() {
            let term = self.blocks[at].term;
            for to in term.targets() {
                self.blocks[to as usize].preds.push(at as u32);
            }
        }
    }
}

/// What a call passes in registers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CallShape {
    pub general: u8,
    pub vector: u8,
    /// Whether it returns in a general or a vector register.
    pub returns: Option<Class>,
}

impl CallShape {
    /// A routine that gets addresses, and may return a number.
    pub fn of(general: u8, returns: bool) -> Self {
        Self {
            general,
            vector: 0,
            returns: returns.then_some(Class::Gpr),
        }
    }
}

pub const ARG_REGS: [u8; 6] = [7, 6, 2, 1, 8, 9];
/// Registers that a call does not preserve.
pub const CALL_CLOBBERS: u32 = 0xffff_0fc7;

/// The frame that the emitted code expects.
pub struct Frame<'a> {
    /// Offsets from the old frame pointer and sizes of the locals.
    pub locals: Vec<(i64, u64)>,
    pub calls: &'a dyn Fn(&str) -> Option<CallShape>,
    /// The routines that are written into their callers.
    pub inlines: &'a HashMap<String, InlineBody>,
    /// What is known about calls, by their position.
    pub notes: &'a HashMap<usize, CallNote>,
    /// What is known about accesses to the memory, by their position.
    pub kinds: &'a HashMap<usize, Kind>,
    pub entry: CallShape,
    pub returns: Option<Class>,
    /// The registers with addresses that nothing else leads to.
    pub lent: u32,
    /// Those of them that lead to a record or container.
    pub records: u32,
    /// What the lent parameters lead to.
    pub reaches: Vec<Reach>,
    /// Whether `rdi` holds the address for the result at the start.
    pub returns_into: bool,
    pub epilogue: &'a str,
    pub aim: Aim,
}

/// An allocation on the stack that is in force.
#[derive(Clone, Copy)]
struct Scope {
    parent: u32,
    object: u32,
    size: i64,
}

const TOP: u32 = 0;

struct Decoder<'a> {
    items: &'a [FunctionItem],
    frame: &'a Frame<'a>,
    code: Code,
    symbols: HashMap<String, u32>,
    scopes: Vec<Scope>,
    scope_of: HashMap<usize, u32>,
    /// The locals by the start of their storage.
    locals: Vec<(i64, i64, u32)>,
    incoming: u32,
}

/// Reads the emitted items, or says what stands in the way.
pub fn decode(items: &[FunctionItem], frame: &Frame<'_>) -> Result<Code, String> {
    let mut decoder = Decoder {
        items,
        frame,
        code: Code {
            blocks: Vec::new(),
            lent: frame.lent,
            records: frame.records,
            reaches: frame.reaches.clone(),
            returns_into: frame.returns_into,
            objects: Vec::new(),
            symbols: Vec::new(),
            inlines: HashMap::default(),
            classes: Vec::new(),
            aim: frame.aim,
        },
        symbols: HashMap::default(),
        scopes: vec![Scope {
            parent: TOP,
            object: 0,
            size: 0,
        }],
        scope_of: HashMap::default(),
        locals: Vec::new(),
        incoming: 0,
    };
    decoder.incoming = decoder.object(u64::MAX / 4);
    decoder.code.objects[0].incoming = true;
    let mut locals = frame.locals.clone();
    locals.sort_unstable();
    let mut pieces: Vec<(i64, i64)> = Vec::new();
    for (start, size) in locals.into_iter().filter(|&(_, size)| size > 0) {
        let end = start + size as i64;
        match pieces.last_mut() {
            Some((_, last)) if start < *last => *last = end.max(*last),
            _ => pieces.push((start, end)),
        }
    }
    for (start, end) in pieces {
        let object = decoder.object((end - start) as u64);
        decoder.locals.push((start, end, object));
    }
    decoder.run()?;
    decoder.check_bounds()?;
    Ok(decoder.code)
}

type Decoded<T> = Result<T, String>;

fn refuse<T>(inst: &Instruction) -> Decoded<T> {
    let kinds: Vec<&str> = inst
        .operands
        .iter()
        .map(|operand| match operand {
            Operand::Reg(_) => "reg",
            Operand::Imm(_) => "imm",
            Operand::Mem(_) => "mem",
            Operand::Label(_) => "label",
            Operand::Symbol(_) => "symbol",
            _ => "other",
        })
        .collect();
    Err(format!("{} {}", inst.mnemonic, kinds.join(",")))
}

/// Splits a jump into its condition and target.
fn jump_of(inst: &Instruction) -> Option<(Option<Cond>, &str)> {
    let [Operand::Label(target)] = inst.operands.as_slice() else {
        return None;
    };
    let rest = inst.mnemonic.strip_prefix('j')?;
    if rest == "mp" {
        return Some((None, target));
    }
    Some((Some(Cond::parse(rest)?), target))
}

impl Decoder<'_> {
    fn object(&mut self, size: u64) -> u32 {
        self.code.objects.push(Object {
            size,
            pinned: None,
            incoming: false,
        });
        self.code.objects.len() as u32 - 1
    }

    fn symbol(&mut self, name: &str) -> u32 {
        if let Some(&id) = self.symbols.get(name) {
            return id;
        }
        let id = self.code.symbols.len() as u32;
        self.code.symbols.push(name.to_string());
        self.symbols.insert(name.to_string(), id);
        id
    }

    fn run(&mut self) -> Decoded<()> {
        // Finds the blocks: a label or the instruction after a jump starts one.
        let mut starts: Vec<usize> = vec![0];
        let mut labels: HashMap<&str, usize> = HashMap::default();
        for (at, item) in self.items.iter().enumerate() {
            match item {
                FunctionItem::Label { name, .. } => {
                    labels.insert(name, at);
                    starts.push(at);
                }
                FunctionItem::Inst(inst)
                    if inst.mnemonic == "ud2" || inst.mnemonic.starts_with('j') =>
                {
                    starts.push(at + 1);
                }
                FunctionItem::Inst(_) | FunctionItem::Align { .. } => {}
                FunctionItem::Data(_) => return Err("data".into()),
            }
        }
        starts.sort_unstable();
        starts.dedup();
        let end = self.items.len();
        if starts.last() != Some(&end) {
            starts.push(end);
        }
        // The last start is the end of the body, where the routine returns.
        let block_at: HashMap<usize, u32> = starts
            .iter()
            .enumerate()
            .map(|(block, &at)| (at, block as u32))
            .collect();
        let exit = starts.len() as u32 - 1;
        let find = |label: &str| -> Decoded<u32> {
            if label == self.frame.epilogue {
                return Ok(exit);
            }
            let at = labels.get(label).ok_or_else(|| format!("label {label}"))?;
            Ok(block_at[at])
        };

        let mut terms = Vec::with_capacity(starts.len());
        for block in 0..exit {
            let (from, to) = (starts[block as usize], starts[block as usize + 1]);
            let term = match (from < to).then(|| &self.items[to - 1]) {
                Some(FunctionItem::Inst(inst)) if inst.mnemonic == "ud2" => Term::Trap,
                Some(FunctionItem::Inst(inst)) if inst.mnemonic.starts_with('j') => {
                    match jump_of(inst) {
                        Some((None, target)) => Term::Jump(find(target)?),
                        Some((Some(cond), target)) => {
                            let target = find(target)?;
                            if target == block + 1 {
                                Term::Jump(target)
                            } else {
                                Term::Branch(cond, target, block + 1)
                            }
                        }
                        None => return refuse(inst),
                    }
                }
                _ => Term::Jump(block + 1),
            };
            terms.push(term);
        }

        // Reads the blocks along the paths that reach them, with the stack
        // allocations in force.
        let mut scope_in: Vec<Option<u32>> = vec![None; starts.len()];
        let mut read: Vec<Option<Block>> = vec![None; starts.len()];
        scope_in[0] = Some(TOP);
        let mut open = vec![0u32];
        while let Some(block) = open.pop() {
            if read[block as usize].is_some() {
                continue;
            }
            let mut scope = scope_in[block as usize].unwrap_or(TOP);
            let mut ins = Vec::new();
            let term = if block == exit {
                if scope != TOP {
                    return Err("stack in use at the end".into());
                }
                Term::Return
            } else {
                for at in starts[block as usize]..starts[block as usize + 1] {
                    if let FunctionItem::Inst(inst) = &self.items[at] {
                        let known = ins.len();
                        self.decode(at, inst, &mut scope, &mut ins)?;
                        if let Some(&kind) = self.frame.kinds.get(&at) {
                            ins[known..].iter_mut().for_each(|ins| ins.kind = kind);
                        }
                    }
                }
                terms[block as usize]
            };
            for to in term.targets() {
                match scope_in[to as usize] {
                    Some(known) if known != scope => return Err("stack depths differ".into()),
                    Some(_) => {}
                    None => {
                        scope_in[to as usize] = Some(scope);
                        open.push(to);
                    }
                }
            }
            read[block as usize] = Some(Block {
                ins,
                term,
                preds: Vec::new(),
                depth: 0,
            });
        }

        // Keeps the blocks that are reached.
        let mut number = vec![0u32; read.len()];
        let mut kept = 0;
        for (block, body) in read.iter().enumerate() {
            number[block] = kept;
            kept += u32::from(body.is_some());
        }
        self.code.blocks = read.into_iter().flatten().collect();
        for block in &mut self.code.blocks {
            block.term.each_target_mut(|to| *to = number[*to as usize]);
        }

        let mut entry = Ins::new(Op::Entry, 64, NO_VAL, [Arg::None; 3]);
        entry.fixed = Some(Box::new(Fixed {
            defs: passed(self.frame.entry),
            ..Fixed::default()
        }));
        self.code.blocks[0].ins.insert(0, entry);
        for block in &mut self.code.blocks {
            if block.term == Term::Return {
                let mut ret = Ins::new(Op::Return, 64, NO_VAL, [Arg::None; 3]);
                ret.fixed = Some(Box::new(Fixed {
                    uses: returned(self.frame.returns),
                    ..Fixed::default()
                }));
                block.ins.push(ret);
            }
        }
        self.code.link();
        // The entry must have no predecessor of its own.
        if !self.code.blocks[0].preds.is_empty() {
            return Err("jump to the entry".into());
        }
        Ok(())
    }

    /// Makes sure that no access reaches from one piece of the frame to another.
    fn check_bounds(&self) -> Decoded<()> {
        for ins in self.code.blocks.iter().flat_map(|block| &block.ins) {
            let width = if ins.op == Op::Lea {
                0
            } else {
                ins.memory_bits()
            };
            for arg in &ins.args {
                let Arg::Mem(mem) = arg else { continue };
                let Base::Object(object) = mem.base else {
                    continue;
                };
                let end = mem.disp + i64::from(width / 8);
                if mem.disp < 0 || end as u64 > self.code.objects[object as usize].size {
                    return Err("access across slots".into());
                }
            }
        }
        Ok(())
    }

    fn reg(&self, reg: &Reg) -> Option<Val> {
        match reg.class {
            RegClass::Gpr if !reg.high_byte && reg.id != RSP && reg.id != RBP => {
                Some(u32::from(reg.id))
            }
            RegClass::Vec if reg.width == 128 => Some(XMM0 + u32::from(reg.id)),
            _ => None,
        }
    }

    /// Turns a stack offset into a piece of the frame.
    fn on_stack(&self, mut disp: i64, mut scope: u32) -> Option<(u32, i64)> {
        while scope != TOP {
            let at = self.scopes[scope as usize];
            if disp < at.size {
                return (disp >= 0).then_some((at.object, disp));
            }
            disp -= at.size;
            scope = at.parent;
        }
        None
    }

    fn in_frame(&self, disp: i64) -> Option<(u32, i64)> {
        if disp >= 16 {
            return Some((self.incoming, disp));
        }
        let at = self.locals.partition_point(|&(start, _, _)| start <= disp);
        let &(start, end, object) = self.locals.get(at.checked_sub(1)?)?;
        (disp < end).then_some((object, disp - start))
    }

    fn mem(&mut self, addr: &MemAddr, scope: u32) -> Option<Mem> {
        let index = match &addr.index {
            Some(reg) => self.reg(reg)?,
            None => NO_VAL,
        };
        let (base, disp) = match (&addr.base, &addr.symbol) {
            (None, Some(symbol)) if addr.rip_relative => (
                Base::Symbol(self.symbol(&symbol.name)),
                addr.disp + symbol.addend,
            ),
            (Some(base), None) if base.class == RegClass::Gpr && base.id == RBP => {
                let (object, disp) = self.in_frame(addr.disp)?;
                (Base::Object(object), disp)
            }
            (Some(base), None) if base.class == RegClass::Gpr && base.id == RSP => {
                let (object, disp) = self.on_stack(addr.disp, scope)?;
                (Base::Object(object), disp)
            }
            (Some(base), None) => (Base::Val(self.reg(base)?), addr.disp),
            (None, None) if index != NO_VAL => (Base::None, addr.disp),
            _ => return None,
        };
        let scale = if index == NO_VAL { 1 } else { addr.scale };
        Some(Mem {
            base,
            index,
            scale,
            disp,
        })
    }

    /// Reads an operand and its width, if it has one.
    fn arg(&mut self, operand: &Operand, scope: u32) -> Option<(Arg, Option<u16>)> {
        Some(match operand {
            Operand::Reg(reg) => (Arg::Val(self.reg(reg)?), Some(reg.width)),
            Operand::Imm(imm) => (Arg::Imm(*imm), None),
            Operand::Mem(addr) => (Arg::Mem(self.mem(addr, scope)?), addr.size_hint),
            Operand::Symbol(symbol) if symbol.addend == 0 => {
                (Arg::Symbol(self.symbol(&symbol.name)), None)
            }
            _ => return None,
        })
    }

    fn decode(
        &mut self,
        at: usize,
        inst: &Instruction,
        scope: &mut u32,
        out: &mut Vec<Ins>,
    ) -> Decoded<()> {
        let name = inst.mnemonic.as_str();
        if inst.lock || !inst.raw_bytes.is_empty() {
            return refuse(inst);
        }
        if name == "ud2" || name.starts_with('j') {
            return Ok(());
        }
        if self.decode_stack(at, inst, scope, out)? {
            return Ok(());
        }
        let mut args = [Arg::None; 3];
        let mut widths = [None; 3];
        if inst.operands.len() > 3 {
            return refuse(inst);
        }
        for (slot, operand) in inst.operands.iter().enumerate() {
            let Some((arg, width)) = self.arg(operand, *scope) else {
                return refuse(inst);
            };
            args[slot] = arg;
            widths[slot] = width;
        }
        let [first, second, third] = args;
        let reg_width = |slot: usize| match args[slot] {
            Arg::Val(_) => widths[slot],
            _ => None,
        };
        let bits = reg_width(0)
            .or(reg_width(1))
            .or(widths[0])
            .or(widths[1])
            .unwrap_or(64);
        let vector = |arg: Arg| matches!(arg, Arg::Val(val) if val >= XMM0);
        let mut push = |op: Op, bits: u16, def: Val, args: [Arg; 3]| {
            out.push(Ins::new(op, bits, def, args));
            Ok(())
        };
        let alu = |name: &str| {
            Some(match name {
                "add" => Alu::Add,
                "or" => Alu::Or,
                "adc" => Alu::Adc,
                "sbb" => Alu::Sbb,
                "and" => Alu::And,
                "sub" => Alu::Sub,
                "xor" => Alu::Xor,
                _ => return None,
            })
        };
        if let Some(kind) = alu(name) {
            return match first {
                Arg::Val(def) if kind == Alu::Xor && second == first && bits >= 32 => {
                    out.push(Ins {
                        from: 1,
                        ..Ins::new(Op::Mov, 64, def, [Arg::Imm(0), Arg::None, Arg::None])
                    });
                    Ok(())
                }
                Arg::Val(def) if def < XMM0 => push(Op::Alu(kind), bits, def, args),
                Arg::Mem(_) => push(Op::AluMem(kind), bits, NO_VAL, args),
                _ => refuse(inst),
            };
        }
        if let Some(cond) = name.strip_prefix("set").and_then(Cond::parse) {
            return match first {
                Arg::Val(def) => push(Op::Set(cond), 8, def, args),
                _ => refuse(inst),
            };
        }
        if let Some(cond) = name.strip_prefix("cmov").and_then(Cond::parse) {
            return match first {
                Arg::Val(def) => push(Op::Cmov(cond), bits, def, args),
                _ => refuse(inst),
            };
        }
        match (name, first) {
            ("mov", Arg::Mem(_)) => push(Op::Store, bits, NO_VAL, args),
            ("mov", Arg::Val(def)) if vector(second) || def >= XMM0 => refuse(inst),
            ("mov", Arg::Val(def)) => match (bits, second) {
                (32, Arg::Imm(imm)) => push(
                    Op::Mov,
                    64,
                    def,
                    [Arg::Imm(imm as u32 as i64), Arg::None, Arg::None],
                ),
                (32 | 64, _) => push(Op::Mov, bits, def, [second, Arg::None, Arg::None]),
                _ => push(Op::Insert, bits, def, args),
            },
            ("movzx" | "movsx" | "movsxd", Arg::Val(def)) => {
                let op = if name == "movzx" { Op::Zext } else { Op::Sext };
                let from = widths[1].unwrap_or(if name == "movsxd" { 32 } else { 0 });
                if !matches!(from, 8 | 16 | 32) || bits < 32 {
                    return refuse(inst);
                }
                out.push(Ins {
                    from,
                    ..Ins::new(op, bits, def, [second, Arg::None, Arg::None])
                });
                Ok(())
            }
            ("lea", Arg::Val(def)) if bits == 64 => {
                push(Op::Lea, 64, def, [second, Arg::None, Arg::None])
            }
            ("not", Arg::Val(def)) => push(Op::Not, bits, def, args),
            ("neg", Arg::Val(def)) => push(Op::Neg, bits, def, args),
            ("shl" | "shr" | "sar" | "rol" | "ror", Arg::Val(def)) => {
                let count = match second {
                    Arg::Imm(_) | Arg::Val(1) => second,
                    _ => return refuse(inst),
                };
                let kind = ["shl", "shr", "sar", "rol", "ror"]
                    .into_iter()
                    .find(|kind| *kind == name)
                    .unwrap_or("shl");
                push(Op::Shift(kind), bits, def, [first, count, Arg::None])
            }
            ("imul", Arg::Val(def)) if second != Arg::None => {
                if bits < 32 && third != Arg::None || bits < 16 {
                    return refuse(inst);
                }
                let args = if third == Arg::None {
                    args
                } else {
                    [second, third, Arg::None]
                };
                push(Op::Mul, bits, def, args)
            }
            ("btr" | "btc" | "bts", Arg::Val(def)) => {
                let kind = ["btr", "btc", "bts"]
                    .into_iter()
                    .find(|kind| *kind == name)
                    .unwrap_or("btr");
                push(Op::Bit(kind), bits, def, args)
            }
            ("cmp", _) => push(Op::Cmp, bits, NO_VAL, args),
            ("test", _) => push(Op::Test, bits, NO_VAL, args),
            ("xchg", Arg::Val(one)) => {
                let Arg::Val(two) = second else {
                    return refuse(inst);
                };
                if bits != 64 {
                    return refuse(inst);
                }
                out.push(Ins::copy(SPARE, one));
                out.push(Ins::copy(one, two));
                out.push(Ins::copy(two, SPARE));
                Ok(())
            }
            ("cqo" | "cdq" | "cwd" | "cbw" | "mul" | "imul" | "div" | "idiv", _) => {
                self.decode_wide(name, first, widths[0], inst, out)
            }
            ("call", _) => self.decode_call(at, first, inst, *scope, out),
            _ => self.decode_vector(name, args, widths, inst, out),
        }
    }

    /// Reads what moves the stack pointer; tells whether it did.
    fn decode_stack(
        &mut self,
        at: usize,
        inst: &Instruction,
        scope: &mut u32,
        out: &mut Vec<Ins>,
    ) -> Decoded<bool> {
        let is_stack = |operand: &Operand| matches!(operand, Operand::Reg(reg) if reg.class == RegClass::Gpr && reg.id == RSP);
        match (inst.mnemonic.as_str(), inst.operands.as_slice()) {
            ("sub", [stack, Operand::Imm(size)]) if is_stack(stack) => {
                *scope = self.enter(at, *size, *scope);
            }
            ("add", [stack, Operand::Imm(size)]) if is_stack(stack) => {
                let mut left = *size;
                while left > 0 && *scope != TOP {
                    let top = self.scopes[*scope as usize];
                    left -= top.size;
                    *scope = top.parent;
                }
                if left != 0 {
                    return Err("uneven stack release".into());
                }
            }
            ("push", [Operand::Reg(reg)]) => {
                let Some(val) = self.reg(reg) else {
                    return refuse(inst);
                };
                *scope = self.enter(at, 8, *scope);
                let to = self.top(*scope);
                out.push(Ins::new(
                    Op::Store,
                    64,
                    NO_VAL,
                    [to, Arg::Val(val), Arg::None],
                ));
            }
            ("pop", [Operand::Reg(reg)]) => {
                let Some(val) = self.reg(reg) else {
                    return refuse(inst);
                };
                let top = self.scopes[*scope as usize];
                if *scope == TOP || top.size != 8 {
                    return Err("uneven stack release".into());
                }
                let from = self.top(*scope);
                out.push(Ins::new(Op::Mov, 64, val, [from, Arg::None, Arg::None]));
                *scope = top.parent;
            }
            ("mov", [Operand::Reg(reg), stack]) if is_stack(stack) => {
                let (Some(val), true) = (self.reg(reg), *scope != TOP) else {
                    return refuse(inst);
                };
                let from = self.top(*scope);
                out.push(Ins::new(Op::Lea, 64, val, [from, Arg::None, Arg::None]));
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn top(&self, scope: u32) -> Arg {
        Arg::Mem(Mem {
            base: Base::Object(self.scopes[scope as usize].object),
            index: NO_VAL,
            scale: 1,
            disp: 0,
        })
    }

    fn enter(&mut self, at: usize, size: i64, parent: u32) -> u32 {
        if let Some(&known) = self.scope_of.get(&at) {
            return known;
        }
        let object = self.object(size as u64);
        self.scopes.push(Scope {
            parent,
            object,
            size,
        });
        let scope = self.scopes.len() as u32 - 1;
        self.scope_of.insert(at, scope);
        scope
    }

    fn decode_wide(
        &mut self,
        name: &str,
        operand: Arg,
        width: Option<u16>,
        inst: &Instruction,
        out: &mut Vec<Ins>,
    ) -> Decoded<()> {
        let (a, d) = (
            (u16::from(RAX), u32::from(RAX)),
            (u16::from(RDX), u32::from(RDX)),
        );
        let bits = width.unwrap_or(64);
        let (name, bits, uses, defs) = match name {
            "cqo" => ("cqo", 64, vec![a], vec![d]),
            "cdq" => ("cdq", 32, vec![a], vec![d]),
            "cwd" => ("cwd", 16, vec![a], vec![d]),
            "cbw" => ("cbw", 16, vec![a], vec![a]),
            "mul" if bits == 8 => ("mul", bits, vec![a], vec![a]),
            "imul" if bits == 8 => ("imul", bits, vec![a], vec![a]),
            "div" if bits == 8 => ("div", bits, vec![a], vec![a]),
            "idiv" if bits == 8 => ("idiv", bits, vec![a], vec![a]),
            "mul" => ("mul", bits, vec![a], vec![a, d]),
            "imul" => ("imul", bits, vec![a], vec![a, d]),
            "div" => ("div", bits, vec![a, d], vec![a, d]),
            "idiv" => ("idiv", bits, vec![a, d], vec![a, d]),
            _ => return refuse(inst),
        };
        if operand != Arg::None && width.is_none() {
            return refuse(inst);
        }
        let mut wide = Ins::new(
            Op::Wide(name),
            bits,
            NO_VAL,
            [operand, Arg::None, Arg::None],
        );
        wide.fixed = Some(Box::new(Fixed {
            uses,
            defs,
            ..Fixed::default()
        }));
        out.push(wide);
        Ok(())
    }

    fn decode_call(
        &mut self,
        at: usize,
        target: Arg,
        inst: &Instruction,
        scope: u32,
        out: &mut Vec<Ins>,
    ) -> Decoded<()> {
        let note = self.frame.notes.get(&at).copied();
        let shape = match target {
            _ if note.is_some() => note.map(|note| note.shape),
            Arg::Symbol(id) => (self.frame.calls)(&self.code.symbols[id as usize]),
            Arg::Val(_) | Arg::Mem(_) => None,
            _ => return refuse(inst),
        };
        let guess = CallShape {
            general: 6,
            vector: 8,
            returns: None,
        };
        let mut uses = passed(shape.unwrap_or(guess));
        let mut defs = returned(shape.and_then(|shape| shape.returns));
        if shape.is_none() {
            uses.push((u16::from(RAX), u32::from(RAX)));
            defs = returned(Some(Class::Gpr));
            defs.extend(returned(Some(Class::Xmm)));
            defs.push((u16::from(RDX), u32::from(RDX)));
            defs.push((XMM0 as u16 + 1, XMM0 + 1));
        }
        // Arguments that found no register lie at the bottom of the stack.
        let on_stack = match (note, shape) {
            (Some(note), _) => note.stack > 0,
            (_, Some(shape)) => shape.general > 6 || shape.vector > 8,
            _ => scope != TOP,
        };
        if on_stack {
            let object = self.scopes[scope as usize].object as usize;
            let mut outer = scope;
            while outer != TOP {
                outer = self.scopes[outer as usize].parent;
                let object = self.scopes[outer as usize].object as usize;
                if outer != TOP && self.code.objects[object].pinned.is_some() {
                    return Err("nested stack arguments".into());
                }
            }
            if scope == TOP {
                return Err("stack arguments without a place".into());
            }
            self.code.objects[object].pinned = Some(0);
        }
        let mut clobbers = CALL_CLOBBERS;
        if let (Arg::Symbol(id), false) = (target, on_stack) {
            let name = &self.code.symbols[id as usize];
            if let Some(body) = self.frame.inlines.get(name).filter(|_| shape.is_some()) {
                clobbers = body.clobbers;
                self.code.inlines.insert(id, body.clone());
            }
        }
        let forgets = match (note, target) {
            (Some(note), _) => note.forgets,
            (_, Arg::Symbol(id)) => {
                shape.is_some() && super::forgets_addresses(&self.code.symbols[id as usize])
            }
            _ => false,
        };
        let mut call = Ins::new(Op::Call, 64, NO_VAL, [target, Arg::None, Arg::None]);
        call.fixed = Some(Box::new(Fixed {
            uses,
            defs,
            clobbers,
            guessed: shape.is_none(),
            forgets,
            place: inst.span,
        }));
        out.push(call);
        Ok(())
    }

    fn decode_vector(
        &mut self,
        name: &str,
        args: [Arg; 3],
        widths: [Option<u16>; 3],
        inst: &Instruction,
        out: &mut Vec<Ins>,
    ) -> Decoded<()> {
        const REPLACING: [(&str, u16); 28] = [
            ("addss", 32),
            ("addsd", 64),
            ("subss", 32),
            ("subsd", 64),
            ("mulss", 32),
            ("mulsd", 64),
            ("divss", 32),
            ("divsd", 64),
            ("minss", 32),
            ("minsd", 64),
            ("maxss", 32),
            ("maxsd", 64),
            ("xorps", 128),
            ("xorpd", 128),
            ("andps", 128),
            ("andpd", 128),
            ("andnps", 128),
            ("andnpd", 128),
            ("orps", 128),
            ("orpd", 128),
            ("addpd", 128),
            ("addps", 128),
            ("subpd", 128),
            ("subps", 128),
            ("mulpd", 128),
            ("mulps", 128),
            ("divpd", 128),
            ("divps", 128),
        ];
        /// Conversions with the widths of their result and operand.
        const CONVERTING: [(&str, u16, u16); 8] = [
            ("sqrtss", 32, 32),
            ("sqrtsd", 64, 64),
            ("cvtss2sd", 64, 32),
            ("cvtsd2ss", 32, 64),
            ("cvtsi2ss", 32, 0),
            ("cvtsi2sd", 64, 0),
            ("cvttss2si", 0, 32),
            ("cvttsd2si", 0, 64),
        ];
        let [first, second, third] = args;
        let is_vector = |arg: Arg| matches!(arg, Arg::Val(val) if val >= XMM0);
        if third != Arg::None {
            return refuse(inst);
        }
        let moved = match name {
            "movss" => 32,
            "movsd" => 64,
            "movaps" | "movapd" | "movups" | "movupd" | "movdqa" | "movdqu" => 128,
            "movd" => 32,
            "movq" => 64,
            _ => 0,
        };
        if moved > 0 {
            match (first, second) {
                (Arg::Mem(_), Arg::Val(_)) => {
                    out.push(Ins::new(Op::Store, moved, NO_VAL, args));
                }
                (Arg::Val(def), Arg::Mem(_)) => {
                    out.push(Ins::new(
                        Op::Mov,
                        moved,
                        def,
                        [second, Arg::None, Arg::None],
                    ));
                }
                (Arg::Val(def), Arg::Val(_)) if is_vector(first) && is_vector(second) => {
                    out.push(Ins::new(Op::Mov, 128, def, [second, Arg::None, Arg::None]));
                }
                (Arg::Val(def), Arg::Val(_)) if matches!(name, "movd" | "movq") => {
                    let name = if moved == 32 { "movd" } else { "movq" };
                    out.push(Ins::new(
                        Op::Convert(name),
                        moved,
                        def,
                        [second, Arg::None, Arg::None],
                    ));
                }
                _ => return refuse(inst),
            }
            return Ok(());
        }
        if let Some(&(name, bits)) = REPLACING.iter().find(|(known, _)| *known == name) {
            let Arg::Val(def) = first else {
                return refuse(inst);
            };
            if first == second && name.starts_with("xor") {
                out.push(Ins::new(Op::FZero, 128, def, [Arg::None; 3]));
            } else {
                out.push(Ins::new(Op::FAlu(name), bits, def, args));
            }
            return Ok(());
        }
        if let Some(&(name, to, from)) = CONVERTING.iter().find(|(known, _, _)| *known == name) {
            let Arg::Val(def) = first else {
                return refuse(inst);
            };
            let to = if to == 0 { widths[0].unwrap_or(64) } else { to };
            let from = match from {
                0 => match widths[1] {
                    Some(width) => width,
                    None => return refuse(inst),
                },
                known => known,
            };
            out.push(Ins {
                from,
                ..Ins::new(Op::Convert(name), to, def, [second, Arg::None, Arg::None])
            });
            return Ok(());
        }
        let compare = match name {
            "ucomiss" => ("ucomiss", 32),
            "ucomisd" => ("ucomisd", 64),
            "comiss" => ("comiss", 32),
            "comisd" => ("comisd", 64),
            _ => return refuse(inst),
        };
        out.push(Ins::new(Op::FCmp(compare.0), compare.1, NO_VAL, args));
        Ok(())
    }
}

fn passed(shape: CallShape) -> Vec<(u16, Val)> {
    let general = ARG_REGS
        .iter()
        .take(shape.general as usize)
        .map(|&reg| u16::from(reg));
    let vector = (0..u16::from(shape.vector.min(8))).map(|at| XMM0 as u16 + at);
    general
        .chain(vector)
        .map(|reg| (reg, u32::from(reg)))
        .collect()
}

fn returned(class: Option<Class>) -> Vec<(u16, Val)> {
    match class {
        Some(Class::Gpr) => vec![(u16::from(RAX), u32::from(RAX))],
        Some(Class::Xmm) => vec![(XMM0 as u16, XMM0)],
        None => Vec::new(),
    }
}
