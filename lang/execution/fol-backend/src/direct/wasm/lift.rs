//! Graphs of what x86-64 functions compute.

use super::encode::{Access, Op, Type};
use super::graph::{
    Action, Block, Callee, End, Graph, Id, Node, Space, Var, FLAGS, PLACES, RAX, RBP, RBX, RCX,
    RDI, RDX, REGISTERS, RSI, RSP, VECTORS,
};
use crate::direct::translate::depth::{frames, Depths};
use crate::direct::translate::flags::{condition, Flags, CF, OF, PF, SF, ZF};
use crate::direct::x86_64::machine::JUMP_TABLE;
use crate::direct::x86_64::places::{packed, place_of};
use asma::ir::{DataItem, Function, FunctionItem, Instruction, MemAddr, Operand, RegClass};
use fol_types::tables::HashMap;
use std::collections::{BTreeMap, BTreeSet};

pub type Lifted<T> = Result<T, String>;

/// Offsets up to this go into a load or a store itself. No address that is right
/// without its offset is as low as this below zero.
const NEAR: i64 = 0xf_ffff;
/// The registers that a function gives back as it found them.
const KEPT: [Var; 6] = [RBX, RBP, 12, 13, 14, 15];

/// Where the symbols of a program are.
#[derive(Default)]
pub struct Names {
    pub data: HashMap<String, u64>,
    pub functions: HashMap<String, usize>,
    /// Where the data that never changes ends, for a processor whose addresses are
    /// known only later.
    pub constants: Option<u64>,
    /// The functions that C calls, by their order.
    pub entries: HashMap<String, i64>,
    /// The addresses of the functions that have one.
    pub addresses: HashMap<usize, u32>,
    /// Those of the runtime.
    pub runtime: fol_types::tables::HashSet<usize>,
    /// Where a program notes the place of its last call into the runtime.
    pub place: Option<u64>,
    /// The module of each function, of which the first is the program.
    pub owners: Vec<usize>,
    /// The place that tells threads apart.
    pub thread: u64,
}

/// What a function does to its caller, as far as its text tells.
#[derive(Debug, Clone, Default)]
pub struct Effects {
    /// The registers that it may leave with other values, by their bits.
    pub changes: u32,
    /// How far above its return address it reads the arguments of its caller.
    pub stacked: i64,
    /// The registers that it puts on the stack, which it may give back.
    pub pushed: u32,
    pub is_pure: bool,
}

/// The registers in which the convention lets a function give something.
const GIVEN: u32 = 1 << RAX | 1 << RDX | 3 << VECTORS;

/// The registers in which some functions of the runtime give more than that.
fn given_besides(name: &str) -> u32 {
    match name {
        "__fol_tab_find" | "__fol_tab_lookup" | "__fol_rt_utf8_next" => 1 << RCX,
        "__fol_rt_slice_len" => 1 << RDI,
        _ => 0,
    }
}

/// What a block starts from, in the numbers of a function's items.
struct Raw {
    items: std::ops::Range<usize>,
    /// The function that the block goes on with in place of its items.
    tail: Option<Operand>,
    end: RawEnd,
}

#[derive(Clone, Copy)]
enum RawEnd {
    Jump(usize),
    Branch(usize, usize),
    /// Notes the number of an entry for a numbered switch and goes to it.
    Enter(usize, usize, usize),
    Switch,
    /// Goes to a way of a numbered table.
    Table(usize),
    Return,
    Stop,
}

pub struct Lifter<'a> {
    pub names: &'a Names,
    pub effects: &'a [Effects],
    /// The effects of a call to an address.
    pub indirect: Effects,
}

/// A function as graphs.
pub struct Lift {
    pub graph: Graph,
    pub blocks: Vec<Block>,
    /// The bytes of its frame, or none when rsp is a register like others.
    pub frame: Option<i64>,
    /// How many variables it has.
    pub vars: usize,
    pub changes: u32,
}

/// How a flag comes about.
#[derive(Clone, Copy, PartialEq)]
enum Flag {
    /// As the block found it.
    Before,
    /// By the difference of two numbers.
    Difference(u16, Id, Id),
    /// By the sum of two numbers, which comes last.
    Sum(u16, Id, Id, Id),
    /// By a result alone.
    Result(u16, Id),
    /// By a comparison of floats.
    Floats(Type, Id, Id),
    Known(Id),
    Unknown,
}

/// Whether a function answers a call to the system, which leaves all registers but
/// rax alone.
pub fn is_system_call(name: &str) -> bool {
    name.starts_with(super::library::SYSTEM_CALL) || name == super::library::NO_CALL
}

fn is_vector(operand: &Operand) -> bool {
    matches!(operand, Operand::Reg(reg) if matches!(reg.class, RegClass::Vec | RegClass::Fp))
}

/// The variable of a register operand.
fn var_of(operand: &Operand) -> Option<Var> {
    match operand {
        Operand::Reg(reg) if reg.class == RegClass::Gpr => Some(Var::from(reg.id)),
        Operand::Reg(reg) if is_vector(operand) && reg.id < 16 => Some(VECTORS + Var::from(reg.id)),
        _ => None,
    }
}

fn width_of(operands: &[Operand]) -> Lifted<u16> {
    let register = operands.iter().find_map(|operand| match operand {
        Operand::Reg(reg) if reg.class == RegClass::Gpr => Some(reg.width),
        _ => None,
    });
    let memory = operands.iter().find_map(|operand| match operand {
        Operand::Mem(mem) => mem.size_hint,
        _ => None,
    });
    register
        .or(memory)
        .ok_or_else(|| "an operand has no size".to_string())
}

/// The registers that an instruction writes.
fn written(inst: &Instruction) -> u32 {
    let bit = |var: Var| 1_u32 << var;
    let first = inst.operands.first().and_then(var_of).map_or(0, bit);
    match inst.mnemonic.as_str() {
        "cmp" | "test" | "push" | "bt" | "jmp" | "nop" | "ucomisd" | "ucomiss" | "comisd"
        | "comiss" | "call" | "ret" | "ud2" | "pause" => 0,
        "xchg" | "xadd" => first | inst.operands.get(1).and_then(var_of).map_or(0, bit),
        "cmpxchg" => first | bit(RAX),
        "mul" | "div" | "idiv" => bit(RAX) | bit(RDX),
        "imul" if inst.operands.len() == 1 => bit(RAX) | bit(RDX),
        "cbw" | "cwde" | "cdqe" => bit(RAX),
        "cwd" | "cdq" | "cqo" => bit(RDX),
        "cpuid" => bit(RAX) | bit(RBX) | bit(RCX) | bit(RDX),
        "xgetbv" => bit(RAX) | bit(RDX),
        word if word.starts_with('j') => 0,
        _ => first,
    }
}

/// The registers that code spelled as bytes writes.
fn written_by_bytes(items: &[FunctionItem]) -> u32 {
    let byte = |at: usize| match items.get(at) {
        Some(FunctionItem::Data(DataItem::U8(byte))) => *byte,
        _ => 0,
    };
    let Some(FunctionItem::Data(item)) = items.first() else {
        return 0;
    };
    match item {
        // The first byte tells the instruction, and all of them stand together.
        DataItem::U8(0xf3) => 1 << RSI | 1 << RDI | 1 << RCX,
        DataItem::U8(0x64) => 1 << (byte(3) >> 3 & 7 | (byte(1) & 4) << 1),
        DataItem::U8(0xc4) => 1 << VECTORS,
        DataItem::Bytes(bytes) if bytes.contains(&0x0f) && bytes.last() >= Some(&0xc0) => {
            0xffff << VECTORS
        }
        _ => 0,
    }
}

/// The frame offset of an operand, from the return address upwards.
fn frame_place(mem: &MemAddr, at: Depths) -> Option<i64> {
    let base = mem.base.as_ref()?;
    let depth = match Var::from(base.id) {
        RSP => at.rsp?,
        RBP => at.rbp?,
        _ => return None,
    };
    Some(mem.disp - depth)
}

fn is_kept(var: Var) -> bool {
    KEPT.contains(&var)
}

/// What a function does by itself: the registers that it changes and how far it reads
/// above its return address. With them come the registers that it gives back as they
/// were.
pub fn effects_of(function: &Function) -> (Effects, u32) {
    let items = &function.items;
    let at = frames(items);
    let mut effects = Effects::default();
    let mut saved = 0_u32;
    for (index, (item, at)) in items.iter().zip(at).enumerate() {
        let inst = match item {
            FunctionItem::Inst(inst) => inst,
            FunctionItem::Data(_) => {
                effects.changes |= written_by_bytes(&items[index..]);
                continue;
            }
            _ => continue,
        };
        effects.changes |= written(inst);
        let word = inst.mnemonic.as_str();
        if word == "push" {
            if let Some(var) = var_of(&inst.operands[0]) {
                effects.pushed |= 1 << var;
            }
            if let Some(var) = var_of(&inst.operands[0]).filter(|&var| is_kept(var)) {
                saved |= 1 << var;
            }
        }
        for operand in &inst.operands {
            let Operand::Mem(mem) = operand else {
                continue;
            };
            let place = at.and_then(|at| frame_place(mem, at));
            if let Some(place) = place.filter(|&place| place >= 8) {
                effects.stacked = effects.stacked.max(place + 8);
            }
        }
    }
    effects.changes &= !(1 << RSP);
    (effects, saved | 1 << RSP)
}

struct Cfg {
    tables: Vec<Vec<usize>>,
    blocks: Vec<Raw>,
}

fn is_jump(inst: &Instruction) -> bool {
    inst.mnemonic.starts_with('j')
}

impl Cfg {
    fn of(items: &[FunctionItem]) -> Lifted<Self> {
        let mut starts = BTreeSet::from([0]);
        let mut targets: BTreeSet<&str> = BTreeSet::new();
        for (index, item) in items.iter().enumerate() {
            let FunctionItem::Inst(inst) = item else {
                continue;
            };
            if is_jump(inst) || matches!(inst.mnemonic.as_str(), "ret" | "ud2") {
                starts.insert(index + 1);
                targets.extend(inst.operands.iter().filter_map(|operand| match operand {
                    Operand::Label(label) => Some(label.as_str()),
                    _ => None,
                }));
            }
        }
        let mut labels: HashMap<&str, usize> = HashMap::default();
        for (index, item) in items.iter().enumerate() {
            if let FunctionItem::Label { name, .. } = item {
                if targets.contains(name.as_str()) {
                    labels.insert(name, index);
                    starts.insert(index);
                }
            }
        }
        starts.remove(&items.len());
        let starts: Vec<usize> = starts.into_iter().collect();
        let number = |item: usize| starts.binary_search(&item).ok();
        let mut blocks: Vec<Raw> = Vec::new();
        let mut tails = Vec::new();
        let mut tables: Vec<Vec<usize>> = Vec::new();
        for (at, &start) in starts.iter().enumerate() {
            let end = starts.get(at + 1).copied().unwrap_or(items.len());
            let next = (end < items.len()).then_some(at + 1);
            let last = items[start..end].iter().rev().find_map(|item| match item {
                FunctionItem::Inst(inst) => Some(inst),
                _ => None,
            });
            let falls = next.map_or(RawEnd::Stop, RawEnd::Jump);
            let find = |label: &str| {
                let place = labels.get(label).and_then(|&item| number(item));
                place.ok_or_else(|| format!("no label {label}"))
            };
            let end_of = match last {
                Some(inst) if inst.mnemonic == "ret" => RawEnd::Return,
                Some(inst) if inst.mnemonic == "ud2" => RawEnd::Stop,
                Some(inst) if inst.mnemonic == "jmp" => match &inst.operands[0] {
                    Operand::Label(label) => RawEnd::Jump(find(label)?),
                    _ => RawEnd::Return,
                },
                Some(inst) if inst.mnemonic == JUMP_TABLE => {
                    let ways = inst.operands[1..].iter().map(|operand| match operand {
                        Operand::Label(label) => find(label),
                        _ => Err("a way without a name".to_string()),
                    });
                    tables.push(ways.collect::<Lifted<_>>()?);
                    RawEnd::Table(tables.len() - 1)
                }
                Some(inst) if is_jump(inst) => {
                    let to = match &inst.operands[0] {
                        Operand::Label(label) => find(label)?,
                        other => {
                            tails.push(other.clone());
                            starts.len() + tails.len() - 1
                        }
                    };
                    next.map_or(RawEnd::Stop, |next| RawEnd::Branch(to, next))
                }
                _ => falls,
            };
            blocks.push(Raw {
                items: start..end,
                tail: None,
                end: end_of,
            });
        }
        for tail in tails {
            blocks.push(Raw {
                items: 0..0,
                tail: Some(tail),
                end: RawEnd::Return,
            });
        }
        Ok(Self { blocks, tables })
    }

