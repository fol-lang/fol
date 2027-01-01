//! Puts the modules of a program together.

use super::crossing::{self, Entry};
use super::emit::{self, bridge, function, registers, signature, wide_registers, Program};
use super::encode::{Body, Code, Export, Import, Module as Output, Op, Signature, Type};
use super::graph::{Action, Callee, Need, Node, Var, RAX, RCX, RDI, RDX, RSI, RSP};
use super::library::Library;
use super::lift::{effects_of, is_system_call, Effects, Lift, Lifter, Names};
use super::needs::{Needs, Surface};
use super::{Fixed, Width, Work};
use asma::ir::{AbiType, DataItem, Function, FunctionItem, Module, Operand, SectionKind};
use fol_types::tables::{HashMap, HashSet};
use std::collections::BTreeSet;

const PAGE: u64 = 65536;
/// Nothing is below this, so that wrong addresses near zero meet no data.
const LOWEST: u64 = 1024;

/// Work that x86-64 instructions do and WebAssembly has no instruction for.
const HELPER_NAMES: [&str; 4] = [
    "__fol_wasm_high",
    "__fol_wasm_high_signed",
    "__fol_wasm_divide",
    "__fol_wasm_fill",
];

/// What a program is made of.
pub struct Input<'a> {
    /// The modules with their names. The first is the program's own.
    pub modules: Vec<(&'a str, Module)>,
    pub fixed: Vec<Fixed>,
    pub width: Width,
    pub stack: u64,
    /// The most pages that the memory may have.
    pub pages: u64,
    pub exports: Vec<Public>,
    /// The translated functions that C calls, by name or by address.
    pub entries: Vec<Entry>,
    /// The names of those that C calls by name.
    pub public: BTreeSet<String>,
    /// Whether the code becomes that of a processor instead of WebAssembly.
    pub is_native: bool,
    /// Names of data whose places are exported as functions without parameters.
    pub places: Vec<&'a str>,
}

/// A function that the host may call, by its name there. Its parameters come in the
/// registers of the C convention after the stack pointer.
pub struct Public {
    pub symbol: String,
    pub name: String,
    pub takes: Vec<(Var, Type)>,
    pub gives: Vec<(Var, Type)>,
}

struct Text<'a> {
    name: &'a str,
    function: &'a Function,
}

