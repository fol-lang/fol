//! Tells apart addresses by what the memory that they lead to holds.

use super::code::{Alu, Arg, Base, Code, Ins, Mem, Op, Val, NO_VAL};
use crate::direct::x86_64::emit::RDI;
use fol_types::tables::HashMap;

/// What the emitter knows about an access to the memory.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Kind {
    #[default]
    Unknown,
    /// It touches the address, length or room of a vector.
    Head(Shape),
    /// It loads the number of elements of a vector.
    Count(Shape),
    /// It loads the address of the elements of a vector.
    Leads(Shape),
    /// It is a call that moves the elements of the vector at its first operand
    /// and changes no other memory than what describes them.
    Moves(Shape),
    /// It loads a truth value.
    Truth,
    /// The same as the ones above, where the program may not get to the load.
    EarlyCount(Shape),
    EarlyTruth,
}

impl Kind {
    /// The kind of a load that moves to where the program may not load.
    pub fn early(self) -> Self {
        match self {
            Self::Count(shape) => Self::EarlyCount(shape),
            Self::Truth => Self::EarlyTruth,
            kind => kind,
        }
    }

    /// The kind of an early load that others share, which may take what is
    /// there for something else.
    pub fn shared(self) -> Self {
        match self {
            Self::EarlyCount(shape) => Self::Head(shape),
            Self::EarlyTruth => Self::Unknown,
            kind => kind,
        }
    }

    pub fn is_truth(self) -> bool {
        matches!(self, Self::Truth | Self::EarlyTruth)
    }
}

/// What the elements of a vector are and how many bytes each one takes.
/// Vectors of different shapes never share a place.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shape(pub Region, pub u64);

/// Memory whose content has types that never change.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Region {
    /// The elements of a vector of numbers.
    Numbers,
    /// The elements of a vector of records that own nothing.
    Plain,
    /// Any other record or container.
    Records,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Known {
    Open,
    In(Region),
    Nothing,
}

impl Known {
    /// What holds for a value that is one of two.
    fn meet(self, other: Self) -> Self {
        match (self, other) {
            (Self::Open, other) | (other, Self::Open) => other,
            (one, two) if one == two => one,
            _ => Self::Nothing,
        }
    }

    /// What holds for the sum of an address and a distance.
    fn plus(self, other: Self) -> Self {
        match (self, other) {
            (Self::In(_), Self::In(_)) => Self::Nothing,
            (Self::In(region), _) | (_, Self::In(region)) => Self::In(region),
            (Self::Nothing, Self::Nothing) => Self::Nothing,
            _ => Self::Open,
        }
    }
}

pub struct Regions {
    of: Vec<Known>,
    heads: HashMap<Mem, Shape>,
    /// The places whose addresses values are.
    named: HashMap<Val, Mem>,
}

impl Regions {
    pub fn new(code: &Code) -> Self {
        let mut regions = Self {
            of: vec![Known::Open; code.values()],
            heads: HashMap::default(),
            named: HashMap::default(),
        };
        let body = || code.blocks.iter().flat_map(|block| &block.ins);
        if body().all(|ins| ins.kind == Kind::Unknown || ins.kind.is_truth()) && code.records == 0 {
            regions.of.fill(Known::Nothing);
            return regions;
        }
        for ins in body() {
            let place = ins.args.iter().find_map(|arg| match arg {
                Arg::Mem(mem) => Some(*mem),
                _ => None,
            });
            match (ins.op, ins.kind, place) {
                (Op::Lea, _, Some(mem)) if ins.bits == 64 => {
                    regions.named.insert(ins.def, mem);
                }
                (
                    _,
                    Kind::Head(shape)
                    | Kind::Count(shape)
                    | Kind::EarlyCount(shape)
                    | Kind::Leads(shape),
                    Some(mem),
                ) => {
                    regions.heads.insert(mem, shape);
                }
                _ => {}
            }
        }
        while body().fold(false, |changed, ins| regions.follow(code, ins) | changed) {}
        regions
    }

