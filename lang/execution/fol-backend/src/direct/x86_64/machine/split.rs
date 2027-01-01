//! Copies records in the parts in which they were written, so that no copy has
//! to be put together from several stores.

use super::code::{Arg, Base, Class, Code, Ins, Mem, Op, Val, NO_VAL};
use super::passes::{escaped, is_vector_access};
use fol_types::tables::{HashMap, HashSet};

type Window = (u32, i64);

/// A load whose value is only stored somewhere else.
#[derive(Clone, Copy)]
struct Copy {
    block: u32,
    load: u32,
    store: u32,
}

/// What touches eight bytes of the frame.
#[derive(Default)]
struct Touched {
    /// The starts and lengths of the narrower accesses.
    parts: HashSet<(u8, u8)>,
    narrow_stores: bool,
    copied_from: bool,
    spoiled: bool,
}

/// The window that a wide access covers.
fn window(mem: &Mem) -> Option<Window> {
    match mem.base {
        Base::Object(object) if mem.index == NO_VAL => Some((object, mem.disp)),
        _ => None,
    }
}

/// Finds the values that are loaded only to be stored.
fn find_copies(code: &Code) -> Vec<Copy> {
    let mut uses = vec![0u32; code.values()];
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        ins.each_use(|val| {
            if val != NO_VAL {
                uses[val as usize] += 1;
            }
        });
    }
    let mut copies = Vec::new();
    for (at, block) in code.blocks.iter().enumerate() {
        let mut loads: HashMap<Val, u32> = HashMap::default();
        for (place, ins) in block.ins.iter().enumerate() {
            if let (Op::Mov, 64, Arg::Mem(_)) = (ins.op, ins.bits, ins.args[0]) {
                if uses[ins.def as usize] == 1 && code.class(ins.def) == Class::Gpr {
                    loads.insert(ins.def, place as u32);
                }
            }
            if let (Op::Store, 64, Arg::Val(val)) = (ins.op, ins.bits, ins.args[1]) {
                if let Some(&load) = loads.get(&val) {
                    copies.push(Copy {
                        block: at as u32,
                        load,
                        store: place as u32,
                    });
                }
            }
        }
    }
    copies
}

/// The parts of eight bytes that fit all accesses, if there are any.
fn parts_of(touched: &Touched) -> Option<Vec<(u8, u8)>> {
    const MOST_PARTS: usize = 4;
    let mut parts: Vec<(u8, u8)> = touched.parts.iter().copied().collect();
    parts.sort_unstable();
    let mut all = Vec::new();
    let mut at = 0;
    for part in parts.into_iter().chain([(8, 0)]) {
        if part.0 < at {
            return None;
        }
        while at < part.0 {
            let room = part.0 - at;
            let size = [4, 2, 1]
                .into_iter()
                .find(|&size| at % size == 0 && size <= room)?;
            all.push((at, size));
            at += size;
        }
        if part.1 > 0 {
            all.push(part);
            at += part.1;
        }
    }
    (at == 8 && all.len() <= MOST_PARTS).then_some(all)
}

/// Splits the wide copies from and to pieces of the frame that are written in
/// smaller parts.
pub fn copies(code: &mut Code) -> bool {
    const ROUNDS: usize = 4;
    let mut changed = false;
    for _ in 0..ROUNDS {
        if !split_once(code) {
            break;
        }
        changed = true;
    }
    changed
}