/// Gives names that only their own module knows the name of that module.
pub fn qualify(name: &str, module: &mut Module) {
    let mut own: HashSet<String> = HashSet::default();
    for section in &module.sections {
        for function in section.functions.iter().filter(|one| !one.export) {
            own.insert(function.name.clone());
        }
        for item in &section.data {
            if let DataItem::Label {
                name,
                export: false,
            } = item
            {
                own.insert(name.clone());
            }
        }
    }
    let rename = |symbol: &mut String| {
        if own.contains(symbol) {
            *symbol = format!("{name}.{symbol}");
        }
    };
    for section in &mut module.sections {
        for item in &mut section.data {
            if let DataItem::Label { name, .. } = item {
                rename(name);
            }
        }
        for function in &mut section.functions {
            rename(&mut function.name);
            for item in &mut function.items {
                let FunctionItem::Inst(inst) = item else {
                    continue;
                };
                for operand in &mut inst.operands {
                    match operand {
                        Operand::Symbol(symbol) => rename(&mut symbol.name),
                        Operand::Mem(mem) => {
                            if let Some(symbol) = &mut mem.symbol {
                                rename(&mut symbol.name);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

/// The symbols that a function calls and those whose addresses it takes.
fn symbols_of(function: &Function) -> (BTreeSet<&str>, BTreeSet<&str>) {
    let (mut called, mut named) = (BTreeSet::new(), BTreeSet::new());
    for item in &function.items {
        match item {
            FunctionItem::Inst(inst) => {
                for operand in &inst.operands {
                    match operand {
                        Operand::Symbol(symbol) => {
                            called.insert(symbol.name.as_str());
                        }
                        Operand::Mem(mem) => {
                            named.extend(mem.symbol.as_ref().map(|symbol| symbol.name.as_str()));
                        }
                        _ => {}
                    }
                }
                match inst.mnemonic.as_str() {
                    "mul" | "imul" => {
                        called.extend(["__fol_wasm_high", "__fol_wasm_high_signed"]);
                    }
                    "div" => {
                        called.insert("__fol_wasm_divide");
                    }
                    _ => {}
                }
            }
            FunctionItem::Data(DataItem::U8(0xf3)) => {
                called.insert("__fol_wasm_fill");
            }
            FunctionItem::Data(DataItem::U8(0x64)) => {
                named.insert("__fol_wasm_thread");
            }
            _ => {}
        }
    }
    (called, named)
}

fn size_of(item: &DataItem, at: u64) -> u64 {
    match item {
        DataItem::Label { .. } => 0,
        DataItem::Align(to) => at.next_multiple_of((*to).max(1)) - at,
        DataItem::Bytes(bytes) => bytes.len() as u64,
        DataItem::U8(_) => 1,
        DataItem::U16(_) => 2,
        DataItem::U32(_) => 4,
        DataItem::U64(_) => 8,
        DataItem::Zero(count) => *count as u64,
        DataItem::Ascii(text) => text.len() as u64,
    }
}

fn write_item(item: &DataItem, at: u64, out: &mut Vec<u8>) {
    match item {
        DataItem::Bytes(bytes) => out.extend(bytes),
        DataItem::U8(value) => out.push(*value),
        DataItem::U16(value) => out.extend(value.to_le_bytes()),
        DataItem::U32(value) => out.extend(value.to_le_bytes()),
        DataItem::U64(value) => out.extend(value.to_le_bytes()),
        DataItem::Ascii(text) => out.extend(text.as_bytes()),
        other => out.resize(out.len() + size_of(other, at) as usize, 0),
    }
}

/// The bytes of data by their places, the places of symbols, and the ends of what
/// never changes and of all.
type Placed = (Vec<(u64, Vec<u8>)>, HashMap<String, u64>, u64, u64);

/// Places the data of modules and returns its bytes, its symbols and its ends.
fn place_data(modules: &[&Module], used: &HashSet<(usize, usize)>, start: u64) -> Placed {
    let mut at = start;
    let mut parts: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut places = HashMap::default();
    let order = [SectionKind::Rodata, SectionKind::Data, SectionKind::Bss];
    let mut constants = start;
    for kind in order {
        for (number, module) in modules.iter().enumerate() {
            for (part, section) in module.sections.iter().enumerate() {
                if section.kind != kind || !used.contains(&(number, part)) {
                    continue;
                }
                at = at.next_multiple_of(section.align.max(16));
                let first = at;
                let mut bytes = Vec::new();
                for item in &section.data {
                    if let DataItem::Label { name, .. } = item {
                        places.insert(name.clone(), at);
                    }
                    if kind != SectionKind::Bss {
                        write_item(item, at, &mut bytes);
                    }
                    at += size_of(item, at);
                }
                while bytes.last() == Some(&0) {
                    bytes.pop();
                }
                if bytes.is_empty() {
                    continue;
                }
                match parts.last_mut() {
                    Some((from, last)) if first - (*from + last.len() as u64) < 16 => {
                        last.resize((first - *from) as usize, 0);
                        last.extend(bytes);
                    }
                    _ => parts.push((first, bytes)),
                }
            }
        }
        if kind == SectionKind::Rodata {
            at = at.next_multiple_of(16);
            constants = at;
        }
    }
    (parts, places, constants, at)
}

/// The modules of a program and what they define.
#[derive(Default)]
struct Known<'a> {
    modules: Vec<&'a Module>,
    texts: HashMap<&'a str, &'a Function>,
    /// The module and the section of each piece of data.
    sections: HashMap<&'a str, (usize, usize)>,
    loaded: HashSet<usize>,
    /// The module of each function.
    owners: HashMap<&'a str, usize>,
}

impl<'a> Known<'a> {
    fn add(&mut self, module: &'a Module) {
        let number = self.modules.len();
        for (part, section) in module.sections.iter().enumerate() {
            for function in &section.functions {
                self.texts.entry(&function.name).or_insert(function);
                self.owners.entry(&function.name).or_insert(number);
            }
            for item in &section.data {
                if let DataItem::Label { name, .. } = item {
                    self.sections.entry(name).or_insert((number, part));
                }
            }
        }
        self.modules.push(module);
    }

    /// Takes in the module of the runtime that defines a name, if none has yet.
    fn require(&mut self, library: &'a Library, name: &str) -> Result<(), String> {
        if self.texts.contains_key(name) || self.sections.contains_key(name) {
            return Ok(());
        }
        if let Some(part) = library.part_with(name) {
            if self.loaded.insert(part) {
                self.add(library.load(part)?);
            }
        }
        Ok(())
    }
}

/// Makes the file of a program.
pub fn link(input: Input<'_>) -> Result<Vec<u8>, String> {
    Ok(build(input)?.write())
}

/// Makes the module of a program.
pub fn build(mut input: Input<'_>) -> Result<Output, String> {
    let width = input.width;
    for (name, module) in &mut input.modules {
        qualify(name, module);
    }
    let library = Library::get();
    let mut known = Known::default();
    for (_, module) in &input.modules {
        known.add(module);
    }
    let fixed_names: HashMap<&str, usize> = input
        .fixed
        .iter()
        .enumerate()
        .map(|(index, one)| (&*one.name, index))
        .collect();

    // What the exports reach.
    let mut found: BTreeSet<&str> = BTreeSet::new();
    let mut used_sections = HashSet::default();
    let mut used_fixed = BTreeSet::new();
    let mut with_address: BTreeSet<&str> = BTreeSet::new();
    let mut missing = BTreeSet::new();
    let mut pending: Vec<&str> = Vec::new();
    for public in &input.exports {
        pending.push(&public.symbol);
    }
    let entry_names: HashMap<&str, usize> = (0..)
        .zip(&input.entries)
        .map(|(index, one)| (one.name.as_str(), index))
        .collect();
    let mut used_entries: BTreeSet<usize> = BTreeSet::new();
    for name in &input.public {
        pending.push(name);
        used_entries.extend(entry_names.get(name.as_str()));
    }
    for place in &input.places {
        used_sections.extend(known.sections.get(place));
    }
    while let Some(name) = pending.pop() {
        if let Some(&index) = fixed_names.get(name) {
            used_fixed.insert(index);
            continue;
        }
        known.require(library, name)?;
        let Some((&name, &function)) = known.texts.get_key_value(name) else {
            missing.insert(name.to_string());
            continue;
        };
        if !found.insert(name) {
            continue;
        }
        let (called, named) = symbols_of(function);
        pending.extend(called);
        for name in named {
            if let Some(&index) = entry_names.get(name) {
                used_entries.insert(index);
                pending.push(name);
                continue;
            }
            known.require(library, name)?;
            match known.sections.get(name) {
                Some(&section) => {
                    used_sections.insert(section);
                }
                None => {
                    if let Some((&name, _)) = known.texts.get_key_value(name) {
                        with_address.insert(name);
                    }
                    pending.push(name);
                }
            }
        }
    }
    if !missing.is_empty() {
        let list: Vec<String> = missing.into_iter().collect();
        return Err(format!("nothing defines {}", list.join(", ")));
    }

    let start = match input.is_native {
        true => 0,
        false => LOWEST + input.stack,
    };
    let (data, places, constants, end) =
        place_data(&known.modules, &used_sections, start.next_multiple_of(16));
    let texts: Vec<Text<'_>> = found
        .iter()
        .map(|&name| Text {
            name,
            function: known.texts[name],
        })
        .collect();
    let fixed: Vec<Fixed> = {
        let mut kept: Vec<Fixed> = used_fixed
            .iter()
            .map(|&index| input.fixed[index].clone())
            .collect();
        // The functions of the host come first in a module.
        kept.sort_by_key(|one| !one.is_outside());
        kept
    };
    let mut names = Names {
        data: places,
        constants: input.is_native.then_some(constants),
        ..Names::default()
    };
    for (number, &index) in used_entries.iter().enumerate() {
        names
            .entries
            .insert(input.entries[index].name.clone(), number as i64);
    }
    let defined = texts.iter().map(|text| text.name);
    for (index, name) in defined
        .chain(fixed.iter().map(|one| &*one.name))
        .enumerate()
    {
        names.functions.insert(name.to_string(), index);
    }
    let addressed: Vec<usize> = with_address
        .iter()
        .map(|name| names.functions[*name])
        .collect();
    for (slot, &index) in addressed.iter().enumerate() {
        names.addresses.insert(index, slot as u32 + 1);
    }
    names.owners = texts.iter().map(|text| known.owners[text.name]).collect();
    names.thread = names.data.get("__fol_wasm_thread").copied().unwrap_or(0);
    names.place = names.data.get("__fol_wasm_place").copied();
    let own: HashSet<&str> = known.modules[0]
        .functions()
        .map(|one| one.name.as_str())
        .collect();
    names.runtime = names
        .functions
        .iter()
        .filter(|(name, _)| !own.contains(name.as_str()))
        .map(|(_, &index)| index)
        .collect();

    let (effects, callers, indirect) = all_effects(&texts, &fixed, &names, &addressed);
    let lifter = Lifter {
        names: &names,
        effects: &effects,
        indirect,
    };
    let mut lifts = Vec::new();
    let mut wrong: Vec<String> = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        let mut lift = lifter.lift(text.function, names.owners[index])?;
        lift.changes = effects[index].changes;
        // The runtime has a test for this.
        if cfg!(test) || names.owners[index] == 0 {
            wrong.extend(check(&lift, text.name, &texts, width));
        }
        lifts.push(lift);
    }

    if !wrong.is_empty() {
        return Err(wrong.join("; "));
    }
    let mut roots: Vec<(usize, Surface)> = input
        .exports
        .iter()
        .map(|public| {
            let mut surface = Surface::default();
            for &(var, ty) in &public.gives {
                surface.gives[usize::from(var)] = needed(var, ty);
            }
            (names.functions[&public.symbol], surface)
        })
        .collect();
    roots.extend(used_entries.iter().map(|&index| {
        let entry = &input.entries[index];
        (names.functions[&entry.name], crossing::asked(&entry.shape))
    }));
    let needs = Needs::of(&lifts, &fixed, &callers, &addressed, width, &roots);

    let mut signatures = Vec::new();
    for (index, surface) in needs.surfaces.iter().enumerate() {
        let wide = needs.blocks.get(index).map(|blocks| wide_registers(blocks));
        let types = |var: Var, need: Need| match &wide {
            Some(wide) if var < 16 => {
                if wide[usize::from(var)] {
                    Type::I64
                } else {
                    Type::I32
                }
            }
            _ => emit::type_of(var, need),
        };
        signatures.push(signature(surface, &types));
    }
    let indirect = signature(&needs.indirect, &emit::type_of);
    let imports = fixed.iter().filter(|one| one.is_outside()).count();
    let count = texts.len();
    let all = count + fixed.len();
    let mut numbers: Vec<u32> = (imports..imports + all)
        .map(|number| number as u32)
        .collect();
    let entry_numbers: Vec<u32> = (0..used_entries.len())
        .map(|number| (imports + all + number) as u32)
        .collect();
    // A processor calls what comes from outside without a step between.
    for (index, one) in fixed.iter().enumerate() {
        let is_plain = one.takes.len() <= 1 && matches!(one.work, Work::Import(..));
        if input.is_native && is_plain {
            numbers[count + index] = index as u32;
        }
    }
    let program = Program {
        needs: &needs,
        signatures: &signatures,
        numbers: &numbers,
        indirect: &indirect,
        width,
        is_native: input.is_native,
        fixed: fixed.len(),
        entries: &entry_numbers,
    };

    let mut output = Output {
        is_wide: width.is_wide,
        imports: Vec::new(),
        functions: Vec::new(),
        names: Vec::new(),
        signatures: vec![indirect.clone()],
        exports: Vec::new(),
        table: Vec::new(),
        first_address: 1,
        throws: false,
        pages: (end.div_ceil(PAGE), input.pages),
        ends: (constants, end),
        data,
    };
    for (index, text) in texts.iter().enumerate() {
        let body = function(&program, &lifts[index], index);
        output.functions.push((signatures[index].clone(), body));
        let is_entry = names.entries.contains_key(text.name);
        let suffix = if is_entry { " inside" } else { "" };
        output.names.push(format!("{}{suffix}", text.name));
    }
    for (index, one) in fixed.iter().enumerate() {
        let signature = signatures[count + index].clone();
        if let Some(shape) = &one.shape {
            output.imports.push(Import {
                module: String::new(),
                name: one.name.to_string(),
                signature: crossing::signature(shape),
            });
        }
        if let Work::Import(module, name) = one.work {
            output.imports.push(Import {
                module: module.to_string(),
                name: name.to_string(),
                signature: Signature {
                    params: one.takes.iter().map(|(_, kind)| kind.ty(width)).collect(),
                    results: one.gives.iter().map(|kind| kind.ty(width)).collect(),
                },
            });
        }
        output.throws |= matches!(one.work, Work::Attempt | Work::Leave);
        let body = native(one, &program, index as u32);
        output.functions.push((signature, body));
        let suffix = if input.is_native { " from outside" } else { "" };
        output.names.push(format!("{}{suffix}", one.name));
    }
    for (&index, &number) in used_entries.iter().zip(&entry_numbers) {
        let entry = &input.entries[index];
        let own = names.functions[&entry.name];
        let of = |needs, types: &[Type]| -> Vec<(Var, Type)> {
            let vars = registers(needs).map(|(var, _)| var);
            vars.zip(types.iter().copied()).collect()
        };
        let takes = of(&needs.surfaces[own].takes, &signatures[own].params);
        let gives = of(&needs.surfaces[own].gives, &signatures[own].results);
        let body = crossing::enter(entry, &takes, &gives, numbers[own]);
        output
            .functions
            .push((crossing::signature(&entry.shape), body));
        output.names.push(entry.name.clone());
        if input.public.contains(&entry.name) {
            let export = Export::Function(number);
            output.exports.push((entry.name.clone(), export));
        }
    }
    for &index in &addressed {
        if signatures[index] == indirect {
            output.table.push(numbers[index]);
            continue;
        }
        output.table.push((imports + output.functions.len()) as u32);
        output
            .functions
            .push((indirect.clone(), bridge(&program, index)));
        output
            .names
            .push(format!("{} by address", texts[index].name));
    }
    for public in &input.exports {
        let index = names.functions[&public.symbol];
        let body = enter(public, &program, index, start);
        let number = (imports + output.functions.len()) as u32;
        let signature = Signature {
            params: public.takes.iter().map(|(_, ty)| *ty).collect(),
            results: public.gives.iter().map(|(_, ty)| *ty).collect(),
        };
        output.functions.push((signature, body));
        output.names.push(format!("{} from outside", public.name));
        output
            .exports
            .push((public.name.clone(), Export::Function(number)));
    }
    for name in &input.places {
        let place = names.data.get(*name).copied().unwrap_or(0);
        let number = (imports + output.functions.len()) as u32;
        let mut code = Code::default();
        code.int(width.address(), place as i64);
        let signature = Signature {
            params: Vec::new(),
            results: vec![width.address()],
        };
        let body = Body {
            code,
            ..Body::default()
        };
        output.functions.push((signature, body));
        output.names.push((*name).to_string());
        output
            .exports
            .push(((*name).to_string(), Export::Function(number)));
    }
    output.exports.push(("memory".to_string(), Export::Memory));
    Ok(output)
}

/// The registers of whole numbers that functions take, in order.
const PARAMETERS: [Var; 6] = [RDI, RSI, RDX, RCX, 8, 9];

/// Tells where code relies on more than a call promises.
fn check(lift: &Lift, name: &str, texts: &[Text<'_>], width: Width) -> Vec<String> {
    let found = super::needs::undefined(lift, width).into_iter();
    let told = found.map(|(var, callee)| {
        let callee = match callee {
            Callee::Function(index) => texts.get(index).map_or("the host", |text| text.name),
            Callee::Address(_) => "an address",
        };
        format!("{name} reads register {var} after a call of {callee}")
    });
    let mut told: Vec<String> = told.collect();
    for block in &lift.blocks {
        for action in &block.actions {
            let Action::Call {
                callee: Callee::Function(callee),
                state,
                ..
            } = action
            else {
                continue;
            };
            let Some(callee) = texts.get(*callee) else {
                continue;
            };
            let params = callee.function.sig.params.iter();
            let declared = params
                .filter(|one| !matches!(one.ty, AbiType::F32 | AbiType::F64))
                .count();
            for var in PARAMETERS.into_iter().take(declared) {
                if let Node::Undefined(..) = lift.graph.node(state[usize::from(var)]) {
                    let to = callee.name;
                    told.push(format!("{name} leaves register {var} open for {to}"));
                }
            }
        }
    }
    told
}

/// The bits of a register that a type holds.
fn needed(var: Var, ty: Type) -> Need {
    let _ = var;
    match ty {
        Type::I32 | Type::V128 => super::graph::LOW,
        Type::I64 => super::graph::ALL,
        Type::F32 => 1,
        Type::F64 => 3,
    }
}

type AllEffects = (Vec<Effects>, Vec<BTreeSet<usize>>, Effects);

/// What each function changes, with all that it calls, and who calls it.
fn all_effects(
    texts: &[Text<'_>],
    fixed: &[Fixed],
    names: &Names,
    addressed: &[usize],
) -> AllEffects {
    let mut effects = Vec::new();
    let mut saves = Vec::new();
    let mut callers = vec![BTreeSet::new(); texts.len() + fixed.len()];
    let mut by_address = BTreeSet::new();
    for (index, text) in texts.iter().enumerate() {
        let (mut own, saved) = effects_of(text.function);
        own.changes &= !saved;
        effects.push(own);
        saves.push(saved);
        let (called, _) = symbols_of(text.function);
        for name in called {
            if let Some(&callee) = names.functions.get(name) {
                callers[callee].insert(index);
            }
        }
        let calls_address = text.function.items.iter().any(|item| match item {
            FunctionItem::Inst(inst) => {
                let is_call = inst.mnemonic == "call" || inst.mnemonic == "jmp";
                let target = inst.operands.first();
                is_call && matches!(target, Some(Operand::Reg(_) | Operand::Mem(_)))
            }
            _ => false,
        });
        if calls_address {
            by_address.insert(index);
        }
    }
    for one in fixed {
        let mut own = Effects {
            changes: u32::from(one.gives.is_some()) << RAX,
            ..Effects::default()
        };
        if let Some(shape) = &one.shape {
            let gives = crossing::surface(shape).gives;
            let gives = (0..gives.len()).filter(|&var| gives[var] != 0);
            own.changes = gives.fold(0, |all, var| all | 1 << var);
            own.stacked = crossing::stacked(shape);
        }
        effects.push(own);
    }
    for name in HELPER_NAMES {
        if let Some(&index) = names.functions.get(name) {
            effects[index].is_pure = true;
        }
    }
    let mut indirect = Effects::default();
    for &index in addressed {
        indirect.stacked = indirect.stacked.max(effects[index].stacked);
        indirect.pushed |= effects[index].pushed;
    }
    let mut pending: BTreeSet<usize> = (0..effects.len()).collect();
    while let Some(index) = pending.pop_last() {
        let changes = effects[index].changes;
        let mut spread = |to: usize, changes: u32, effects: &mut Vec<Effects>| {
            let new = effects[to].changes | (changes & !saves[to]);
            if new != effects[to].changes {
                effects[to].changes = new;
                pending.insert(to);
            }
        };
        // Those that call helpers see no register change, and those that call the
        // system see one.
        let name = texts.get(index).map_or("", |text| text.name);
        let seen = match name {
            _ if HELPER_NAMES.contains(&name) => 0,
            _ if is_system_call(name) => changes & 1 << RAX,
            _ => changes,
        };
        for &caller in &callers[index] {
            spread(caller, seen, &mut effects);
        }
        if addressed.contains(&index) && changes & !indirect.changes != 0 {
            indirect.changes |= changes;
            for &one in by_address.iter().chain(addressed) {
                spread(one, indirect.changes, &mut effects);
            }
        }
    }
    (effects, callers, indirect)
}

/// A function that the host calls: it gives the stack to the function it stands for.
fn enter(public: &Public, program: &Program<'_>, index: usize, stack: u64) -> Body {
    let mut code = Code::default();
    let surface = &program.needs.surfaces[index];
    let signature = &program.signatures[index];
    for ((var, _), &to) in registers(&surface.takes).zip(&signature.params) {
        let given = public.takes.iter().position(|(one, _)| *one == var);
        match given {
            _ if var == RSP => code.int(to, stack as i64 - 8),
            Some(at) => {
                code.get(at as u32);
                emit::convert(&mut code, public.takes[at].1, to);
            }
            None => emit::zero(&mut code, to),
        }
    }
    code.call(program.numbers[index]);
    let mut locals = Vec::new();
    let base = public.takes.len() as u32;
    let results: Vec<(Var, Type)> = registers(&surface.gives)
        .zip(&signature.results)
        .map(|((var, _), &ty)| (var, ty))
        .collect();
    locals.extend(results.iter().map(|(_, ty)| *ty));
    for at in (0..results.len()).rev() {
        code.set(base + at as u32);
    }
    for (var, to) in &public.gives {
        if let Some(at) = results.iter().position(|(one, _)| one == var) {
            code.get(base + at as u32);
            emit::convert(&mut code, results[at].1, *to);
        } else {
            emit::zero(&mut code, *to);
        }
    }
    Body {
        locals,
        code,
        ..Body::default()
    }
}

/// The code of a function that is not translated.
fn native(one: &Fixed, program: &Program<'_>, import: u32) -> Body {
    let mut code = Code::default();
    let width = program.width;
    let position = |var: Var| {
        let mut takes: Vec<Var> = one.takes.iter().map(|(var, _)| *var).collect();
        takes.sort_unstable();
        takes.iter().position(|&one| one == var).unwrap_or(0) as u32
    };
    match one.work {
        Work::Import(..) => {
            for (var, _) in &one.takes {
                code.get(position(*var));
            }
            code.call(import);
        }
        Work::C => {
            let index = program.numbers.len() - program.fixed + import as usize;
            let surface = &program.needs.surfaces[index];
            let of = |needs, types: &[Type]| -> Vec<(Var, Type)> {
                let vars = registers(needs).map(|(var, _)| var);
                vars.zip(types.iter().copied()).collect()
            };
            let signature = &program.signatures[index];
            let takes = of(&surface.takes, &signature.params);
            let gives = of(&surface.gives, &signature.results);
            let shape = one.shape.as_deref().cloned().unwrap_or_default();
            return crossing::leave(&shape, &takes, &gives, import);
        }
        Work::Leave => code.throw(),
        #[cfg(test)]
        Work::Stop => code.unreachable(),
        Work::MemorySize => {
            code.memory_size();
            emit::convert(&mut code, width.address(), Type::I64);
        }
        Work::MemoryGrow => {
            code.get(position(RDI));
            code.memory_grow();
            if !width.is_wide {
                code.op(Op::EXTEND_S);
            }
        }
        Work::Attempt => {
            code.block();
            code.try_table();
            let indirect = &program.needs.indirect;
            for ((var, _), &ty) in registers(&indirect.takes).zip(&program.indirect.params) {
                let from = match var {
                    RDI => Some((RSI, Type::I64)),
                    RSP => Some((RSP, width.address())),
                    _ => None,
                };
                match from {
                    Some((from, own)) => {
                        code.get(position(from));
                        emit::convert(&mut code, own, ty);
                    }
                    None => emit::zero(&mut code, ty),
                }
            }
            code.get(position(RDI));
            code.call_indirect(0);
            for _ in &program.indirect.results {
                code.discard();
            }
            code.int(Type::I32, 1);
            code.return_();
            code.end();
            code.end();
            code.int(Type::I32, 0);
        }
    }
    Body {
        code,
        ..Body::default()
    }
}

/// Lifts a function on its own, taking every symbol for one that exists.
#[cfg(test)]
pub fn try_lift(function: &Function) -> Result<(), String> {
    let (called, named) = symbols_of(function);
    let mut names = Names::default();
    for name in called.into_iter().chain(HELPER_NAMES) {
        let count = names.functions.len();
        names.functions.entry(name.to_string()).or_insert(count);
    }
    names.data = named.iter().map(|name| (name.to_string(), 4096)).collect();
    let effects = vec![Effects::default(); names.functions.len()];
    let lifter = Lifter {
        names: &names,
        effects: &effects,
        indirect: Effects::default(),
    };
    lifter.lift(function, 0).map(|_| ())
}