    fn follow(&mut self, code: &Code, ins: &Ins) -> bool {
        let mut changed = false;
        let mut set = |of: &mut Vec<Known>, val: Val, new: Known| {
            let new = of[val as usize].meet(new);
            changed |= new != of[val as usize];
            of[val as usize] = new;
        };
        if ins.op == Op::Entry {
            for &(reg, val) in ins.fixed.iter().flat_map(|fixed| &fixed.defs) {
                let known = match reg < 16 && code.records >> reg & 1 != 0 {
                    true => Known::In(Region::Records),
                    false => Known::Nothing,
                };
                set(&mut self.of, val, known);
            }
            return changed;
        }
        let new = match (ins.op, ins.kind, ins.args) {
            (_, Kind::Leads(Shape(region, _)), _) => Known::In(region),
            (Op::Mov, _, [Arg::Val(from), ..]) if ins.bits == 64 => self.of[from as usize],
            (Op::Lea, _, [Arg::Mem(mem), ..]) if ins.bits == 64 => self.at(&mem),
            (Op::Alu(Alu::Add), _, [Arg::Val(one), Arg::Val(two), _]) if ins.bits == 64 => {
                self.of[one as usize].plus(self.of[two as usize])
            }
            (Op::Alu(Alu::Add), _, [Arg::Val(one), Arg::Imm(_), _]) if ins.bits == 64 => {
                self.of[one as usize]
            }
            (Op::Phi, ..) => {
                let mut known = Known::Open;
                ins.each_use(|val| {
                    known = known.meet(match val {
                        NO_VAL => Known::Nothing,
                        val => self.of[val as usize],
                    });
                });
                known
            }
            _ => Known::Nothing,
        };
        ins.each_def(|val| set(&mut self.of, val, new));
        changed
    }

    fn at(&self, mem: &Mem) -> Known {
        let base = match mem.base {
            Base::Val(val) => self.of[val as usize],
            _ => Known::Nothing,
        };
        match mem.index {
            NO_VAL => base,
            index => base.plus(self.of[index as usize]),
        }
    }

    /// What describes the vector whose elements a call moves, if the call does
    /// nothing else to the memory.
    pub fn moved(&self, call: &Ins) -> Option<(Mem, Shape)> {
        let (Kind::Moves(shape), Some(fixed)) = (call.kind, &call.fixed) else {
            return None;
        };
        let &(_, val) = fixed.uses.iter().find(|&&(reg, _)| reg == u16::from(RDI))?;
        let itself = Mem {
            base: Base::Val(val),
            index: NO_VAL,
            scale: 1,
            disp: 0,
        };
        Some((self.named.get(&val).copied().unwrap_or(itself), shape))
    }

    /// Whether a place describes a vector of another shape or holds elements.
    pub fn is_beside(&self, mem: &Mem, shape: Shape) -> bool {
        match self.heads.get(mem) {
            Some(head) => *head != shape,
            None => matches!(self.at(mem), Known::In(Region::Numbers | Region::Plain)),
        }
    }

    /// Whether two accesses touch memory of different kinds.
    pub fn are_apart(&self, one: &Mem, two: &Mem) -> bool {
        let is_known = |known| matches!(known, Known::In(Region::Numbers | Region::Plain));
        let outside = |mem: &Mem| {
            matches!(mem.base, Base::Object(_) | Base::Symbol(_)) || self.heads.contains_key(mem)
        };
        if let (Some(one), Some(two)) = (self.heads.get(one), self.heads.get(two)) {
            return one != two;
        }
        let (first, second) = (self.at(one), self.at(two));
        match (first, second) {
            (Known::In(Region::Numbers), Known::In(other))
            | (Known::In(other), Known::In(Region::Numbers)) => other != Region::Numbers,
            _ => is_known(first) && outside(two) || is_known(second) && outside(one),
        }
    }
}