    fn successors(&self, block: usize, entries: &[Vec<usize>]) -> Vec<usize> {
        match self.blocks[block].end {
            RawEnd::Jump(to) | RawEnd::Enter(_, _, to) => vec![to],
            RawEnd::Branch(yes, no) => vec![yes, no],
            RawEnd::Table(number) => self.tables[number].clone(),
            RawEnd::Switch => {
                let all = entries.iter().find(|one| one[0] == block);
                all.map_or(Vec::new(), |one| one[1..].to_vec())
            }
            RawEnd::Return | RawEnd::Stop => Vec::new(),
        }
    }

    /// Gives a loop one entry by copying what the other ways into it run through
    /// before they come to that entry. False when that is too much.
    fn copy_ways(&mut self, members: &[usize], entries: &[usize], most: usize) -> bool {
        const LONGEST: usize = 400;
        let ends_well = |&block: &usize| {
            let end = self.blocks[block].end;
            !matches!(end, RawEnd::Switch | RawEnd::Table(_) | RawEnd::Enter(..))
        };
        let length: usize = members
            .iter()
            .map(|&one| self.blocks[one].items.len())
            .sum();
        if length > LONGEST || self.blocks.len() + members.len() > most {
            return false;
        }
        if !members.iter().all(ends_well) {
            return false;
        }
        // The entry that most of the loop goes back to stays, or the first block.
        let ways = |entry: usize| {
            let inside = members.iter().flat_map(|&one| self.successors(one, &[]));
            inside.filter(|&to| to == entry).count()
        };
        let head = match entries.contains(&0) {
            true => Some(0),
            false => entries.iter().copied().max_by_key(|&entry| ways(entry)),
        };
        let Some(head) = head else {
            return false;
        };
        let mut copies: HashMap<usize, usize> = HashMap::default();
        for &member in members.iter().filter(|&&member| member != head) {
            copies.insert(member, self.blocks.len() + copies.len());
        }
        let turned = |end: RawEnd| {
            let to = |block: usize| copies.get(&block).copied().unwrap_or(block);
            match end {
                RawEnd::Jump(one) => RawEnd::Jump(to(one)),
                RawEnd::Branch(yes, no) => RawEnd::Branch(to(yes), to(no)),
                RawEnd::Enter(number, one, next) => RawEnd::Enter(number, one, to(next)),
                other => other,
            }
        };
        let mut added = Vec::new();
        for &member in members.iter().filter(|&&member| member != head) {
            let block = &self.blocks[member];
            added.push(Raw {
                items: block.items.clone(),
                tail: block.tail.clone(),
                end: turned(block.end),
            });
        }
        let is_inside: BTreeSet<usize> = members.iter().copied().collect();
        for (number, block) in self.blocks.iter_mut().enumerate() {
            if !is_inside.contains(&number) {
                block.end = turned(block.end);
                if let RawEnd::Table(number) = block.end {
                    for way in &mut self.tables[number] {
                        *way = copies.get(way).copied().unwrap_or(*way);
                    }
                }
            }
        }
        self.blocks.extend(added);
        true
    }

    /// Gives every loop one entry. Those with more get a block before them, which
    /// goes on to the entry that the way there has noted. Returns these blocks, each
    /// with its entries.
    fn join_entries(&mut self) -> Vec<Vec<usize>> {
        let mut switches: Vec<Vec<usize>> = Vec::new();
        let most = self.blocks.len() * 3 + 16;
        while let Some((members, entries)) = self.wild_loop(&switches) {
            // A switch may lead into the loop too, which copies do not turn.
            if switches.is_empty() && self.copy_ways(&members, &entries, most) {
                continue;
            }
            let switch = self.blocks.len();
            self.blocks.push(Raw {
                items: 0..0,
                tail: None,
                end: RawEnd::Switch,
            });
            for block in 0..switch {
                for (number, &entry) in entries.iter().enumerate() {
                    let through = self.blocks.len();
                    let mut is_used = false;
                    let mut turn = |to: &mut usize| {
                        if *to == entry {
                            *to = through;
                            is_used = true;
                        }
                    };
                    match &mut self.blocks[block].end {
                        RawEnd::Jump(to) | RawEnd::Enter(_, _, to) => turn(to),
                        RawEnd::Table(number) => {
                            self.tables[*number].iter_mut().for_each(&mut turn);
                        }
                        RawEnd::Branch(yes, no) => {
                            turn(yes);
                            turn(no);
                        }
                        _ => {}
                    }
                    for one in switches.iter_mut().filter(|one| one[0] == block) {
                        one[1..].iter_mut().for_each(&mut turn);
                    }
                    if is_used {
                        self.blocks.push(Raw {
                            items: 0..0,
                            tail: None,
                            end: RawEnd::Enter(number, switches.len(), switch),
                        });
                    }
                }
            }
            switches.push([vec![switch], entries].concat());
        }
        switches
    }

    /// A loop with several entries and those entries.
    fn wild_loop(&self, switches: &[Vec<usize>]) -> Option<(Vec<usize>, Vec<usize>)> {
        let count = self.blocks.len();
        let next: Vec<Vec<usize>> = (0..count)
            .map(|block| self.successors(block, switches))
            .collect();
        let reached = super::shape::order(&next, 0);
        let mut is_live = vec![false; count];
        reached.iter().for_each(|&block| is_live[block] = true);
        // Loops are looked for within loops, without their entries.
        let mut pending = vec![reached];
        while let Some(part) = pending.pop() {
            for members in super::shape::components(&next, &part) {
                let is_inside: BTreeSet<usize> = members.iter().copied().collect();
                let mut entries: Vec<usize> = Vec::new();
                for block in 0..count {
                    if is_live[block] && !is_inside.contains(&block) {
                        let into = next[block].iter().filter(|to| is_inside.contains(to));
                        entries.extend(into);
                    }
                }
                if is_inside.contains(&0) {
                    entries.push(0);
                }
                entries.sort_unstable();
                entries.dedup();
                if entries.len() > 1 {
                    return Some((members, entries));
                }
                let rest = members.into_iter().filter(|one| !entries.contains(one));
                pending.push(rest.collect());
            }
        }
        None
    }
}

/// Places of the frame that locals hold: those that hold registers for the caller,
/// and, when no address of the frame goes elsewhere, all that loads and stores
/// always take whole.
struct Places {
    vars: BTreeMap<i64, Var>,
}

impl Places {
    fn of(
        items: &[FunctionItem],
        at: &[Option<Depths>],
        lifter: &Lifter<'_>,
        has_frame: bool,
    ) -> Self {
        let mut vars = BTreeMap::new();
        if !has_frame {
            return Self { vars };
        }
        // Each place with its size, or none when it is used in several ways.
        let mut sizes: BTreeMap<i64, i64> = BTreeMap::new();
        let mut kept = BTreeSet::new();
        let mut is_open = false;
        let mut is_start = true;
        let mut taken: Vec<(i64, i64)> = Vec::new();
        for (item, at) in items.iter().zip(at) {
            let (inst, at) = match (item, at) {
                (FunctionItem::Inst(inst), Some(at)) => (inst, *at),
                (FunctionItem::Label { .. } | FunctionItem::Data(_), _) => {
                    is_start &= matches!(item, FunctionItem::Label { .. });
                    continue;
                }
                _ => continue,
            };
            let word = inst.mnemonic.as_str();
            let mut note = |place: i64, size: i64| {
                sizes
                    .entry(place)
                    .and_modify(|known| *known = (*known).max(size))
                    .or_insert(size);
            };
            let depth = at.rsp.unwrap_or(0);
            match word {
                "push" => {
                    note(-depth - 8, 8);
                    let var = var_of(&inst.operands[0]);
                    if is_start && var.is_some_and(is_kept) {
                        kept.insert(-depth - 8);
                    }
                }
                "pop" => note(-depth, 8),
                "call" => {
                    let effects = match &inst.operands[0] {
                        Operand::Symbol(symbol) => lifter
                            .names
                            .functions
                            .get(&symbol.name)
                            .map(|&index| &lifter.effects[index]),
                        _ => Some(&lifter.indirect),
                    };
                    let stacked = effects.map_or(0, |effects| effects.stacked);
                    if stacked > 0 {
                        taken.push((-depth, -depth + stacked));
                    }
                }
                _ => {}
            }
            is_start &= matches!(word, "push" | "mov" | "sub");
            let is_frame = |operand: &Operand| match var_of(operand) {
                Some(RSP) => true,
                Some(RBP) => at.rbp.is_some(),
                _ => false,
            };
            for (number, operand) in inst.operands.iter().enumerate() {
                let Operand::Mem(mem) = operand else {
                    let moves = matches!(word, "mov" | "add" | "sub" | "push" | "pop")
                        && (number == 0 || inst.operands.first().is_some_and(is_frame));
                    let saves = word == "mov" && var_of(&inst.operands[0]) == Some(RBP);
                    is_open |= is_frame(operand) && !moves && !saves;
                    continue;
                };
                let Some(place) = frame_place(mem, at) else {
                    is_open |= mem.index.as_ref().is_some_and(|index| {
                        is_frame(&Operand::Reg(index.clone())) && index.class == RegClass::Gpr
                    });
                    continue;
                };
                if mem.index.is_some() || (word == "lea" && !is_frame(&inst.operands[0])) {
                    is_open = true;
                    continue;
                }
                if word == "lea" {
                    continue;
                }
                let size = match mem.size_hint {
                    Some(bits) => i64::from(bits) / 8,
                    None => match word {
                        "movsd" | "movq" => 8,
                        "movss" | "movd" => 4,
                        _ => width_of(&inst.operands).map_or(16, |bits| i64::from(bits) / 8),
                    },
                };
                let is_whole = matches!(
                    word,
                    "movdqu" | "movdqa" | "movups" | "movaps" | "movupd" | "movapd"
                );
                note(place, if is_whole { 16 } else { size });
            }
        }
        let mut end = i64::MIN;
        let mut group: Vec<(i64, i64)> = Vec::new();
        let mut groups = Vec::new();
        for (&place, &size) in &sizes {
            if place >= end && !group.is_empty() {
                groups.push(std::mem::take(&mut group));
            }
            group.push((place, size));
            end = end.max(place + size);
        }
        groups.push(group);
        for group in groups {
            let [(place, size)] = group[..] else {
                continue;
            };
            let is_taken = taken
                .iter()
                .any(|&(from, to)| place < to && place + size > from);
            let is_own = place < 0 && size <= 8 && !is_taken;
            if is_own && (!is_open || kept.contains(&place)) {
                let var = PLACES + vars.len() as Var;
                vars.insert(place, var);
            }
        }
        Self { vars }
    }
}

struct Lifting<'a> {
    lifter: &'a Lifter<'a>,
    graph: Graph,
    actions: Vec<Action>,
    state: Vec<Option<Id>>,
    flags: [Flag; 5],
    /// How far the frame reaches below the return address.
    frame: Option<i64>,
    places: Places,
    /// The source place that the block at hand has noted.
    /// The variable of the first switch.
    selectors: usize,
    noted: Option<u32>,
    /// The module of the function.
    owner: usize,
}

fn access_of(width: u16) -> Access {
    Access::Int((width / 8) as u8)
}

fn flag_number(bit: u8) -> usize {
    bit.trailing_zeros() as usize
}

