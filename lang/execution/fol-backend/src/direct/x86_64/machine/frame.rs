//! Removes what nobody reads from the frame.

use super::code::{Arg, Base, Code, Ins, Op, NO_VAL};
use super::ssa::{Order, Rows};

/// What an instruction does with some words of the frame.
enum Touch {
    Reads,
    Writes,
    /// Writes a part of a word.
    Stains,
    /// Lets other code reach them.
    Shows,
}

/// The words of the frame that the code can tell apart.
struct Words {
    /// The first word of each piece of the frame, if it is looked at.
    first: Vec<Option<usize>>,
    sizes: Vec<usize>,
    count: usize,
}

impl Words {
    fn new(code: &Code) -> Self {
        const LARGEST: u64 = 1024;
        const MOST: usize = 8192;
        let mut words = Self {
            first: Vec::with_capacity(code.objects.len()),
            sizes: Vec::with_capacity(code.objects.len()),
            count: 0,
        };
        for object in &code.objects {
            let size = object.size.div_ceil(8) as usize;
            let own = object.pinned.is_none() && !object.incoming && object.size <= LARGEST;
            let fits = own && words.count + size <= MOST;
            words.first.push(fits.then_some(words.count));
            words.sizes.push(size);
            words.count += if fits { size } else { 0 };
        }
        words
    }

    /// Tells which words an instruction touches.
    fn each(&self, ins: &Ins, mut seen: impl FnMut(Touch, std::ops::Range<usize>)) {
        for (at, arg) in ins.args.iter().enumerate() {
            let Arg::Mem(mem) = arg else { continue };
            let Base::Object(object) = mem.base else {
                continue;
            };
            let Some(first) = self.first[object as usize] else {
                continue;
            };
            let size = self.sizes[object as usize];
            let bytes = i64::from(ins.memory_bits() / 8).max(1);
            let end = (mem.disp + bytes + 7).div_euclid(8);
            let is_known = mem.index == NO_VAL && mem.disp >= 0 && end <= size as i64;
            let stores = ins.op == Op::Store && at == 0;
            let touch = match (ins.op, stores) {
                (Op::Lea, _) => Touch::Shows,
                (_, false) => Touch::Reads,
                _ if is_known && mem.disp % 8 == 0 && bytes % 8 == 0 => Touch::Writes,
                _ => Touch::Stains,
            };
            let range = match touch {
                Touch::Shows => 0..size,
                _ if is_known => (mem.disp / 8) as usize..end as usize,
                _ => 0..size,
            };
            seen(touch, first + range.start..first + range.end);
        }
    }
}

/// Removes the stores to the frame whose words are written again or never read
/// before the routine ends, with what only they needed.
pub fn drop_stores(code: &mut Code) {
    drop_dead(code);
    super::passes::sweep(code);
}

/// Removes such stores alone.
pub fn drop_dead(code: &mut Code) {
    let words = Words::new(code);
    if words.count == 0 {
        return;
    }
    let order = Order::new(code);
    let blocks = code.blocks.len();
    let new = || Rows::new(blocks, words.count);
    let (mut sets, mut needs, mut shows) = (new(), new(), new());
    for &block in &order.blocks {
        let row = block as usize;
        for ins in &code.blocks[row].ins {
            words.each(ins, |touch, range| {
                for word in range {
                    match touch {
                        Touch::Writes => sets.put(row, word),
                        Touch::Stains => {}
                        Touch::Reads | Touch::Shows => {
                            if !sets.has(row, word) {
                                needs.put(row, word);
                            }
                        }
                    }
                    if matches!(touch, Touch::Shows) {
                        shows.put(row, word);
                    }
                }
            });
        }
    }
    // Which words are read after each block, and which other code may reach
    // before it.
    let (mut live, mut shown) = (new(), new());
    let mut changed = true;
    while changed {
        changed = false;
        for &block in order.blocks.iter().rev() {
            for to in code.blocks[block as usize].term.targets() {
                changed |= live.join_live(block as usize, to as usize, &sets, &needs);
            }
        }
        for &block in &order.blocks {
            for &pred in &code.blocks[block as usize].preds {
                changed |= shown.add_row(block as usize, &shows, pred as usize, None);
                let known = shown.row(pred as usize).to_vec();
                changed |= shown.add(block as usize, &known);
            }
        }
    }
    let has = |bits: &[u64], word: usize| bits[word / 64] >> (word % 64) & 1 != 0;
    for &block in &order.blocks {
        let row = block as usize;
        let mut open = shown.row(row).to_vec();
        let mut hidden = Vec::with_capacity(code.blocks[row].ins.len());
        for ins in &code.blocks[row].ins {
            let mut apart = true;
            words.each(ins, |touch, range| {
                for word in range {
                    apart &= !has(&open, word);
                    if matches!(touch, Touch::Shows) {
                        open[word / 64] |= 1 << (word % 64);
                    }
                }
            });
            hidden.push(apart);
        }
        let mut wanted = live.row(row).to_vec();
        for (at, ins) in code.blocks[row].ins.iter_mut().enumerate().rev() {
            let (mut stores, mut read) = (false, false);
            words.each(ins, |touch, range| match touch {
                Touch::Writes | Touch::Stains => {
                    stores = true;
                    read |= range.into_iter().any(|word| has(&wanted, word));
                }
                _ => read = true,
            });
            if stores && !read && hidden[at] {
                ins.op = Op::Nop;
                ins.args = [Arg::None; 3];
                continue;
            }
            words.each(ins, |touch, range| {
                for word in range {
                    match touch {
                        Touch::Writes => wanted[word / 64] &= !(1 << (word % 64)),
                        Touch::Stains => {}
                        _ => wanted[word / 64] |= 1 << (word % 64),
                    }
                }
            });
        }
        code.blocks[row].ins.retain(|ins| ins.op != Op::Nop);
    }
}