fn split_once(code: &mut Code) -> bool {
    let copies = find_copies(code);
    if copies.is_empty() {
        return false;
    }
    let mut private: Vec<bool> = escaped(code).into_iter().map(|away| !away).collect();
    for (object, private) in code.objects.iter().zip(&mut private) {
        *private &= object.pinned.is_none();
    }
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        for arg in &ins.args {
            if let Arg::Mem(Mem {
                base: Base::Object(object),
                index,
                ..
            }) = arg
            {
                private[*object as usize] &= *index == NO_VAL;
            }
        }
    }
    let copied: HashSet<(u32, u32)> = copies
        .iter()
        .flat_map(|copy| [(copy.block, copy.load), (copy.block, copy.store)])
        .collect();
    // The windows of all wide accesses first, then what lies in them.
    let mut windows: HashMap<Window, Touched> = HashMap::default();
    for copy in &copies {
        let body = &code.blocks[copy.block as usize].ins;
        for at in [copy.load, copy.store] {
            if let Arg::Mem(mem) = &body[at as usize].args[0] {
                if let Some(window) = window(mem).filter(|window| private[window.0 as usize]) {
                    windows.entry(window).or_default();
                }
            }
        }
    }
    for (at, block) in code.blocks.iter().enumerate() {
        for (place, ins) in block.ins.iter().enumerate() {
            for arg in &ins.args {
                let Arg::Mem(mem) = arg else { continue };
                let Some((object, disp)) = window(mem) else {
                    continue;
                };
                if !private[object as usize] {
                    continue;
                }
                let bytes = i64::from(ins.memory_bits() / 8);
                let vector = is_vector_access(code, ins);
                let is_copy = copied.contains(&(at as u32, place as u32));
                let splits = is_copy
                    || matches!((ins.op, ins.args[1]), (Op::Store, Arg::Imm(_))) && bytes == 8;
                for start in disp - 7..disp + bytes {
                    let Some(touched) = windows.get_mut(&(object, start)) else {
                        continue;
                    };
                    let off = disp - start;
                    if bytes == 8 && off == 0 && splits {
                        touched.copied_from |= is_copy && ins.op == Op::Mov;
                    } else if bytes < 8 && off >= 0 && off + bytes <= 8 && !vector {
                        touched.parts.insert((off as u8, bytes as u8));
                        touched.narrow_stores |= ins.op == Op::Store;
                    } else {
                        touched.spoiled = true;
                    }
                }
            }
        }
    }
    let splits: HashMap<Window, Vec<(u8, u8)>> = windows
        .into_iter()
        .filter(|(_, touched)| !touched.spoiled && touched.narrow_stores && touched.copied_from)
        .filter_map(|(window, touched)| Some((window, parts_of(&touched)?)))
        .collect();
    if splits.is_empty() {
        return false;
    }
    let parts_at = |code: &Code, block: u32, at: u32| match &code.blocks[block as usize].ins
        [at as usize]
        .args[0]
    {
        Arg::Mem(mem) => window(mem).and_then(|window| splits.get(&window)),
        _ => None,
    };
    let mut new: HashMap<(u32, u32), Vec<Ins>> = HashMap::default();
    for copy in &copies {
        let load = parts_at(code, copy.block, copy.load);
        let Some(parts) = load.or_else(|| parts_at(code, copy.block, copy.store)) else {
            continue;
        };
        for &(off, bytes) in parts {
            let bits = u16::from(bytes) * 8;
            let val = code.fresh(Class::Gpr);
            let body = &code.blocks[copy.block as usize].ins;
            let shifted = |mut arg: Arg| {
                if let Arg::Mem(mem) = &mut arg {
                    mem.disp += i64::from(off);
                }
                arg
            };
            let from = shifted(body[copy.load as usize].args[0]);
            let to = shifted(body[copy.store as usize].args[0]);
            let mut load = Ins::new(Op::Mov, 32, val, [from, Arg::None, Arg::None]);
            if bits < 32 {
                load.op = Op::Zext;
                load.from = bits;
            }
            let store = Ins::new(Op::Store, bits, NO_VAL, [to, Arg::Val(val), Arg::None]);
            new.entry((copy.block, copy.load)).or_default().push(load);
            new.entry((copy.block, copy.store)).or_default().push(store);
        }
    }
    for at in 0..code.blocks.len() as u32 {
        for place in 0..code.blocks[at as usize].ins.len() as u32 {
            let ins = &code.blocks[at as usize].ins[place as usize];
            let (Op::Store, 64, Arg::Imm(imm)) = (ins.op, ins.bits, ins.args[1]) else {
                continue;
            };
            let (Some(parts), Arg::Mem(mem)) = (parts_at(code, at, place), ins.args[0]) else {
                continue;
            };
            let stores = parts.iter().map(|&(off, bytes)| {
                let bits = u16::from(bytes) * 8;
                let value = imm >> (off * 8) & ((1i64 << bits) - 1);
                let value = value << (64 - bits) >> (64 - bits);
                let mut to = mem;
                to.disp += i64::from(off);
                let args = [Arg::Mem(to), Arg::Imm(value), Arg::None];
                Ins::new(Op::Store, bits, NO_VAL, args)
            });
            new.insert((at, place), stores.collect());
        }
    }
    for at in 0..code.blocks.len() as u32 {
        let body = std::mem::take(&mut code.blocks[at as usize].ins);
        let mut out = Vec::with_capacity(body.len());
        for (place, ins) in body.into_iter().enumerate() {
            match new.remove(&(at, place as u32)) {
                Some(parts) => out.extend(parts),
                None => out.push(ins),
            }
        }
        code.blocks[at as usize].ins = out;
    }
    true
}
