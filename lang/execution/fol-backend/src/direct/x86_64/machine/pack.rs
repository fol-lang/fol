//! Works out neighbouring floating point results two at a time.

use super::code::{Arg, Block, Class, Code, Ins, Mem, Op, Val, NO_VAL};
use super::passes::{sweep, Places};
use fol_types::tables::HashMap;

/// Two values in one register.
#[derive(Clone, Copy)]
enum Pair {
    Same(Val),
    Joined(Val, Val),
    Load(Mem),
    Op(&'static str, usize, usize),
}

/// The pairs that a block needs, each with the place it can stand after.
struct Pairs<'a> {
    code: &'a Code,
    places: &'a Places,
    body: &'a [Ins],
    /// Where in the block each value is made.
    made: HashMap<Val, usize>,
    known: HashMap<(Val, Val), usize>,
    list: Vec<(Pair, usize)>,
}

/// Replaces pairs of stores and the operations before them where this leaves
/// less to do.
pub fn pack(code: &mut Code) -> bool {
    let places = Places::new(code);
    let mut reads = vec![0u32; code.values()];
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        ins.each_use(|val| {
            if val != NO_VAL {
                reads[val as usize] += 1;
            }
        });
    }
    let mut changed = false;
    for at in 0..code.blocks.len() {
        if let Some(body) = packed(code, &places, &reads, &code.blocks[at]) {
            let (body, count) = body;
            (0..count).for_each(|_| {
                code.fresh(Class::Xmm);
            });
            code.blocks[at].ins = body;
            changed = true;
        }
    }
    if changed {
        sweep(code);
    }
    changed
}

fn twin(name: &str) -> Option<&'static str> {
    Some(match name {
        "addsd" => "addpd",
        "subsd" => "subpd",
        "mulsd" => "mulpd",
        "divsd" => "divpd",
        _ => return None,
    })
}

fn follows(one: &Mem, two: &Mem) -> bool {
    let disp = one.disp + 8;
    *two == Mem { disp, ..*one }
}

/// The block with its pairs and the number of new values.
fn packed(code: &Code, places: &Places, reads: &[u32], block: &Block) -> Option<(Vec<Ins>, u32)> {
    let stores = seeds(code, places, block);
    if stores.is_empty() {
        return None;
    }
    let mut made = HashMap::default();
    for (at, ins) in block.ins.iter().enumerate() {
        ins.each_def(|val| {
            made.insert(val, at);
        });
    }
    let mut pairs = Pairs {
        code,
        places,
        body: &block.ins,
        made,
        known: HashMap::default(),
        list: Vec::new(),
    };
    let mut roots = Vec::new();
    for (low, high) in stores {
        let (Arg::Val(one), Arg::Val(two)) = (block.ins[low].args[1], block.ins[high].args[1])
        else {
            continue;
        };
        if matches!(pairs.shape(one, two), Some((Op::FAlu(_), _))) {
            roots.push((low, high, pairs.find(one, two)));
        }
    }
    let mut gone = vec![false; block.ins.len()];
    for &(low, high, _) in &roots {
        gone[low] = true;
        gone[high] = true;
    }
    pairs.drop_unread(&mut gone, reads);
    let less = gone.iter().filter(|gone| **gone).count();
    if less <= roots.len() + pairs.list.len() {
        return None;
    }
    Some((pairs.write(&gone, &roots), pairs.list.len() as u32))
}

/// Pairs of stores to neighbouring words that can happen at once.
fn seeds(code: &Code, places: &Places, block: &Block) -> Vec<(usize, usize)> {
    const FAR: usize = 64;
    let place = |at: usize| match (block.ins[at].op, block.ins[at].args) {
        (Op::Store, [Arg::Mem(mem), Arg::Val(val), _])
            if block.ins[at].bits == 64 && code.class(val) == Class::Xmm =>
        {
            Some(mem)
        }
        _ => None,
    };
    let mut taken = vec![false; block.ins.len()];
    let mut found = Vec::new();
    for first in 0..block.ins.len() {
        let Some(mem) = place(first).filter(|_| !taken[first]) else {
            continue;
        };
        for next in first + 1..block.ins.len().min(first + FAR) {
            let other = place(next).filter(|_| !taken[next]);
            let order = match other {
                Some(other) if follows(&mem, &other) => Some((first, next)),
                Some(other) if follows(&other, &mem) => Some((next, first)),
                _ => None,
            };
            if let Some(order) = order {
                taken[first] = true;
                taken[next] = true;
                found.push(order);
                break;
            }
            if places.touches(&block.ins[next], &mem, 64) {
                break;
            }
        }
    }
    found
}