impl Lifter<'_> {
    pub fn lift(&self, function: &Function, owner: usize) -> Lifted<Lift> {
        let items = &function.items;
        let flags = Flags::of(items);
        let mut at = frames(items);
        let mut cfg = Cfg::of(items)?;
        let is_known = at.iter().flatten().all(|at| at.rsp.is_some());
        let deepest = at.iter().flatten().filter_map(|at| at.rsp).max();
        let has_push = items
            .iter()
            .any(|item| matches!(item, FunctionItem::Inst(inst) if inst.mnemonic == "push"));
        let frame = is_known.then(|| deepest.unwrap_or(0) + if has_push { 8 } else { 0 });
        if frame.is_none() && self.names.constants.is_some() {
            return Err(format!("{}: a frame without a fixed size", function.name));
        }
        let places = Places::of(items, &at, self, frame.is_some());

        let switches = cfg.join_entries();
        let selectors = usize::from(PLACES) + places.vars.len();
        let vars = selectors + switches.len();

        let mut lifting = Lifting {
            lifter: self,
            graph: Graph::default(),
            actions: Vec::new(),
            state: vec![None; vars],
            flags: [Flag::Before; 5],
            frame,
            places,
            selectors,
            noted: None,
            owner,
        };
        // Blocks that take the place of an operand of a jump start as it does.
        let mut starts: Vec<Option<Depths>> = Vec::new();
        for raw in &cfg.blocks {
            starts.push(at.get(raw.items.start).copied().flatten());
        }
        at.push(None);
        for block in 0..cfg.blocks.len() {
            if let RawEnd::Branch(yes, _) = cfg.blocks[block].end {
                if cfg.blocks[yes].tail.is_some() {
                    starts[yes] = at[cfg.blocks[block].items.end - 1];
                }
            }
        }
        let mut blocks = Vec::new();
        for (number, raw) in cfg.blocks.iter().enumerate() {
            let is_plain = !matches!(raw.end, RawEnd::Switch | RawEnd::Enter(..));
            let start = starts[number].filter(|_| is_plain);
            let block = lifting
                .block(items, raw, start, &flags, &cfg, &switches, number)
                .map_err(|error| format!("{}: {error}", function.name))?;
            blocks.push(block);
        }

        Ok(Lift {
            graph: lifting.graph,
            blocks,
            frame,
            vars,
            changes: 0,
        })
    }
}

impl Lifting<'_> {
    #[allow(clippy::too_many_arguments)]
    fn block(
        &mut self,
        items: &[FunctionItem],
        raw: &Raw,
        start: Option<Depths>,
        flags: &Flags,
        cfg: &Cfg,
        switches: &[Vec<usize>],
        number: usize,
    ) -> Lifted<Block> {
        let first = self.graph.start_block();
        self.noted = None;
        self.state.iter_mut().for_each(|value| *value = None);
        self.flags = [Flag::Before; 5];
        if let (Some(frame), Some(start)) = (self.frame, start) {
            for (var, depth) in [(RSP, start.rsp), (RBP, start.rbp)] {
                if let Some(depth) = depth {
                    let value = if self.lifter.names.constants.is_some() {
                        self.graph.add(Node::Place(Space::Frame, frame - depth))
                    } else {
                        let base = self.graph.get(RSP);
                        let up = self.graph.int64(frame - depth);
                        self.graph.bin(Op::ADD64, base, up)
                    };
                    self.state[usize::from(var)] = Some(value);
                }
            }
        }
        let mut index = raw.items.start;
        let mut jump = None;
        while index < raw.items.end {
            index += match &items[index] {
                FunctionItem::Inst(inst) => {
                    if is_jump(inst) {
                        jump = Some(inst);
                    } else {
                        let live = flags.live_after[index];
                        self.instruction(inst, live).map_err(|error| {
                            let text = asma::syntax::format_instruction(inst);
                            format!("{text}: {error}")
                        })?;
                    }
                    1
                }
                FunctionItem::Data(_) => self.encoded(&items[index..raw.items.end])?,
                _ => 1,
            };
        }
        if let Some(target) = &raw.tail {
            self.call(target, true)?;
        }
        let end = match raw.end {
            RawEnd::Jump(to) => End::Jump(to),
            RawEnd::Enter(entry, switch, to) => {
                let value = self.graph.int64(entry as i64);
                self.state[self.selectors + switch] = Some(value);
                End::Jump(to)
            }
            RawEnd::Branch(yes, no) => {
                let word = jump.map_or("", |inst| inst.mnemonic.as_str());
                let name = condition(word).ok_or_else(|| format!("condition {word}"))?;
                let test = self.test(name)?;
                match self.graph.constant(test) {
                    Some(0) => End::Jump(no),
                    Some(_) => End::Jump(yes),
                    None if yes == no => End::Jump(yes),
                    None => End::Branch(test, yes, no),
                }
            }
            RawEnd::Table(_) => {
                let register = jump.map(|inst| self.general(&inst.operands[0]));
                let value = self.var(register.ok_or("a table without a number")??);
                End::Switch(value, cfg.successors(number, switches))
            }
            RawEnd::Switch => {
                let one = switches.iter().position(|one| one[0] == number);
                let selector = self.selectors + one.unwrap_or(0);
                let selector = self.graph.get(selector as Var);
                End::Switch(selector, cfg.successors(number, switches))
            }
            RawEnd::Return => {
                if let Some(inst) = jump {
                    self.call(&inst.operands[0], true)?;
                }
                End::Return
            }
            RawEnd::Stop => End::Stop,
        };
        // The flags that a later block reads.
        let live = match raw.items.end.checked_sub(1) {
            Some(last) if last >= raw.items.start => flags.live_after[last],
            _ => 0,
        };
        for bit in [CF, ZF, SF, OF, PF] {
            let at = flag_number(bit);
            if live & bit != 0 && !matches!(self.flags[at], Flag::Before | Flag::Unknown) {
                let value = self.flag(bit)?;
                self.state[usize::from(FLAGS) + at] = Some(value);
            }
        }
        let is_framed = self.frame.is_some();
        let state = self.state.iter().enumerate().filter_map(|(var, value)| {
            let value = (*value)?;
            let var = var as Var;
            let is_same = self.graph.node(value) == Node::Get(var);
            let is_fixed = is_framed && var == RSP;
            (!is_same && !is_fixed).then_some((var, value))
        });
        let state = state.collect();
        Ok(Block {
            nodes: first..self.graph.nodes.len() as Id,
            actions: std::mem::take(&mut self.actions),
            state,
            end,
        })
    }

    fn var(&mut self, var: Var) -> Id {
        match self.state[usize::from(var)] {
            Some(value) => value,
            None => self.graph.get(var),
        }
    }

    fn set(&mut self, var: Var, value: Id) {
        self.state[usize::from(var)] = Some(value);
    }

    fn general(&self, operand: &Operand) -> Lifted<Var> {
        match operand {
            Operand::Reg(reg) if reg.class == RegClass::Gpr && !reg.high_byte => {
                Ok(Var::from(reg.id))
            }
            _ => Err("not a general register".to_string()),
        }
    }

    fn vector_var(&self, operand: &Operand) -> Lifted<Var> {
        var_of(operand)
            .filter(|&var| var >= VECTORS)
            .ok_or_else(|| "not a vector register".to_string())
    }

    /// The address of an operand with all of its parts.
    fn address(&mut self, mem: &MemAddr) -> Lifted<Id> {
        let mut sum = match &mem.symbol {
            Some(symbol) => {
                let at = self.symbol(&symbol.name)?;
                let addend = self.graph.int64(symbol.addend);
                self.graph.bin(Op::ADD64, at, addend)
            }
            None => self.graph.int64(0),
        };
        if let Some(base) = mem.base.as_ref().filter(|_| !mem.rip_relative) {
            let base = self.var(Var::from(base.id));
            sum = self.graph.bin(Op::ADD64, base, sum);
        }
        if let Some(index) = &mem.index {
            let index = self.var(Var::from(index.id));
            let by = i64::from(mem.scale.max(1).trailing_zeros());
            let by = self.graph.int64(by);
            let index = self.graph.bin(Op::SHL64, index, by);
            sum = self.graph.bin(Op::ADD64, index, sum);
        }
        let disp = self.graph.int64(mem.disp);
        let sum = self.graph.bin(Op::ADD64, sum, disp);
        Ok(self.outer(sum))
    }

    fn symbol(&mut self, name: &str) -> Lifted<Id> {
        let names = self.lifter.names;
        if let Some(&number) = names.entries.get(name) {
            return Ok(self.graph.add(Node::Place(Space::Code, number)));
        }
        if let Some(&at) = names.data.get(name) {
            let at = at as i64;
            let place = match names.constants.map(|end| end as i64) {
                None => return Ok(self.graph.int64(at)),
                Some(end) if at < end => Node::Place(Space::Constants, at),
                Some(end) => Node::Place(Space::Data, at - end),
            };
            return Ok(self.graph.add(place));
        }
        let function = names.functions.get(name);
        let address = function.and_then(|index| names.addresses.get(index));
        let address = address.ok_or_else(|| format!("symbol {name} is unknown"))?;
        Ok(self.graph.int64(i64::from(*address)))
    }

    /// The same address, from the caller's frame if it is above that of the function.
    fn outer(&mut self, address: Id) -> Id {
        match (self.graph.node(address), self.frame) {
            (Node::Place(Space::Frame, at), Some(frame)) if at >= frame => {
                let base = self.graph.get(RSP);
                let up = self.graph.int64(at - frame);
                self.graph.bin(Op::ADD64, base, up)
            }
            _ => address,
        }
    }

    /// The place of a memory operand: a variable, or an address with an offset.
    fn place(&mut self, mem: &MemAddr) -> Lifted<Result<Var, (Id, u64)>> {
        let address = self.address(mem)?;
        Ok(self.split(address))
    }

    fn split(&mut self, address: Id) -> Result<Var, (Id, u64)> {
        if let Some(var) = self.frame_var(address) {
            return Ok(var);
        }
        match self.graph.node(address) {
            Node::Int64(at) if at >= 0 => {
                let zero = self.graph.int64(0);
                Err((zero, at as u64))
            }
            Node::Bin(Op::ADD64, base, by) => match self.graph.constant(by) {
                Some(by @ 0..=NEAR) => Err((base, by as u64)),
                _ => Err((address, 0)),
            },
            _ => Err((address, 0)),
        }
    }

    /// The variable that stands for the frame's place at an address.
    fn frame_var(&self, address: Id) -> Option<Var> {
        let frame = self.frame?;
        let up = match self.graph.node(address) {
            Node::Place(Space::Frame, up) => up,
            Node::Get(RSP) if self.lifter.names.constants.is_none() => 0,
            Node::Bin(Op::ADD64, base, by)
                if self.graph.node(base) == Node::Get(RSP)
                    && self.lifter.names.constants.is_none() =>
            {
                self.graph.constant(by)?
            }
            _ => return None,
        };
        self.places.vars.get(&(up - frame)).copied()
    }

    fn load(&mut self, access: Access, base: Id, offset: u64) -> Id {
        let result = Node::Loaded(self.actions.len() as u32, access);
        let result = self.graph.add(result);
        self.actions.push(Action::Load {
            access,
            base,
            offset,
            result,
        });
        result
    }

    fn store(&mut self, access: Access, base: Id, offset: u64, value: Id) {
        self.actions.push(Action::Store {
            access,
            base,
            offset,
            value,
        });
    }

    /// The low part of a variable as a number of 32 bits, or the whole of it.
    fn part(&mut self, value: Id, width: u16) -> Id {
        if width == 64 {
            value
        } else {
            self.graph.wrap(value)
        }
    }

    /// An operand, whose bits above its width do not count.
    fn read(&mut self, operand: &Operand, width: u16) -> Lifted<Id> {
        match operand {
            Operand::Imm(value) if width == 64 => Ok(self.graph.int64(*value)),
            Operand::Imm(value) => Ok(self.graph.int32(*value as i32)),
            Operand::Mem(mem) => {
                let value = match self.place(mem)? {
                    Ok(var) => self.var(var),
                    Err((base, offset)) => self.load(access_of(width), base, offset),
                };
                Ok(self.part(value, width))
            }
            Operand::Reg(reg) if reg.high_byte => {
                // The register four before it holds it above its lowest byte.
                let whole = self.var(Var::from(reg.id & 3));
                let low = self.graph.wrap(whole);
                let by = self.graph.int32(8);
                Ok(self.graph.bin(Op::SHR_U32, low, by))
            }
            other => {
                let var = self.general(other)?;
                let value = self.var(var);
                Ok(self.part(value, width))
            }
        }
    }

    /// Puts a part of 8 or 16 bits into the form that comparisons need.
    fn plain(&mut self, value: Id, width: u16, signed: bool) -> Id {
        match (width, signed) {
            (8, true) => self.graph.un(Op::EXTEND8_32, value),
            (16, true) => self.graph.un(Op::EXTEND16_32, value),
            (8 | 16, false) => {
                let mask = self.graph.int32((1 << width) - 1);
                self.graph.bin(Op::AND32, value, mask)
            }
            _ => value,
        }
    }

    fn write_var(&mut self, var: Var, width: u16, value: Id) {
        let value = match width {
            64 => value,
            32 => self.graph.un(Op::EXTEND_U, value),
            _ => {
                let before = self.var(var);
                self.graph.insert((width / 8) as u8, before, value)
            }
        };
        self.set(var, value);
    }

    fn write(&mut self, operand: &Operand, width: u16, value: Id) -> Lifted<()> {
        match operand {
            Operand::Mem(mem) => {
                match self.place(mem)? {
                    Ok(var) if width == 32 => {
                        // A store leaves alone what is above it, which nothing reads.
                        let value = self.graph.un(Op::EXTEND_U, value);
                        self.set(var, value);
                    }
                    Ok(var) => self.write_var(var, width, value),
                    Err((base, offset)) => self.store(access_of(width), base, offset, value),
                }
                Ok(())
            }
            other => {
                let var = self.general(other)?;
                self.write_var(var, width, value);
                Ok(())
            }
        }
    }

    fn pick(width: u16, narrow: Op, wide: Op) -> Op {
        if width == 64 {
            wide
        } else {
            narrow
        }
    }

    fn number(&mut self, width: u16, value: i64) -> Id {
        if width == 64 {
            self.graph.int64(value)
        } else {
            self.graph.int32(value as i32)
        }
    }

    fn sign(&mut self, value: Id, width: u16) -> Id {
        let value = self.plain(value, width, true);
        let zero = self.number(width, 0);
        let op = Self::pick(width, Op::LT_S32, Op::LT_S64);
        self.graph.bin(op, value, zero)
    }

    fn is_zero(&mut self, value: Id, width: u16) -> Id {
        let value = self.plain(value, width, false);
        let op = Self::pick(width, Op::EQZ32, Op::EQZ64);
        self.graph.un(op, value)
    }

    fn not(&mut self, value: Id) -> Id {
        self.graph.un(Op::EQZ32, value)
    }

    fn set_flags(&mut self, which: u8, flag: Flag) {
        for bit in [CF, ZF, SF, OF, PF] {
            if which & bit != 0 {
                self.flags[flag_number(bit)] = flag;
            }
        }
    }

    /// Whether one flag is set.
    fn flag(&mut self, bit: u8) -> Lifted<Id> {
        let at = flag_number(bit);
        Ok(match self.flags[at] {
            Flag::Before => self.graph.get(FLAGS + at as Var),
            Flag::Known(value) => value,
            Flag::Unknown => return Err("a flag is not known".to_string()),
            Flag::Difference(width, a, b) => match bit {
                CF => self.compare(width, a, b, false, Op::LT_U32, Op::LT_U64),
                ZF => self.compare(width, a, b, false, Op::EQ32, Op::EQ64),
                SF => {
                    let op = Self::pick(width, Op::SUB32, Op::SUB64);
                    let result = self.graph.bin(op, a, b);
                    self.sign(result, width)
                }
                OF => {
                    // The signs of the operands differ, and that of the result is
                    // not the first one's.
                    let sub = Self::pick(width, Op::SUB32, Op::SUB64);
                    let xor = Self::pick(width, Op::XOR32, Op::XOR64);
                    let and = Self::pick(width, Op::AND32, Op::AND64);
                    let result = self.graph.bin(sub, a, b);
                    let one = self.graph.bin(xor, a, b);
                    let two = self.graph.bin(xor, a, result);
                    let both = self.graph.bin(and, one, two);
                    self.sign(both, width)
                }
                _ => return Err("the parity of a number".to_string()),
            },
            Flag::Sum(width, a, b, result) => match bit {
                CF => self.compare(width, result, a, false, Op::LT_U32, Op::LT_U64),
                ZF => self.is_zero(result, width),
                SF => self.sign(result, width),
                OF => {
                    let xor = Self::pick(width, Op::XOR32, Op::XOR64);
                    let and = Self::pick(width, Op::AND32, Op::AND64);
                    let one = self.graph.bin(xor, a, result);
                    let two = self.graph.bin(xor, b, result);
                    let both = self.graph.bin(and, one, two);
                    self.sign(both, width)
                }
                _ => return Err("the parity of a number".to_string()),
            },
            Flag::Result(width, result) => match bit {
                CF | OF => self.graph.int32(0),
                ZF => self.is_zero(result, width),
                SF => self.sign(result, width),
                _ => return Err("the parity of a number".to_string()),
            },
            Flag::Floats(ty, a, b) => {
                let wide = ty == Type::F64;
                let (less, more, same) = match wide {
                    true => (Op::F64_GE, Op::F64_GT, Op::F64_NE),
                    false => (Op::F32_GE, Op::F32_GT, Op::F32_NE),
                };
                match bit {
                    CF => {
                        let test = self.graph.bin(less, a, b);
                        self.not(test)
                    }
                    ZF => {
                        let (one, two) = (self.graph.bin(more, a, b), self.graph.bin(more, b, a));
                        let either = self.graph.bin(Op::OR32, one, two);
                        self.not(either)
                    }
                    PF => {
                        let (one, two) = (self.graph.bin(same, a, a), self.graph.bin(same, b, b));
                        self.graph.bin(Op::OR32, one, two)
                    }
                    _ => self.graph.int32(0),
                }
            }
        })
    }

    fn compare(&mut self, width: u16, a: Id, b: Id, signed: bool, narrow: Op, wide: Op) -> Id {
        let (a, b) = (self.plain(a, width, signed), self.plain(b, width, signed));
        self.graph.bin(Self::pick(width, narrow, wide), a, b)
    }

    /// Whether a condition holds.
    fn test(&mut self, name: &str) -> Lifted<Id> {
        let opposite = match name {
            "ne" => Some("e"),
            "ae" => Some("b"),
            "a" => Some("be"),
            "ns" => Some("s"),
            "no" => Some("o"),
            "np" => Some("p"),
            "ge" => Some("l"),
            "g" => Some("le"),
            _ => None,
        };
        if let Some(other) = opposite {
            let value = self.test(other)?;
            return Ok(self.not(value));
        }
        let all = |this: &Self, bits: &[u8]| {
            let first = this.flags[flag_number(bits[0])];
            let same = bits
                .iter()
                .all(|&bit| this.flags[flag_number(bit)] == first);
            same.then_some(first)
        };
        match name {
            "o" => self.flag(OF),
            "b" => self.flag(CF),
            "e" => self.flag(ZF),
            "s" => self.flag(SF),
            "p" => self.flag(PF),
            "be" => match all(self, &[CF, ZF]) {
                Some(Flag::Difference(width, a, b)) => {
                    Ok(self.compare(width, a, b, false, Op::LE_U32, Op::LE_U64))
                }
                Some(Flag::Floats(ty, a, b)) => {
                    let op = if ty == Type::F64 {
                        Op::F64_GT
                    } else {
                        Op::F32_GT
                    };
                    let more = self.graph.bin(op, a, b);
                    Ok(self.not(more))
                }
                _ => {
                    let (one, two) = (self.flag(CF)?, self.flag(ZF)?);
                    Ok(self.graph.bin(Op::OR32, one, two))
                }
            },
            "l" => match all(self, &[SF, OF]) {
                Some(Flag::Difference(width, a, b)) => {
                    Ok(self.compare(width, a, b, true, Op::LT_S32, Op::LT_S64))
                }
                _ => {
                    let (one, two) = (self.flag(SF)?, self.flag(OF)?);
                    Ok(self.graph.bin(Op::XOR32, one, two))
                }
            },
            "le" => match all(self, &[SF, OF, ZF]) {
                Some(Flag::Difference(width, a, b)) => {
                    Ok(self.compare(width, a, b, true, Op::LE_S32, Op::LE_S64))
                }
                Some(Flag::Result(width, value)) => {
                    let value = self.plain(value, width, true);
                    let zero = self.number(width, 0);
                    let op = Self::pick(width, Op::LE_S32, Op::LE_S64);
                    Ok(self.graph.bin(op, value, zero))
                }
                _ => {
                    let less = self.test("l")?;
                    let zero = self.flag(ZF)?;
                    Ok(self.graph.bin(Op::OR32, less, zero))
                }
            },
            other => Err(format!("condition {other}")),
        }
    }

    /// Notes the source place of a call into the runtime, which tells of faults.
    fn note_place(&mut self, inst: &Instruction) {
        let names = self.lifter.names;
        let is_runtime = match &inst.operands[0] {
            Operand::Symbol(symbol) => {
                let index = names.functions.get(&symbol.name);
                index.is_some_and(|index| names.runtime.contains(index))
            }
            _ => false,
        };
        if !is_runtime {
            self.noted = None;
            return;
        }
        let place = place_of(inst).map_or(0, |span| packed(span.line, span.offset));
        let Some(at) = names
            .place
            .filter(|_| place != 0 && self.noted != Some(place))
        else {
            return;
        };
        let zero = self.graph.int64(0);
        let value = self.graph.int32(place as i32);
        self.store(Access::Int(4), zero, at, value);
        self.noted = Some(place);
    }

    /// Calls a function, or what an operand holds the address of. The last call of
    /// a function finds the return address in its place.
    fn call(&mut self, operand: &Operand, is_last: bool) -> Lifted<()> {
        let (callee, effects) = match operand {
            Operand::Symbol(symbol) => {
                let index = self.lifter.names.functions.get(&symbol.name);
                let index = *index.ok_or_else(|| format!("no function {}", symbol.name))?;
                (Callee::Function(index), &self.lifter.effects[index])
            }
            other => (
                Callee::Address(self.read(other, 64)?),
                &self.lifter.indirect,
            ),
        };
        let (changes, pushed, is_pure) = (effects.changes, effects.pushed, effects.is_pure);
        let mut state: Vec<Id> = (0..REGISTERS as Var).map(|var| self.var(var)).collect();
        let down = self.graph.int64(if is_last { 0 } else { -8 });
        let rsp = usize::from(RSP);
        let top = self.graph.bin(Op::ADD64, state[rsp], down);
        state[rsp] = self.outer(top);
        let number = self.actions.len() as u32;
        self.actions.push(Action::Call {
            callee,
            state,
            is_pure,
        });
        let is_system = matches!(operand, Operand::Symbol(symbol) if is_system_call(&symbol.name));
        let changes = if is_system { 1 << RAX } else { changes };
        // Functions of one module may agree on more than the convention says.
        let owners = &self.lifter.names.owners;
        let is_strict = match operand {
            Operand::Symbol(symbol) => {
                let index = self.lifter.names.functions.get(&symbol.name);
                let owner = index.and_then(|&index| owners.get(index));
                owner.is_none_or(|&owner| owner == 0 || owner != self.owner)
            }
            _ => true,
        };
        // The registers of the caller stay as they are, and most others are lost.
        let kept: u32 = KEPT.iter().map(|var| 1 << var).sum();
        let changes = if is_strict { changes & !kept } else { changes };
        let extra = match operand {
            Operand::Symbol(symbol) => given_besides(&symbol.name),
            _ => 0,
        };
        let undefined = match is_strict {
            true => changes & !(GIVEN | extra | pushed),
            false => 0,
        };
        for var in (0..REGISTERS as Var).filter(|var| changes >> var & 1 != 0) {
            let value = self.graph.add(match undefined >> var & 1 {
                0 => Node::Result(number, var),
                _ => Node::Undefined(number, var),
            });
            self.set(var, value);
        }
        self.flags = [Flag::Unknown; 5];
        Ok(())
    }

    /// Calls a function that takes numbers and returns one, and changes nothing.
    fn helper(&mut self, name: &str, args: &[(Var, Id)]) -> Lifted<Id> {
        let index = self.lifter.names.functions.get(name);
        let index = *index.ok_or_else(|| format!("no function {name}"))?;
        let mut state: Vec<Id> = (0..REGISTERS as Var).map(|var| self.var(var)).collect();
        for &(var, value) in args {
            state[usize::from(var)] = value;
        }
        let down = self.graph.int64(-8);
        let rsp = usize::from(RSP);
        state[rsp] = self.graph.bin(Op::ADD64, state[rsp], down);
        let number = self.actions.len() as u32;
        self.actions.push(Action::Call {
            callee: Callee::Function(index),
            state,
            is_pure: true,
        });
        Ok(self.graph.add(Node::Result(number, RAX)))
    }

    /// Instructions the source spells as bytes. Returns the items they span.
    fn encoded(&mut self, items: &[FunctionItem]) -> Lifted<usize> {
        let mut bytes = Vec::new();
        let mut count = 0;
        for item in items {
            match item {
                FunctionItem::Data(DataItem::U8(byte)) => bytes.push(*byte),
                FunctionItem::Data(DataItem::Bytes(more)) => bytes.extend(more),
                _ => break,
            }
            count += 1;
        }
        if count == 0 {
            return Err("data between instructions".to_string());
        }
        let mut rest = bytes.as_slice();
        while !rest.is_empty() {
            rest = match rest {
                // mov r64, fs:[0]
                [0x64, rex @ (0x48 | 0x4c), 0x8b, modrm, 0x25, 0, 0, 0, 0, rest @ ..] => {
                    let id = ((modrm >> 3) & 7) | if *rex == 0x4c { 8 } else { 0 };
                    let zero = self.graph.int64(0);
                    let thread = self.load(Access::Int(8), zero, self.lifter.names.thread);
                    self.set(Var::from(id), thread);
                    rest
                }
                [0xf3, 0xa4, rest @ ..] => {
                    self.repeated(1, true)?;
                    rest
                }
                [0xf3, 0xaa, rest @ ..] => {
                    self.repeated(1, false)?;
                    rest
                }
                [0xf3, 0xab, rest @ ..] => {
                    self.repeated(4, false)?;
                    rest
                }
                // Packed numbers of 64 bits, for which the assembler has no names
                [0x66, 0x0f, op @ (0x51 | 0x58 | 0x5c | 0x5e), form, rest @ ..] => {
                    self.packed(*op, 0, *form)?;
                    rest
                }
                [0x66, rex @ 0x40..=0x4f, 0x0f, op @ (0x51 | 0x58 | 0x5c | 0x5e), form, rest @ ..] =>
                {
                    self.packed(*op, *rex, *form)?;
                    rest
                }
                // Padding that does nothing
                [0x66 | 0x2e | 0x90, rest @ ..] => rest,
                [0x0f, 0x1f, form, rest @ ..] => {
                    let size = match form {
                        0x80 => 4,
                        0x84 => 5,
                        0x40 => 1,
                        0x44 => 2,
                        _ => 0,
                    };
                    rest.get(size..).unwrap_or_default()
                }
                // vfmadd213sd xmm0, xmm1, xmm2
                [0xc4, 0xe2, 0xf1, 0xa9, 0xc2, rest @ ..] => {
                    let [a, b, c] = [0, 1, 2].map(|var| self.var(VECTORS + var));
                    let [x, y, z] = [a, b, c].map(|one| self.graph.lowest(Type::F64, one));
                    let product = self.graph.bin(Op::F64_MUL, x, y);
                    let sum = self.graph.bin(Op::F64_ADD, product, z);
                    let sum = self.graph.replace(a, sum);
                    self.set(VECTORS, sum);
                    rest
                }
                _ => return Err(format!("encoded instruction {rest:02x?}")),
            };
        }
        Ok(count)
    }

    /// An operation on both halves of two registers, which its last byte names.
    fn packed(&mut self, op: u8, rex: u8, form: u8) -> Lifted<()> {
        if form < 0xc0 {
            return Err("a packed operation on memory".to_string());
        }
        let to = VECTORS + Var::from(form >> 3 & 7 | (rex & 4) << 1);
        let from = VECTORS + Var::from(form & 7 | (rex & 1) << 3);
        let (a, b) = (self.var(to), self.var(from));
        let value = match op {
            0x51 => self.graph.un(Op::F64X2_SQRT, b),
            0x58 => self.graph.bin(Op::F64X2_ADD, a, b),
            0x5c => self.graph.bin(Op::F64X2_SUB, a, b),
            _ => self.graph.bin(Op::F64X2_DIV, a, b),
        };
        self.set(to, value);
        Ok(())
    }

    /// A string instruction that copies or stores rcx elements upwards.
    fn repeated(&mut self, size: i64, copies: bool) -> Lifted<()> {
        let (from, to, count) = (self.var(RSI), self.var(RDI), self.var(RCX));
        let by = self.graph.int64(i64::from(size.trailing_zeros()));
        let length = self.graph.bin(Op::SHL64, count, by);
        if copies {
            self.actions.push(Action::Copy(to, from, length));
            let end = self.graph.bin(Op::ADD64, from, length);
            self.set(RSI, end);
        } else {
            let value = self.var(RAX);
            let value = self.graph.wrap(value);
            if size == 1 {
                self.actions.push(Action::Fill(to, value, length));
            } else {
                self.helper("__fol_wasm_fill", &[(RDI, to), (RCX, count)])?;
                if let Some(Action::Call { is_pure, .. }) = self.actions.last_mut() {
                    *is_pure = false;
                }
            }
        }
        let end = self.graph.bin(Op::ADD64, to, length);
        self.set(RDI, end);
        let zero = self.graph.int64(0);
        self.set(RCX, zero);
        Ok(())
    }

    fn instruction(&mut self, inst: &Instruction, live: u8) -> Lifted<()> {
        let ops = &inst.operands;
        let word = inst.mnemonic.as_str();
        if ops.iter().any(is_vector) {
            return self.vector(inst);
        }
        if let Some(name) = condition(word) {
            let test = self.test(name)?;
            if word.starts_with("set") {
                return self.write(&ops[0], 8, test);
            }
            let width = width_of(ops)?;
            let new = self.read(&ops[1], width)?;
            let old = self.read(&ops[0], width)?;
            let value = self.graph.select(test, new, old);
            return self.write(&ops[0], width, value);
        }
        match word {
            "nop" | "pause" | "ret" | "ud2" => {}
            "mov" | "movabs" => {
                let width = width_of(ops)?;
                let value = self.read(&ops[1], width)?;
                self.write(&ops[0], width, value)?;
            }
            "movzx" | "movsx" | "movsxd" => {
                let (to, from) = (width_of(&ops[..1])?, width_of(&ops[1..])?);
                let signed = word != "movzx";
                let value = self.read(&ops[1], from)?;
                let mut value = self.plain(value, from, signed);
                if to == 64 {
                    let op = if signed { Op::EXTEND_S } else { Op::EXTEND_U };
                    value = self.graph.un(op, value);
                }
                self.write(&ops[0], to, value)?;
            }
            "cbw" | "cwde" | "cdqe" => {
                let whole = self.var(RAX);
                let low = self.graph.wrap(whole);
                match word {
                    "cbw" => {
                        let value = self.plain(low, 8, true);
                        self.write_var(RAX, 16, value);
                    }
                    "cwde" => {
                        let value = self.plain(low, 16, true);
                        self.write_var(RAX, 32, value);
                    }
                    _ => {
                        let value = self.graph.un(Op::EXTEND_S, low);
                        self.set(RAX, value);
                    }
                }
            }
            "cwd" | "cdq" | "cqo" => {
                let whole = self.var(RAX);
                let width = match word {
                    "cwd" => 16,
                    "cdq" => 32,
                    _ => 64,
                };
                let value = self.part(whole, width);
                let value = self.plain(value, width, true);
                let by = self.number(width, if width == 64 { 63 } else { 31 });
                let op = Self::pick(width, Op::SHR_S32, Op::SHR_S64);
                let value = self.graph.bin(op, value, by);
                self.write_var(RDX, width, value);
            }
            "lea" => {
                let Operand::Mem(mem) = &ops[1] else {
                    return Err("lea without an address".to_string());
                };
                let width = width_of(&ops[..1])?;
                let value = self.address(mem)?;
                let value = self.part(value, width);
                self.write(&ops[0], width, value)?;
            }
            "push" => {
                let value = self.read(&ops[0], 64)?;
                self.move_stack(-8);
                let top = self.var(RSP);
                match self.split(top) {
                    Ok(var) => self.set(var, value),
                    Err((base, offset)) => self.store(Access::Int(8), base, offset, value),
                }
            }
            "pop" => {
                let top = self.var(RSP);
                let value = match self.split(top) {
                    Ok(var) => self.var(var),
                    Err((base, offset)) => self.load(Access::Int(8), base, offset),
                };
                self.move_stack(8);
                self.write(&ops[0], 64, value)?;
            }
            "leave" => {
                let base = self.var(RBP);
                self.set(RSP, base);
                let pop = Operand::Reg(asma::ir::Reg::gpr(
                    asma::target::Arch::X86_64,
                    RBP as u8,
                    64,
                    "rbp",
                ));
                let mut inst = inst.clone();
                inst.mnemonic = "pop".to_string();
                inst.operands = vec![pop];
                self.instruction(&inst, live)?;
            }
            "cmp" => {
                let width = width_of(ops)?;
                let (a, b) = (self.read(&ops[0], width)?, self.read(&ops[1], width)?);
                self.set_flags(31, Flag::Difference(width, a, b));
            }
            "test" => {
                let width = width_of(ops)?;
                let (a, b) = (self.read(&ops[0], width)?, self.read(&ops[1], width)?);
                let op = Self::pick(width, Op::AND32, Op::AND64);
                let value = self.graph.bin(op, a, b);
                self.set_flags(31, Flag::Result(width, value));
            }
            "add" | "sub" | "and" | "or" | "xor" => {
                let width = width_of(ops)?;
                let b = self.read(&ops[1], width)?;
                let a = self.read(&ops[0], width)?;
                let (narrow, wide) = match word {
                    "add" => (Op::ADD32, Op::ADD64),
                    "sub" => (Op::SUB32, Op::SUB64),
                    "and" => (Op::AND32, Op::AND64),
                    "or" => (Op::OR32, Op::OR64),
                    _ => (Op::XOR32, Op::XOR64),
                };
                let result = self.graph.bin(Self::pick(width, narrow, wide), a, b);
                self.write(&ops[0], width, result)?;
                let flag = match word {
                    "add" => Flag::Sum(width, a, b, result),
                    "sub" => Flag::Difference(width, a, b),
                    _ => Flag::Result(width, result),
                };
                self.set_flags(31, flag);
            }
            "adc" | "sbb" => self.with_carry(ops, word == "adc")?,
            "inc" | "dec" => {
                let width = width_of(ops)?;
                let a = self.read(&ops[0], width)?;
                let one = self.number(width, 1);
                let is_up = word == "inc";
                let op = match is_up {
                    true => Self::pick(width, Op::ADD32, Op::ADD64),
                    false => Self::pick(width, Op::SUB32, Op::SUB64),
                };
                let result = self.graph.bin(op, a, one);
                self.write(&ops[0], width, result)?;
                let flag = match is_up {
                    true => Flag::Sum(width, a, one, result),
                    false => Flag::Difference(width, a, one),
                };
                self.set_flags(ZF | SF | OF | PF, flag);
            }
            "neg" => {
                let width = width_of(ops)?;
                let a = self.read(&ops[0], width)?;
                let zero = self.number(width, 0);
                let op = Self::pick(width, Op::SUB32, Op::SUB64);
                let result = self.graph.bin(op, zero, a);
                self.write(&ops[0], width, result)?;
                self.set_flags(31, Flag::Difference(width, zero, a));
            }
            "not" => {
                let width = width_of(ops)?;
                let a = self.read(&ops[0], width)?;
                let ones = self.number(width, -1);
                let op = Self::pick(width, Op::XOR32, Op::XOR64);
                let result = self.graph.bin(op, a, ones);
                self.write(&ops[0], width, result)?;
            }
            "shl" | "sal" | "shr" | "sar" => self.shift(ops, word, live)?,
            "rol" | "ror" => self.rotate(ops, word == "rol", live)?,
            "rcr" => {
                let width = width_of(ops)?;
                if ops.get(1).is_some_and(|by| *by != Operand::Imm(1)) || width < 32 {
                    return Err("rotation through the carry".to_string());
                }
                let a = self.read(&ops[0], width)?;
                let carry = self.flag(CF)?;
                let carry = self.widen(carry, width);
                let one = self.number(width, 1);
                let (shr, shl, or, and) = match width {
                    64 => (Op::SHR_U64, Op::SHL64, Op::OR64, Op::AND64),
                    _ => (Op::SHR_U32, Op::SHL32, Op::OR32, Op::AND32),
                };
                let down = self.graph.bin(shr, a, one);
                let top = self.number(width, i64::from(width) - 1);
                let up = self.graph.bin(shl, carry, top);
                let result = self.graph.bin(or, down, up);
                self.write(&ops[0], width, result)?;
                let out = self.graph.bin(and, a, one);
                let out = self.part(out, 32);
                let out = if width == 64 {
                    self.graph.wrap(out)
                } else {
                    out
                };
                self.set_flags(CF, Flag::Known(out));
                self.set_flags(OF, Flag::Unknown);
            }
            "mul" | "imul" => self.multiply(ops, word == "imul", live)?,
            "div" | "idiv" => self.divide(ops, word == "idiv")?,
            "bt" | "bts" | "btr" | "btc" => self.bit_test(ops, word)?,
            "bswap" => {
                let width = width_of(ops)?;
                let a = self.read(&ops[0], width)?;
                let result = self.swap_bytes(a, width);
                self.write(&ops[0], width, result)?;
            }
            "bsf" | "bsr" | "tzcnt" | "lzcnt" | "popcnt" => self.count_bits(ops, word)?,
            "xchg" => {
                let width = width_of(ops)?;
                let (a, b) = (self.read(&ops[0], width)?, self.read(&ops[1], width)?);
                // The registers of an address count as they were.
                let (first, second) = if matches!(ops[0], Operand::Mem(_)) {
                    (0, 1)
                } else {
                    (1, 0)
                };
                let values = [b, a];
                self.write(&ops[first], width, values[first])?;
                self.write(&ops[second], width, values[second])?;
            }
            "xadd" => {
                let width = width_of(ops)?;
                let (a, b) = (self.read(&ops[0], width)?, self.read(&ops[1], width)?);
                let op = Self::pick(width, Op::ADD32, Op::ADD64);
                let result = self.graph.bin(op, a, b);
                if matches!(ops[0], Operand::Mem(_)) {
                    self.write(&ops[0], width, result)?;
                    self.write(&ops[1], width, a)?;
                } else {
                    self.write(&ops[1], width, a)?;
                    self.write(&ops[0], width, result)?;
                }
                self.set_flags(31, Flag::Sum(width, a, b, result));
            }
            "cmpxchg" => {
                let width = width_of(ops)?;
                let old = self.read(&ops[0], width)?;
                let new = self.read(&ops[1], width)?;
                let whole = self.var(RAX);
                let expected = self.part(whole, width);
                let same = self.compare(width, expected, old, false, Op::EQ32, Op::EQ64);
                let value = self.graph.select(same, new, old);
                self.write(&ops[0], width, value)?;
                if width == 32 {
                    // rax keeps its upper half when the values are the same.
                    let loaded = self.graph.un(Op::EXTEND_U, old);
                    let value = self.graph.select(same, whole, loaded);
                    self.set(RAX, value);
                } else {
                    self.write_var(RAX, width, old);
                }
                self.set_flags(31, Flag::Difference(width, expected, old));
            }
            "call" => {
                self.note_place(inst);
                self.call(&ops[0], false)?;
            }
            // No x86-64 extension exists here.
            "cpuid" | "xgetbv" => {
                let zero = self.graph.int64(0);
                let all: &[Var] = match word {
                    "cpuid" => &[RAX, RBX, RCX, RDX],
                    _ => &[RAX, RDX],
                };
                all.iter().for_each(|&var| self.set(var, zero));
            }
            other => return Err(format!("instruction {other}")),
        }
        Ok(())
    }

    fn move_stack(&mut self, by: i64) {
        let top = self.var(RSP);
        let by = self.graph.int64(by);
        let top = self.graph.bin(Op::ADD64, top, by);
        self.set(RSP, top);
    }

    fn widen(&mut self, value: Id, width: u16) -> Id {
        if width == 64 {
            self.graph.un(Op::EXTEND_U, value)
        } else {
            value
        }
    }

    fn with_carry(&mut self, ops: &[Operand], adds: bool) -> Lifted<()> {
        let width = width_of(ops)?;
        let (a, b) = (self.read(&ops[0], width)?, self.read(&ops[1], width)?);
        let carry = self.flag(CF)?;
        let wide_carry = self.widen(carry, width);
        let op = match adds {
            true => Self::pick(width, Op::ADD32, Op::ADD64),
            false => Self::pick(width, Op::SUB32, Op::SUB64),
        };
        let part = self.graph.bin(op, a, b);
        let result = self.graph.bin(op, part, wide_carry);
        self.write(&ops[0], width, result)?;
        let less = |this: &mut Self, x: Id, y: Id| {
            this.compare(width, x, y, false, Op::LT_U32, Op::LT_U64)
        };
        let (one, two) = match adds {
            true => (less(self, part, a), less(self, result, part)),
            false => (less(self, a, b), less(self, part, wide_carry)),
        };
        let out = self.graph.bin(Op::OR32, one, two);
        let xor = Self::pick(width, Op::XOR32, Op::XOR64);
        let and = Self::pick(width, Op::AND32, Op::AND64);
        let first = self.graph.bin(xor, a, result);
        let second = match adds {
            true => self.graph.bin(xor, b, result),
            false => self.graph.bin(xor, a, b),
        };
        let both = self.graph.bin(and, first, second);
        let over = self.sign(both, width);
        self.set_flags(ZF | SF, Flag::Result(width, result));
        self.set_flags(PF, Flag::Unknown);
        self.set_flags(CF, Flag::Known(out));
        self.set_flags(OF, Flag::Known(over));
        Ok(())
    }

    /// The amount of a shift in the type of the shifted number.
    fn amount(&mut self, operand: Option<&Operand>, width: u16) -> Lifted<Id> {
        let mask = if width == 64 { 63 } else { 31 };
        match operand {
            None => Ok(self.number(width, 1)),
            Some(Operand::Imm(by)) => Ok(self.number(width, by & mask)),
            Some(other) => {
                let var = self.general(other)?;
                let by = self.var(var);
                Ok(self.part(by, width))
            }
        }
    }

    fn shift(&mut self, ops: &[Operand], word: &str, live: u8) -> Lifted<()> {
        let width = width_of(&ops[..1])?;
        let a = self.read(&ops[0], width)?;
        let by = self.amount(ops.get(1), width)?;
        let fixed = self.graph.constant(by);
        if width < 32 && fixed.is_none() {
            return Err("a narrow shift by a register".to_string());
        }
        if fixed == Some(0) {
            // The upper half of a register is cleared even so.
            return self.write(&ops[0], width, a);
        }
        let is_left = matches!(word, "shl" | "sal");
        let source = match word {
            "shl" | "sal" => a,
            _ => self.plain(a, width, word == "sar"),
        };
        let op = match word {
            "shl" | "sal" => Self::pick(width, Op::SHL32, Op::SHL64),
            "shr" => Self::pick(width, Op::SHR_U32, Op::SHR_U64),
            _ => Self::pick(width, Op::SHR_S32, Op::SHR_S64),
        };
        let result = self.graph.bin(op, source, by);
        self.write(&ops[0], width, result)?;
        if fixed.is_none() && live != 0 {
            return Err("the flags of a shift by a register".to_string());
        }
        self.set_flags(ZF | SF, Flag::Result(width, result));
        self.set_flags(OF | PF, Flag::Unknown);
        if live & CF != 0 {
            let by = fixed.unwrap_or(1);
            let from = if is_left {
                i64::from(width) - by
            } else {
                by - 1
            };
            let from = self.number(width, from);
            let down = Self::pick(width, Op::SHR_U32, Op::SHR_U64);
            let last = self.graph.bin(down, source, from);
            let last = if width == 64 {
                self.graph.wrap(last)
            } else {
                last
            };
            let one = self.graph.int32(1);
            let out = self.graph.bin(Op::AND32, last, one);
            self.set_flags(CF, Flag::Known(out));
        } else {
            self.set_flags(CF, Flag::Unknown);
        }
        Ok(())
    }

    fn rotate(&mut self, ops: &[Operand], is_left: bool, live: u8) -> Lifted<()> {
        let width = width_of(&ops[..1])?;
        let a = self.read(&ops[0], width)?;
        let by = self.amount(ops.get(1), width)?;
        if live & (CF | OF) != 0 {
            return Err("the flags of a rotation".to_string());
        }
        let result = if width >= 32 {
            let op = match is_left {
                true => Self::pick(width, Op::ROTL32, Op::ROTL64),
                false => Self::pick(width, Op::ROTR32, Op::ROTR64),
            };
            self.graph.bin(op, a, by)
        } else {
            let by = self.graph.constant(by);
            let by = by.ok_or("a narrow rotation by a register")? % i64::from(width);
            let up = if is_left {
                by
            } else {
                (i64::from(width) - by) % i64::from(width)
            };
            let source = self.plain(a, width, false);
            let (left, right) = (
                self.graph.int32(up as i32),
                self.graph.int32((i64::from(width) - up) as i32),
            );
            let high = self.graph.bin(Op::SHL32, source, left);
            let low = self.graph.bin(Op::SHR_U32, source, right);
            self.graph.bin(Op::OR32, high, low)
        };
        self.write(&ops[0], width, result)
    }

    fn multiply(&mut self, ops: &[Operand], signed: bool, live: u8) -> Lifted<()> {
        let width = width_of(ops)?;
        let needs_carry = live & (CF | OF) != 0;
        if ops.len() > 1 {
            let a = self.read(if ops.len() == 3 { &ops[1] } else { &ops[0] }, width)?;
            let b = self.read(&ops[ops.len() - 1], width)?;
            let over = if width == 64 {
                let result = self.graph.bin(Op::MUL64, a, b);
                self.set_flags(31, Flag::Unknown);
                self.write(&ops[0], width, result)?;
                if !needs_carry {
                    return Ok(());
                }
                self.product_overflows(a, b, result)?
            } else {
                let (x, y) = (self.plain(a, width, true), self.plain(b, width, true));
                let (x, y) = (
                    self.graph.un(Op::EXTEND_S, x),
                    self.graph.un(Op::EXTEND_S, y),
                );
                let whole = self.graph.bin(Op::MUL64, x, y);
                let result = self.graph.bin(Op::MUL32, a, b);
                self.write(&ops[0], width, result)?;
                let back = self.plain(result, width, true);
                let back = self.graph.un(Op::EXTEND_S, back);
                self.graph.bin(Op::NE64, whole, back)
            };
            self.set_flags(31, Flag::Unknown);
            self.set_flags(CF | OF, Flag::Known(over));
            return Ok(());
        }
        let whole = self.var(RAX);
        let a = self.part(whole, width);
        let b = self.read(&ops[0], width)?;
        let over = if width == 64 {
            let low = self.graph.bin(Op::MUL64, a, b);
            let name = if signed {
                "__fol_wasm_high_signed"
            } else {
                "__fol_wasm_high"
            };
            let high = self.helper(name, &[(RDI, a), (RSI, b)])?;
            self.set(RAX, low);
            self.set(RDX, high);
            let rest = match signed {
                true => {
                    let by = self.graph.int64(63);
                    self.graph.bin(Op::SHR_S64, low, by)
                }
                false => self.graph.int64(0),
            };
            self.graph.bin(Op::NE64, high, rest)
        } else {
            let (x, y) = (self.plain(a, width, signed), self.plain(b, width, signed));
            let op = if signed { Op::EXTEND_S } else { Op::EXTEND_U };
            let (x, y) = (self.graph.un(op, x), self.graph.un(op, y));
            let product = self.graph.bin(Op::MUL64, x, y);
            let low = self.graph.wrap(product);
            if width == 8 {
                self.write_var(RAX, 16, low);
            } else {
                let by = self.graph.int64(i64::from(width));
                let high = self.graph.bin(Op::SHR_U64, product, by);
                let high = self.graph.wrap(high);
                self.write_var(RAX, width, low);
                self.write_var(RDX, width, high);
            }
            let back = self.plain(low, width, signed);
            let back = self.graph.un(op, back);
            self.graph.bin(Op::NE64, product, back)
        };
        self.set_flags(31, Flag::Unknown);
        self.set_flags(CF | OF, Flag::Known(over));
        Ok(())
    }

    /// Whether the product of two signed numbers does not fit in 64 bits.
    fn product_overflows(&mut self, a: Id, b: Id, product: Id) -> Lifted<Id> {
        let constant = self.graph.constant(b).filter(|&by| by > 0);
        if let Some(by) = constant {
            // The product fits when the other number is within two limits.
            let least = self.graph.int64(i64::MIN / by);
            let shifted = self.graph.bin(Op::SUB64, a, least);
            let range = (i64::MAX / by).wrapping_sub(i64::MIN / by);
            let range = self.graph.int64(range);
            return Ok(self.graph.bin(Op::GT_U64, shifted, range));
        }
        let high = self.helper("__fol_wasm_high_signed", &[(RDI, a), (RSI, b)])?;
        let by = self.graph.int64(63);
        let sign = self.graph.bin(Op::SHR_S64, product, by);
        Ok(self.graph.bin(Op::NE64, high, sign))
    }

    fn divide(&mut self, ops: &[Operand], signed: bool) -> Lifted<()> {
        let width = width_of(ops)?;
        let by = self.read(&ops[0], width)?;
        let (rax, rdx) = (self.var(RAX), self.var(RDX));
        self.set_flags(31, Flag::Unknown);
        if width == 8 {
            let whole = self.graph.wrap(rax);
            let whole = self.plain(whole, 16, signed);
            let by = self.plain(by, 8, signed);
            let (div, rem) = if signed {
                (Op::DIV_S32, Op::REM_S32)
            } else {
                (Op::DIV_U32, Op::REM_U32)
            };
            let quotient = self.graph.bin(div, whole, by);
            let rest = self.graph.bin(rem, whole, by);
            let quotient = self.plain(quotient, 8, false);
            let up = self.graph.int32(8);
            let rest = self.graph.bin(Op::SHL32, rest, up);
            let both = self.graph.bin(Op::OR32, rest, quotient);
            self.write_var(RAX, 16, both);
            return Ok(());
        }
        let low = self.part(rax, width);
        let high = self.part(rdx, width);
        let is_plain = match signed {
            false => self.graph.constant(high) == Some(0),
            true => match self.graph.node(high) {
                Node::Bin(Op::SHR_S32 | Op::SHR_S64, value, by) => {
                    let all = if width == 64 { 63 } else { 31 };
                    let source = self.plain(low, width, true);
                    self.graph.constant(by) == Some(all) && value == source
                }
                // The sign of a number that is known.
                _ => match (self.graph.constant(low), self.graph.constant(high)) {
                    (Some(low), Some(high)) => high == low >> 63,
                    _ => false,
                },
            },
        };
        let (quotient, rest) = if is_plain {
            let (div, rem) = match (width, signed) {
                (64, true) => (Op::DIV_S64, Op::REM_S64),
                (64, false) => (Op::DIV_U64, Op::REM_U64),
                (_, true) => (Op::DIV_S32, Op::REM_S32),
                (_, false) => (Op::DIV_U32, Op::REM_U32),
            };
            let low = self.plain(low, width, signed);
            let by = self.plain(by, width, signed);
            (self.graph.bin(div, low, by), self.graph.bin(rem, low, by))
        } else if width == 64 {
            if signed {
                return Err("a long signed division".to_string());
            }
            let args = [(RDI, high), (RSI, low), (RCX, by)];
            let quotient = self.helper("__fol_wasm_divide", &args)?;
            let back = self.graph.bin(Op::MUL64, quotient, by);
            (quotient, self.graph.bin(Op::SUB64, low, back))
        } else {
            let low = self.plain(low, width, false);
            let low = self.graph.un(Op::EXTEND_U, low);
            let high = self.graph.un(Op::EXTEND_U, high);
            let up = self.graph.int64(i64::from(width));
            let high = self.graph.bin(Op::SHL64, high, up);
            let mut whole = self.graph.bin(Op::OR64, high, low);
            if width == 16 {
                let part = self.graph.wrap(whole);
                let op = if signed { Op::EXTEND_S } else { Op::EXTEND_U };
                whole = self.graph.un(op, part);
            }
            let by = self.plain(by, width, signed);
            let (extend, div, rem) = if signed {
                (Op::EXTEND_S, Op::DIV_S64, Op::REM_S64)
            } else {
                (Op::EXTEND_U, Op::DIV_U64, Op::REM_U64)
            };
            let by = self.graph.un(extend, by);
            let quotient = self.graph.bin(div, whole, by);
            let rest = self.graph.bin(rem, whole, by);
            (self.graph.wrap(quotient), self.graph.wrap(rest))
        };
        self.write_var(RAX, width, quotient);
        self.write_var(RDX, width, rest);
        Ok(())
    }

    fn bit_test(&mut self, ops: &[Operand], word: &str) -> Lifted<()> {
        let width = width_of(ops)?;
        if matches!((&ops[0], &ops[1]), (Operand::Mem(_), Operand::Reg(_))) {
            return Err("bit string in memory".to_string());
        }
        let a = self.read(&ops[0], width)?;
        let at = self.read(&ops[1], width)?;
        let mask = self.number(width, i64::from(width) - 1);
        let (and, or, xor, shl, shr) = match width {
            64 => (Op::AND64, Op::OR64, Op::XOR64, Op::SHL64, Op::SHR_U64),
            _ => (Op::AND32, Op::OR32, Op::XOR32, Op::SHL32, Op::SHR_U32),
        };
        let at = self.graph.bin(and, at, mask);
        let one = self.number(width, 1);
        let down = self.graph.bin(shr, a, at);
        let down = if width == 64 {
            self.graph.wrap(down)
        } else {
            down
        };
        let first = self.graph.int32(1);
        let out = self.graph.bin(Op::AND32, down, first);
        let bit = self.graph.bin(shl, one, at);
        let result = match word {
            "bts" => Some(self.graph.bin(or, a, bit)),
            "btc" => Some(self.graph.bin(xor, a, bit)),
            "btr" => {
                let ones = self.number(width, -1);
                let rest = self.graph.bin(xor, bit, ones);
                Some(self.graph.bin(and, a, rest))
            }
            _ => None,
        };
        if let Some(result) = result {
            self.write(&ops[0], width, result)?;
        }
        self.set_flags(CF, Flag::Known(out));
        self.set_flags(OF | SF | PF, Flag::Unknown);
        Ok(())
    }

    fn swap_bytes(&mut self, value: Id, width: u16) -> Id {
        if width == 64 {
            let whole = self.graph.alone(value);
            let zero = self.graph.add(Node::Vector(0));
            let mut lanes = [16; 16];
            for (at, lane) in lanes.iter_mut().take(8).enumerate() {
                *lane = 7 - at as u8;
            }
            let swapped = self.graph.add(Node::Shuffle(lanes, whole, zero));
            return self.graph.lowest(Type::I64, swapped);
        }
        let mask = self.graph.int32(0x00ff_00ff);
        let by = self.graph.int32(8);
        let up = self.graph.bin(Op::ROTL32, value, by);
        let down = self.graph.bin(Op::ROTR32, value, by);
        let odd = self.graph.bin(Op::AND32, up, mask);
        let other = self.graph.int32(0xff00_ff00_u32 as i32);
        let even = self.graph.bin(Op::AND32, down, other);
        self.graph.bin(Op::OR32, odd, even)
    }

    fn count_bits(&mut self, ops: &[Operand], word: &str) -> Lifted<()> {
        let width = width_of(ops)?;
        let source = self.read(&ops[1], width)?;
        let source = self.plain(source, width, false);
        let op = match word {
            "bsf" | "tzcnt" => Self::pick(width, Op::CTZ32, Op::CTZ64),
            "bsr" | "lzcnt" => Self::pick(width, Op::CLZ32, Op::CLZ64),
            _ => Self::pick(width, Op::POPCNT32, Op::POPCNT64),
        };
        let mut result = self.graph.un(op, source);
        let is_zero = self.is_zero(source, width);
        let bits = if width == 64 { 64 } else { 32 };
        match word {
            "bsr" => {
                let top = self.number(width, bits - 1);
                result = self
                    .graph
                    .bin(Self::pick(width, Op::XOR32, Op::XOR64), result, top);
            }
            "lzcnt" if width < 32 => {
                let above = self.number(width, bits - i64::from(width));
                result = self.graph.bin(Op::SUB32, result, above);
            }
            "tzcnt" if width < 32 => {
                let all = self.number(width, i64::from(width));
                result = self.graph.select(is_zero, all, result);
            }
            _ => {}
        }
        let zero = match word {
            // Code never relies on the target of a scan of zero.
            "bsf" | "bsr" | "popcnt" => is_zero,
            _ => self.is_zero(result, width),
        };
        self.write(&ops[0], width, result)?;
        self.set_flags(31, Flag::Unknown);
        self.set_flags(ZF, Flag::Known(zero));
        Ok(())
    }

    /// A number of a vector operand's lowest part.
    fn read_float(&mut self, operand: &Operand, ty: Type) -> Lifted<Id> {
        let access = if ty == Type::F64 {
            Access::F64
        } else {
            Access::F32
        };
        match operand {
            Operand::Mem(mem) => match self.place(mem)? {
                Ok(var) => {
                    let value = self.var(var);
                    let vector = self.graph.alone(value);
                    Ok(self.graph.lowest(ty, vector))
                }
                Err((base, offset)) => Ok(self.load(access, base, offset)),
            },
            other => {
                let var = self.vector_var(other)?;
                let vector = self.var(var);
                Ok(self.graph.lowest(ty, vector))
            }
        }
    }

    fn read_vector(&mut self, operand: &Operand) -> Lifted<Id> {
        match operand {
            Operand::Mem(mem) => match self.place(mem)? {
                Ok(_) => Err("a vector in a small place".to_string()),
                Err((base, offset)) => Ok(self.load(Access::V128, base, offset)),
            },
            other => {
                let var = self.vector_var(other)?;
                Ok(self.var(var))
            }
        }
    }

    /// Replaces the lowest number of a vector register.
    fn write_float(&mut self, operand: &Operand, value: Id) -> Lifted<()> {
        let var = self.vector_var(operand)?;
        let before = self.var(var);
        let value = self.graph.replace(before, value);
        self.set(var, value);
        Ok(())
    }

    /// Moves 4 or 8 bytes between registers of either kind and memory.
    fn move_part(&mut self, ops: &[Operand], size: u8, keeps: bool) -> Lifted<()> {
        let is_wide = size == 8;
        let (whole, float) = match is_wide {
            true => (Type::I64, Type::F64),
            false => (Type::I32, Type::F32),
        };
        let width = u16::from(size) * 8;
        if !is_vector(&ops[0]) {
            if let Operand::Mem(mem) = &ops[0] {
                match self.place(mem)? {
                    Ok(var) => {
                        let value = self.read_float(&ops[1], whole)?;
                        let value = match is_wide {
                            true => value,
                            false => self.graph.un(Op::EXTEND_U, value),
                        };
                        self.set(var, value);
                    }
                    Err((base, offset)) => {
                        let value = self.read_float(&ops[1], float)?;
                        let access = if is_wide { Access::F64 } else { Access::F32 };
                        self.store(access, base, offset, value);
                    }
                }
                return Ok(());
            }
            let value = self.read_float(&ops[1], whole)?;
            return self.write(&ops[0], width, value);
        }
        let to = self.vector_var(&ops[0])?;
        if is_vector(&ops[1]) {
            let value = self.read_float(&ops[1], float)?;
            if keeps {
                return self.write_float(&ops[0], value);
            }
            let value = self.graph.alone(value);
            self.set(to, value);
            return Ok(());
        }
        let value = match &ops[1] {
            Operand::Mem(_) => self.read_float(&ops[1], float)?,
            other => self.read(other, width)?,
        };
        let value = self.graph.alone(value);
        self.set(to, value);
        Ok(())
    }

    fn vector(&mut self, inst: &Instruction) -> Lifted<()> {
        let ops = &inst.operands;
        let word = inst.mnemonic.as_str();
        let is_wide = !(word.ends_with("ss") || word == "cvttss2si");
        let ty = if is_wide { Type::F64 } else { Type::F32 };
        let of = |wide: Op, narrow: Op| if is_wide { wide } else { narrow };
        match word {
            "movdqu" | "movdqa" | "movups" | "movaps" | "movupd" | "movapd" => match &ops[0] {
                Operand::Mem(mem) => {
                    let value = self.read_vector(&ops[1])?;
                    match self.place(mem)? {
                        Ok(_) => return Err("a vector in a small place".to_string()),
                        Err((base, offset)) => self.store(Access::V128, base, offset, value),
                    }
                }
                _ => {
                    let value = self.read_vector(&ops[1])?;
                    let to = self.vector_var(&ops[0])?;
                    self.set(to, value);
                }
            },
            "movq" => self.move_part(ops, 8, false)?,
            "movd" => self.move_part(ops, 4, false)?,
            "movsd" => self.move_part(ops, 8, true)?,
            "movss" => self.move_part(ops, 4, true)?,
            "addsd" | "addss" | "subsd" | "subss" | "mulsd" | "mulss" | "divsd" | "divss" => {
                let op = match &word[..3] {
                    "add" => of(Op::F64_ADD, Op::F32_ADD),
                    "sub" => of(Op::F64_SUB, Op::F32_SUB),
                    "mul" => of(Op::F64_MUL, Op::F32_MUL),
                    _ => of(Op::F64_DIV, Op::F32_DIV),
                };
                let (a, b) = (self.read_float(&ops[0], ty)?, self.read_float(&ops[1], ty)?);
                let result = self.graph.bin(op, a, b);
                self.write_float(&ops[0], result)?;
            }
            "minsd" | "minss" | "maxsd" | "maxss" => {
                let op = match &word[..3] {
                    "min" => of(Op::F64_LT, Op::F32_LT),
                    _ => of(Op::F64_GT, Op::F32_GT),
                };
                let (a, b) = (self.read_float(&ops[0], ty)?, self.read_float(&ops[1], ty)?);
                let test = self.graph.bin(op, a, b);
                let result = self.graph.select(test, a, b);
                self.write_float(&ops[0], result)?;
            }
            "sqrtsd" | "sqrtss" => {
                let value = self.read_float(&ops[1], ty)?;
                let result = self.graph.un(of(Op::F64_SQRT, Op::F32_SQRT), value);
                self.write_float(&ops[0], result)?;
            }
            "ucomisd" | "ucomiss" | "comisd" | "comiss" => {
                let (a, b) = (self.read_float(&ops[0], ty)?, self.read_float(&ops[1], ty)?);
                self.set_flags(31, Flag::Floats(ty, a, b));
            }
            "cvtsd2ss" => {
                let value = self.read_float(&ops[1], Type::F64)?;
                let result = self.graph.un(Op::F32_DEMOTE, value);
                self.write_float(&ops[0], result)?;
            }
            "cvtss2sd" => {
                let value = self.read_float(&ops[1], Type::F32)?;
                let result = self.graph.un(Op::F64_PROMOTE, value);
                self.write_float(&ops[0], result)?;
            }
            "cvtsi2sd" | "cvtsi2ss" => {
                let width = width_of(&ops[1..])?;
                let value = self.read(&ops[1], width)?;
                let op = match width {
                    64 => of(Op::F64_FROM_S64, Op::F32_FROM_S64),
                    _ => of(Op::F64_FROM_S32, Op::F32_FROM_S32),
                };
                let result = self.graph.un(op, value);
                self.write_float(&ops[0], result)?;
            }
            "cvttsd2si" | "cvttss2si" => self.truncate(ops, is_wide)?,
            "sqrtpd" => {
                let value = self.read_vector(&ops[1])?;
                let to = self.vector_var(&ops[0])?;
                let value = self.graph.un(Op::F64X2_SQRT, value);
                self.set(to, value);
            }
            "xorpd" | "xorps" | "pxor" | "andpd" | "andps" | "pand" | "orpd" | "orps" | "por"
            | "addpd" | "subpd" | "mulpd" | "divpd" | "pcmpeqb" | "pcmpgtb" | "pcmpeqd"
            | "paddb" | "paddw" | "paddd" | "paddq" | "psubb" | "psubw" | "psubd" | "psubq"
            | "pminub" | "pmaxub" | "addps" | "subps" | "mulps" | "pmullw" | "packuswb" => {
                let op = match word {
                    "xorpd" | "xorps" | "pxor" => Op::V_XOR,
                    "andpd" | "andps" | "pand" => Op::V_AND,
                    "orpd" | "orps" | "por" => Op::V_OR,
                    "addpd" => Op::F64X2_ADD,
                    "subpd" => Op::F64X2_SUB,
                    "mulpd" => Op::F64X2_MUL,
                    "divpd" => Op::F64X2_DIV,
                    "pcmpeqb" => Op::I8X16_EQ,
                    "pcmpgtb" => Op::I8X16_GT_S,
                    "pcmpeqd" => Op::I32X4_EQ,
                    "paddb" => Op::I8X16_ADD,
                    "paddw" => Op::I16X8_ADD,
                    "paddd" => Op::I32X4_ADD,
                    "paddq" => Op::I64X2_ADD,
                    "psubb" => Op::I8X16_SUB,
                    "psubw" => Op::I16X8_SUB,
                    "psubd" => Op::I32X4_SUB,
                    "psubq" => Op::I64X2_SUB,
                    "pminub" => Op::I8X16_MIN_U,
                    "pmaxub" => Op::I8X16_MAX_U,
                    "addps" => Op::F32X4_ADD,
                    "subps" => Op::F32X4_SUB,
                    "mulps" => Op::F32X4_MUL,
                    "pmullw" => Op::I16X8_MUL,
                    _ => Op::I8X16_NARROW_U,
                };
                let b = self.read_vector(&ops[1])?;
                let a = self.read_vector(&ops[0])?;
                let to = self.vector_var(&ops[0])?;
                let value = self.graph.bin(op, a, b);
                self.set(to, value);
            }
            "andnpd" | "andnps" | "pandn" => {
                let b = self.read_vector(&ops[1])?;
                let a = self.read_vector(&ops[0])?;
                let to = self.vector_var(&ops[0])?;
                let value = self.graph.bin(Op::V_ANDNOT, b, a);
                self.set(to, value);
            }
            "psrlw" | "psllw" => {
                let Operand::Imm(by) = ops[1] else {
                    return Err("a vector shift by a register".to_string());
                };
                let a = self.read_vector(&ops[0])?;
                let to = self.vector_var(&ops[0])?;
                let value = if by > 15 {
                    self.graph.add(Node::Vector(0))
                } else {
                    let op = if word == "psrlw" {
                        Op::I16X8_SHR_U
                    } else {
                        Op::I16X8_SHL
                    };
                    let by = self.graph.int32(by as i32);
                    self.graph.bin(op, a, by)
                };
                self.set(to, value);
            }
            "psrad" | "psrlq" => {
                let Operand::Imm(by) = ops[1] else {
                    return Err("a vector shift by a register".to_string());
                };
                let a = self.read_vector(&ops[0])?;
                let to = self.vector_var(&ops[0])?;
                let (op, width) = match word {
                    "psrad" => (Op::I32X4_SHR_S, 32),
                    _ => (Op::I64X2_SHR_U, 64),
                };
                if !(0..width).contains(&by) {
                    return Err("a vector shift past the end".to_string());
                }
                let by = self.graph.int32(by as i32);
                let value = self.graph.bin(op, a, by);
                self.set(to, value);
            }
            "cmppd" | "cmpps" => {
                let Some(Operand::Imm(kind)) = ops.get(2) else {
                    return Err("a comparison without a kind".to_string());
                };
                let wide = word == "cmppd";
                let of = |wide_op: Op, narrow: Op| if wide { wide_op } else { narrow };
                let b = self.read_vector(&ops[1])?;
                let a = self.read_vector(&ops[0])?;
                let to = self.vector_var(&ops[0])?;
                let value = match kind {
                    1 => self.graph.bin(of(Op::F64X2_LT, Op::F32X4_LT), a, b),
                    2 => self.graph.bin(of(Op::F64X2_LE, Op::F32X4_LE), a, b),
                    3 => {
                        let differs = of(Op::F64X2_NE, Op::F32X4_NE);
                        let a = self.graph.bin(differs, a, a);
                        let b = self.graph.bin(differs, b, b);
                        self.graph.bin(Op::V_OR, a, b)
                    }
                    other => return Err(format!("comparison {other} of floats")),
                };
                self.set(to, value);
            }
            "pshufb" => {
                let order = self.read_vector(&ops[1])?;
                let a = self.read_vector(&ops[0])?;
                let to = self.vector_var(&ops[0])?;
                // Numbers from 16 to 127 count here from zero again, and there not.
                let mask = self
                    .graph
                    .add(Node::Vector(u128::from_le_bytes([0x8f; 16])));
                let order = self.graph.bin(Op::V_AND, order, mask);
                let value = self.graph.bin(Op::SWIZZLE, a, order);
                self.set(to, value);
            }
            "pshufd" | "pshuflw" => {
                let Some(Operand::Imm(order)) = ops.get(2) else {
                    return Err("a shuffle without an order".to_string());
                };
                let source = self.read_vector(&ops[1])?;
                let to = self.vector_var(&ops[0])?;
                let size = if word == "pshufd" { 4 } else { 2 };
                let mut lanes: [u8; 16] = std::array::from_fn(|at| at as u8);
                for at in 0..4 {
                    let from = (order >> (2 * at) & 3) as u8;
                    for byte in 0..size {
                        lanes[at * usize::from(size) + usize::from(byte)] = from * size + byte;
                    }
                }
                let value = self.graph.add(Node::Shuffle(lanes, source, source));
                self.set(to, value);
            }
            "punpcklbw" | "punpckhbw" | "punpcklwd" | "punpckhwd" | "punpckldq" | "punpckhdq"
            | "unpcklpd" | "unpckhpd" | "punpcklqdq" | "punpckhqdq" => {
                let b = self.read_vector(&ops[1])?;
                let a = self.read_vector(&ops[0])?;
                let to = self.vector_var(&ops[0])?;
                let size = match word {
                    "punpcklbw" | "punpckhbw" => 1,
                    "punpcklwd" | "punpckhwd" => 2,
                    "punpckldq" | "punpckhdq" => 4,
                    _ => 8,
                };
                let half = if word.contains("ckh") { 8 } else { 0 };
                let lanes = std::array::from_fn(|at| {
                    let (pair, byte) = (at / (2 * size), at % (2 * size));
                    let from = half + pair * size;
                    (if byte < size {
                        from + byte
                    } else {
                        16 + from + byte - size
                    }) as u8
                });
                let value = self.graph.add(Node::Shuffle(lanes, a, b));
                self.set(to, value);
            }
            "movhlps" | "movlhps" => {
                let b = self.read_vector(&ops[1])?;
                let a = self.read_vector(&ops[0])?;
                let to = self.vector_var(&ops[0])?;
                let lanes = std::array::from_fn(|at| match (word, at) {
                    ("movhlps", 0..=7) => 24 + at as u8,
                    ("movhlps", _) => at as u8,
                    (_, 0..=7) => at as u8,
                    _ => 8 + at as u8,
                });
                let value = self.graph.add(Node::Shuffle(lanes, a, b));
                self.set(to, value);
            }
            "pmovmskb" => {
                let source = self.read_vector(&ops[1])?;
                let value = self.graph.un(Op::I8X16_BITMASK, source);
                let width = width_of(&ops[..1])?;
                let var = self.general(&ops[0])?;
                let _ = width;
                self.write_var(var, 32, value);
            }
            other => return Err(format!("instruction {other}")),
        }
        Ok(())
    }

    /// Converts a float to a whole number; one that has none becomes the least.
    fn truncate(&mut self, ops: &[Operand], is_wide: bool) -> Lifted<()> {
        let width = width_of(&ops[..1])?;
        let ty = if is_wide { Type::F64 } else { Type::F32 };
        let value = self.read_float(&ops[1], ty)?;
        // The value 1.0 with the exponent of the first number that is too large.
        let limit = |sign: i64, exponent: i64| match is_wide {
            true => sign << 63 | (1023 + exponent) << 52,
            false => sign << 31 | (127 + exponent) << 23,
        };
        let float = |this: &mut Self, bits: i64| match is_wide {
            true => {
                let bits = this.graph.int64(bits);
                this.graph.un(Op::F64_BITS, bits)
            }
            false => {
                let bits = this.graph.int32(bits as i32);
                this.graph.un(Op::F32_BITS, bits)
            }
        };
        let top = i64::from(width) - 1;
        let high = float(self, limit(0, top));
        let (low, more) = if is_wide && width == 32 {
            // One below the least number of 32 bits has a form of its own.
            (
                float(self, (-2_147_483_649.0_f64).to_bits() as i64),
                Op::F64_GT,
            )
        } else if is_wide {
            (float(self, limit(1, top)), Op::F64_GE)
        } else {
            (float(self, limit(1, top)), Op::F32_GE)
        };
        let less = if is_wide { Op::F64_LT } else { Op::F32_LT };
        let (one, two) = (
            self.graph.bin(less, value, high),
            self.graph.bin(more, value, low),
        );
        let fits = self.graph.bin(Op::AND32, one, two);
        let op = match (is_wide, width) {
            (true, 64) => Op::TRUNC_F64_64,
            (true, _) => Op::TRUNC_F64_32,
            (false, 64) => Op::TRUNC_F32_64,
            (false, _) => Op::TRUNC_F32_32,
        };
        let whole = self.graph.un(op, value);
        let least = self.number(width, if width == 64 { i64::MIN } else { -0x8000_0000 });
        let result = self.graph.select(fits, whole, least);
        self.write(&ops[0], width, result)
    }
}