impl Pairs<'_> {
    fn ins(&self, val: Val) -> Option<&Ins> {
        self.made.get(&val).map(|&at| &self.body[at])
    }

    /// What two values have in common, if a pair can work them out.
    fn shape(&self, one: Val, two: Val) -> Option<(Op, u16)> {
        let (first, second) = (self.ins(one)?, self.ins(two)?);
        if first.op != second.op || first.bits != 64 || second.bits != 64 || one == two {
            return None;
        }
        match (first.op, first.args, second.args) {
            (Op::FAlu(name), [Arg::Val(_), Arg::Val(_), _], [Arg::Val(_), Arg::Val(_), _]) => {
                twin(name)?;
            }
            (Op::Mov, [Arg::Mem(low), ..], [Arg::Mem(high), ..]) => {
                let (from, to) = (self.made[&one], self.made[&two]);
                let between = &self.body[from.min(to)..from.max(to)];
                let vector =
                    self.code.class(one) == Class::Xmm && self.code.class(two) == Class::Xmm;
                let changes = |ins: &Ins| {
                    ins.writes_memory()
                        && (self.places.touches(ins, &low, 64)
                            || self.places.touches(ins, &high, 64))
                };
                if !vector || !follows(&low, &high) || between.iter().any(changes) {
                    return None;
                }
            }
            _ => return None,
        }
        Some((first.op, 64))
    }

    /// The number of the pair of two values.
    fn find(&mut self, one: Val, two: Val) -> usize {
        if let Some(&at) = self.known.get(&(one, two)) {
            return at;
        }
        let place = |val: Val| self.made.get(&val).copied().unwrap_or(0);
        let after = place(one).max(place(two));
        let pair = match self.shape(one, two) {
            _ if one == two => Pair::Same(one),
            None => Pair::Joined(one, two),
            Some((Op::Mov, _)) => match self.body[place(one)].args[0] {
                Arg::Mem(mem) => Pair::Load(mem),
                _ => Pair::Joined(one, two),
            },
            Some((op, _)) => {
                let (first, second) = (self.body[place(one)].args, self.body[place(two)].args);
                match (op, first, second) {
                    (
                        Op::FAlu(name),
                        [Arg::Val(a), Arg::Val(b), _],
                        [Arg::Val(mut c), Arg::Val(mut d), _],
                    ) => {
                        let fits = |x: Val, y: Val| x == y || self.shape(x, y).is_some();
                        let swaps = matches!(name, "addsd" | "mulsd");
                        let straight = usize::from(fits(a, c)) + usize::from(fits(b, d));
                        let crossed = usize::from(fits(a, d)) + usize::from(fits(b, c));
                        if swaps && crossed > straight {
                            std::mem::swap(&mut c, &mut d);
                        }
                        let (left, right) = (self.find(a, c), self.find(b, d));
                        Pair::Op(twin(name).unwrap_or(name), left, right)
                    }
                    _ => Pair::Joined(one, two),
                }
            }
        };
        self.list.push((pair, after));
        self.known.insert((one, two), self.list.len() - 1);
        self.list.len() - 1
    }

    /// Marks what only the marked instructions need.
    fn drop_unread(&self, gone: &mut [bool], reads: &[u32]) {
        let mut left: HashMap<Val, u32> = HashMap::default();
        let mut use_of = |val: Val, change: i64| {
            let left = left.entry(val).or_insert(reads[val as usize]);
            *left = (i64::from(*left) + change) as u32;
            *left
        };
        for (pair, _) in &self.list {
            match *pair {
                Pair::Same(val) => {
                    use_of(val, 1);
                }
                Pair::Joined(one, two) => {
                    use_of(one, 1);
                    use_of(two, 1);
                }
                _ => {}
            }
        }
        for at in (0..self.body.len()).rev() {
            let ins = &self.body[at];
            let plain = ins.fixed.is_none() && ins.def != NO_VAL && !ins.has_effect();
            if gone[at] || plain && use_of(ins.def, 0) == 0 {
                gone[at] = true;
                ins.each_use(|val| {
                    if val != NO_VAL {
                        use_of(val, -1);
                    }
                });
            }
        }
    }

    fn write(&self, gone: &[bool], roots: &[(usize, usize, usize)]) -> Vec<Ins> {
        let first = self.code.values() as Val;
        let mut after: Vec<Vec<Ins>> = vec![Vec::new(); self.body.len()];
        for (at, &(pair, place)) in self.list.iter().enumerate() {
            let (op, one, two) = match pair {
                Pair::Same(val) => (Op::FAlu("unpcklpd"), Arg::Val(val), Arg::Val(val)),
                Pair::Joined(one, two) => (Op::FAlu("unpcklpd"), Arg::Val(one), Arg::Val(two)),
                Pair::Load(mem) => (Op::Mov, Arg::Mem(mem), Arg::None),
                Pair::Op(name, one, two) => {
                    let val = |at: usize| Arg::Val(first + at as Val);
                    (Op::FAlu(name), val(one), val(two))
                }
            };
            after[place].push(Ins::new(op, 128, first + at as Val, [one, two, Arg::None]));
        }
        for &(low, high, pair) in roots {
            let args = [
                self.body[low].args[0],
                Arg::Val(first + pair as Val),
                Arg::None,
            ];
            after[low.max(high)].push(Ins::new(Op::Store, 128, NO_VAL, args));
        }
        let phis = self.body.iter().take_while(|ins| ins.is_phi()).count();
        let mut out = Vec::with_capacity(self.body.len());
        let mut early = Vec::new();
        for (at, ins) in self.body.iter().enumerate() {
            if !gone[at] {
                out.push(ins.clone());
            }
            early.append(&mut after[at]);
            if at + 1 >= phis {
                out.append(&mut early);
            }
        }
        out
    }
}
