//! The values that the blocks of a function compute, as graphs.
//!
//! A general register is a number of 64 bits here and a vector register one of 128.
//! How many of these bits a program needs is found out later, and decides whether a
//! value becomes a narrow number, a float or a vector.

use super::encode::{Access, Op, Type};
use fol_types::tables::HashMap;

pub type Id = u32;
/// A register, a flag or a place of the frame that a function keeps in locals.
pub type Var = u16;

pub const RAX: Var = 0;
pub const RCX: Var = 1;
pub const RDX: Var = 2;
pub const RBX: Var = 3;
pub const RSP: Var = 4;
pub const RBP: Var = 5;
pub const RSI: Var = 6;
pub const RDI: Var = 7;
pub const VECTORS: Var = 16;
/// The registers, which functions pass to each other, come before all else.
pub const REGISTERS: usize = 32;
pub const FLAGS: Var = 32;
/// The first place of the frame.
pub const PLACES: Var = 37;

/// Which bits of a value are needed. For whole numbers these are the lowest byte,
/// the next one, the rest of 32 bits, and all above; for vectors 32, 32 and 64
/// bits.
pub type Need = u8;
pub const ALL: Need = 15;
pub const LOW: Need = 7;
pub const ABOVE: Need = 8;

pub fn is_vector(var: Var) -> bool {
    (VECTORS..VECTORS + 16).contains(&var)
}

pub fn is_small(var: Var) -> bool {
    (FLAGS..PLACES).contains(&var)
}

/// What an address that is no number starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Space {
    /// The data that never changes.
    Constants,
    /// All other data.
    Data,
    /// Functions that C calls, by number.
    Code,
    /// The frame of the function.
    Frame,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Node {
    /// What a variable holds when the block starts.
    Get(Var),
    /// What a register holds after the numbered action, a call that promises nothing
    /// about it.
    Undefined(u32, Var),
    Int32(i32),
    Int64(i64),
    Vector(u128),
    /// An address by its distance from a start that is known only later.
    Place(Space, i64),
    Un(Op, Id),
    Bin(Op, Id, Id),
    /// The first value if the condition holds, else the second.
    Select(Id, Id, Id),
    /// A register with its lowest 8 or 16 bits replaced.
    Insert(u8, Id, Id),
    /// A vector of one number with zeros above it.
    Alone(Id),
    /// A vector with its lowest number replaced.
    Replace(Id, Id),
    /// The lowest number of a vector in a type.
    Lowest(Type, Id),
    /// The upper 64 bits of a vector.
    Upper(Id),
    Shuffle([u8; 16], Id, Id),
    /// What the numbered action of the block loaded, a number of 64 bits, a float
    /// or a vector.
    Loaded(u32, Access),
    /// What the numbered action, a call, left in a register.
    Result(u32, Var),
}

/// What a call goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Callee {
    Function(usize),
    /// A function behind an address.
    Address(Id),
}

/// The values of all variables that a block has set.
pub type State = HashMap<Var, Id>;

pub enum Action {
    Load {
        access: Access,
        base: Id,
        offset: u64,
        result: Id,
    },
    Store {
        access: Access,
        base: Id,
        offset: u64,
        value: Id,
    },
    Call {
        callee: Callee,
        /// The registers at the call.
        state: Vec<Id>,
        /// Whether nothing but its results tells that it ran.
        is_pure: bool,
    },
    /// Copies or fills bytes: the target, the source or value, and the count.
    Copy(Id, Id, Id),
    Fill(Id, Id, Id),
}

pub enum End {
    Jump(usize),
    Branch(Id, usize, usize),
    /// Goes to the block that a value numbers.
    Switch(Id, Vec<usize>),
    Return,
    Stop,
}

/// A run of actions, which may read the graph's nodes of a range.
pub struct Block {
    pub nodes: std::ops::Range<Id>,
    pub actions: Vec<Action>,
    pub state: Vec<(Var, Id)>,
    pub end: End,
}

impl Block {
    pub fn successors(&self) -> Vec<usize> {
        match &self.end {
            End::Jump(to) => vec![*to],
            End::Branch(_, yes, no) => vec![*yes, *no],
            End::Switch(_, targets) => targets.clone(),
            End::Return | End::Stop => Vec::new(),
        }
    }
}

/// The nodes of a function, each after those that it uses.
#[derive(Default)]
pub struct Graph {
    pub nodes: Vec<Node>,
    known: HashMap<Node, Id>,
}

fn mask32(value: u32) -> i32 {
    value as i32
}

impl Graph {
    /// Forgets the nodes that later ones may share.
    pub fn start_block(&mut self) -> Id {
        self.known.clear();
        self.nodes.len() as Id
    }

    pub fn node(&self, id: Id) -> Node {
        self.nodes[id as usize]
    }

    pub fn add(&mut self, node: Node) -> Id {
        if let Some(&id) = self.known.get(&node) {
            return id;
        }
        let id = self.nodes.len() as Id;
        self.nodes.push(node);
        self.known.insert(node, id);
        id
    }

    pub fn get(&mut self, var: Var) -> Id {
        self.add(Node::Get(var))
    }

    pub fn int32(&mut self, value: i32) -> Id {
        self.add(Node::Int32(value))
    }

    pub fn int64(&mut self, value: i64) -> Id {
        self.add(Node::Int64(value))
    }

    pub fn constant(&self, id: Id) -> Option<i64> {
        match self.node(id) {
            Node::Int32(value) => Some(i64::from(value)),
            Node::Int64(value) => Some(value),
            _ => None,
        }
    }

    pub fn type_of(&self, id: Id) -> Type {
        match self.node(id) {
            Node::Get(var) | Node::Undefined(_, var) if is_vector(var) => Type::V128,
            Node::Get(var) if is_small(var) => Type::I32,
            Node::Undefined(..) => Type::I64,
            Node::Get(_) | Node::Int64(_) | Node::Insert(..) | Node::Upper(_) => Type::I64,
            Node::Place(..) => Type::I64,
            Node::Int32(_) => Type::I32,
            Node::Vector(_) | Node::Alone(_) | Node::Replace(..) | Node::Shuffle(..) => Type::V128,
            Node::Un(op, _) | Node::Bin(op, ..) => op.result(),
            Node::Select(_, a, _) => self.type_of(a),
            Node::Lowest(ty, _) => ty,
            Node::Loaded(_, Access::F32) => Type::F32,
            Node::Loaded(_, Access::F64) => Type::F64,
            Node::Loaded(_, Access::V128) => Type::V128,
            Node::Loaded(..) => Type::I64,
            Node::Result(_, var) if is_vector(var) => Type::V128,
            Node::Result(..) => Type::I64,
        }
    }

    /// The greatest value that a number of 32 bits may have, without a sign.
    fn limit(&self, id: Id) -> u32 {
        // How many operations deep the estimate looks.
        const DEPTH: usize = 6;
        self.limit_within(id, DEPTH)
    }

    fn limit_within(&self, id: Id, depth: usize) -> u32 {
        if depth == 0 {
            return u32::MAX;
        }
        match self.node(id) {
            Node::Int32(value) => value as u32,
            Node::Un(op, _) | Node::Bin(op, ..) if (0x45..=0x66).contains(&op.0) => 1,
            Node::Un(op, a) if op == Op::WRAP => match self.node(a) {
                Node::Un(op, a) if op == Op::EXTEND_U => self.limit_within(a, depth - 1),
                Node::Loaded(_, Access::Int(size @ 1..=2)) => (1 << (8 * size)) - 1,
                _ => u32::MAX,
            },
            Node::Bin(op, a, b) if op == Op::AND32 => self
                .limit_within(a, depth - 1)
                .min(self.limit_within(b, depth - 1)),
            Node::Bin(op, a, b) if op == Op::OR32 || op == Op::XOR32 => {
                let both = self.limit_within(a, depth - 1) | self.limit_within(b, depth - 1);
                u32::MAX.checked_shr(both.leading_zeros()).unwrap_or(0)
            }
            Node::Bin(op, a, b) if op == Op::SHR_U32 => match self.node(b) {
                Node::Int32(by) => self.limit_within(a, depth - 1) >> (by & 31),
                _ => u32::MAX,
            },
            Node::Select(_, a, b) => self
                .limit_within(a, depth - 1)
                .max(self.limit_within(b, depth - 1)),
            _ => u32::MAX,
        }
    }

    pub fn un(&mut self, op: Op, a: Id) -> Id {
        let node = self.node(a);
        match (op, node) {
            (Op::WRAP, Node::Int64(value)) => return self.int32(value as i32),
            (Op::WRAP, Node::Un(Op::EXTEND_U | Op::EXTEND_S, inner)) => return inner,
            (Op::EXTEND_U, Node::Int32(value)) => return self.int64(i64::from(value as u32)),
            (Op::EXTEND_S, Node::Int32(value)) => return self.int64(i64::from(value)),
            (Op::EXTEND8_32, Node::Int32(value)) => return self.int32(i32::from(value as i8)),
            (Op::EXTEND16_32, Node::Int32(value)) => return self.int32(i32::from(value as i16)),
            (Op::EXTEND8_32 | Op::EXTEND16_32, Node::Un(Op::WRAP, wide)) => {
                if let Node::Insert(size, _, value) = self.node(wide) {
                    if size == 2 || op == Op::EXTEND8_32 {
                        return self.un(op, value);
                    }
                }
            }
            (Op::EXTEND8_32, _) if self.limit(a) < 0x80 => return a,
            (Op::EXTEND16_32, _) if self.limit(a) < 0x8000 => return a,
            (Op::EXTEND8_32, Node::Bin(Op::AND32, inner, mask)) => {
                if self.constant(mask) == Some(0xff) {
                    return self.un(op, inner);
                }
            }
            (Op::EXTEND16_32, Node::Bin(Op::AND32, inner, mask)) => {
                if self.constant(mask) == Some(0xffff) {
                    return self.un(op, inner);
                }
            }
            (Op::EQZ32, Node::Int32(value)) => return self.int32(i32::from(value == 0)),
            (Op::EQZ64, Node::Int64(value)) => return self.int32(i32::from(value == 0)),
            (Op::EQZ32, _) => {
                if let Some(opposite) = self.opposite(a) {
                    return opposite;
                }
            }
            (Op::EQZ64, Node::Un(Op::EXTEND_U | Op::EXTEND_S, inner)) => {
                return self.un(Op::EQZ32, inner);
            }
            _ => {}
        }
        self.add(Node::Un(op, a))
    }

    /// The comparison that holds when another does not.
    fn opposite(&mut self, id: Id) -> Option<Id> {
        if let Node::Un(op, a) = self.node(id) {
            return match op {
                Op::EQZ32 if self.limit(a) <= 1 => Some(a),
                _ => None,
            };
        }
        let Node::Bin(op, a, b) = self.node(id) else {
            return None;
        };
        const PAIRS: [(Op, Op); 12] = [
            (Op::EQ32, Op::NE32),
            (Op::LT_S32, Op::GE_S32),
            (Op::LT_U32, Op::GE_U32),
            (Op::GT_S32, Op::LE_S32),
            (Op::GT_U32, Op::LE_U32),
            (Op::EQ64, Op::NE64),
            (Op::LT_S64, Op::GE_S64),
            (Op::LT_U64, Op::GE_U64),
            (Op::GT_S64, Op::LE_S64),
            (Op::GT_U64, Op::LE_U64),
            (Op::F64_EQ, Op::F64_NE),
            (Op::F32_EQ, Op::F32_NE),
        ];
        let other = PAIRS.iter().find_map(|&(one, two)| match op {
            _ if op == one => Some(two),
            _ if op == two => Some(one),
            _ => None,
        })?;
        Some(self.add(Node::Bin(other, a, b)))
    }

    pub fn bin(&mut self, op: Op, a: Id, b: Id) -> Id {
        use Op as O;
        let (left, right) = (self.constant(a), self.constant(b));
        if let (Some(x), Some(y)) = (left, right) {
            if let Some(value) = fold(op, x, y) {
                return match op.result() {
                    Type::I32 => self.int32(value as i32),
                    _ => self.int64(value),
                };
            }
        }
        // A constant goes second.
        let swaps = matches!(
            op,
            O::ADD32
                | O::ADD64
                | O::MUL32
                | O::MUL64
                | O::AND32
                | O::AND64
                | O::OR32
                | O::OR64
                | O::XOR32
                | O::XOR64
                | O::EQ32
                | O::EQ64
                | O::NE32
                | O::NE64
        );
        if left.is_some() && right.is_none() && swaps {
            return self.bin(op, b, a);
        }
        match (op, right) {
            (O::SUB64, Some(value)) => {
                let value = self.int64(value.wrapping_neg());
                return self.bin(O::ADD64, a, value);
            }
            (O::SUB32, Some(value)) => {
                let value = self.int32((value as i32).wrapping_neg());
                return self.bin(O::ADD32, a, value);
            }
            (O::ADD64 | O::OR64 | O::XOR64 | O::SHL64 | O::SHR_U64 | O::SHR_S64, Some(0))
            | (O::ADD32 | O::OR32 | O::XOR32 | O::SHL32 | O::SHR_U32 | O::SHR_S32, Some(0))
            | (O::MUL32 | O::MUL64, Some(1))
            | (O::AND32 | O::AND64, Some(-1)) => return a,
            (O::AND32 | O::MUL32, Some(0)) => return self.int32(0),
            (O::AND64 | O::MUL64, Some(0)) => return self.int64(0),
            (O::EQ32, Some(0)) => return self.un(O::EQZ32, a),
            (O::EQ64, Some(0)) => return self.un(O::EQZ64, a),
            (O::NE32, Some(0)) if self.limit(a) <= 1 => return a,
            (O::AND32, Some(mask)) => {
                let mask = mask as u32;
                // A mask of ones does nothing to a number that is small already.
                if mask & mask.wrapping_add(1) == 0 && self.limit(a) <= mask {
                    return a;
                }
                if let Node::Bin(O::AND32, inner, other) = self.node(a) {
                    if let Some(other) = self.constant(other) {
                        let both = self.int32(mask32(other as u32 & mask));
                        return self.bin(O::AND32, inner, both);
                    }
                }
                if let Node::Un(O::WRAP, wide) = self.node(a) {
                    if let Node::Insert(size, _, value) = self.node(wide) {
                        if mask <= if size == 1 { 0xff } else { 0xffff } {
                            return self.bin(O::AND32, value, b);
                        }
                    }
                }
            }
            (O::ADD64 | O::ADD32, Some(value)) => {
                if let Node::Place(space, offset) = self.node(a) {
                    return self.add(Node::Place(space, offset.wrapping_add(value)));
                }
                if let Node::Bin(inner, base, other) = self.node(a) {
                    if let Some(other) = self.constant(other).filter(|_| inner == op) {
                        let sum = value.wrapping_add(other);
                        let sum = match op {
                            O::ADD64 => self.int64(sum),
                            _ => self.int32(sum as i32),
                        };
                        return self.bin(op, base, sum);
                    }
                }
            }
            (O::MUL64, Some(value)) if value.count_ones() == 1 => {
                let by = self.int64(i64::from(value.trailing_zeros()));
                return self.bin(O::SHL64, a, by);
            }
            (O::MUL32, Some(value)) if (value as u32).is_power_of_two() => {
                let by = self.int32((value as u32).trailing_zeros() as i32);
                return self.bin(O::SHL32, a, by);
            }
            _ => {}
        }
        if a == b {
            match op {
                O::SUB32 | O::XOR32 => return self.int32(0),
                O::SUB64 | O::XOR64 => return self.int64(0),
                O::V_XOR => return self.add(Node::Vector(0)),
                O::AND32 | O::OR32 | O::AND64 | O::OR64 | O::V_AND | O::V_OR => return a,
                _ => {}
            }
        }
        self.add(Node::Bin(op, a, b))
    }

    pub fn select(&mut self, condition: Id, yes: Id, no: Id) -> Id {
        match self.constant(condition) {
            Some(0) => no,
            Some(_) => yes,
            None if yes == no => yes,
            None => {
                if let Node::Un(Op::EQZ32, inner) = self.node(condition) {
                    return self.add(Node::Select(inner, no, yes));
                }
                self.add(Node::Select(condition, yes, no))
            }
        }
    }

    pub fn wrap(&mut self, a: Id) -> Id {
        self.un(Op::WRAP, a)
    }

    pub fn insert(&mut self, size: u8, into: Id, value: Id) -> Id {
        let into = match self.node(into) {
            Node::Insert(inner, under, _) if inner <= size => under,
            _ => into,
        };
        self.add(Node::Insert(size, into, value))
    }

    pub fn alone(&mut self, value: Id) -> Id {
        if self.type_of(value) == Type::I64 && self.constant(value) == Some(0) {
            return self.add(Node::Vector(0));
        }
        self.add(Node::Alone(value))
    }

    pub fn replace(&mut self, into: Id, value: Id) -> Id {
        self.add(Node::Replace(into, value))
    }

    pub fn lowest(&mut self, ty: Type, vector: Id) -> Id {
        let size = |ty| {
            if matches!(ty, Type::I32 | Type::F32) {
                4
            } else {
                8
            }
        };
        match self.node(vector) {
            Node::Alone(value) | Node::Replace(_, value) => {
                let own = self.type_of(value);
                if own == ty {
                    return value;
                }
                if size(own) == size(ty) {
                    return self.un(
                        match ty {
                            Type::I32 => Op::BITS32,
                            Type::I64 => Op::BITS64,
                            Type::F32 => Op::F32_BITS,
                            _ => Op::F64_BITS,
                        },
                        value,
                    );
                }
            }
            Node::Vector(value) if ty == Type::I64 => return self.int64(value as i64),
            Node::Vector(value) if ty == Type::I32 => return self.int32(value as i32),
            _ => {}
        }
        self.add(Node::Lowest(ty, vector))
    }

    /// Gives each value that a node uses, with the bits that it needs of it.
    pub fn uses(&self, id: Id, need: Need, mut take: impl FnMut(Id, Need)) {
        let every = |ty| match ty {
            Type::I64 => ALL,
            Type::I32 | Type::V128 => LOW,
            _ => 1,
        };
        match self.node(id) {
            Node::Get(_)
            | Node::Undefined(..)
            | Node::Int32(_)
            | Node::Int64(_)
            | Node::Vector(_)
            | Node::Place(..)
            | Node::Loaded(..)
            | Node::Result(..) => {}
            Node::Un(op, a) => take(
                a,
                match op {
                    Op::WRAP | Op::EXTEND_U => need & LOW,
                    Op::EXTEND_S => (need & LOW) | if need & ABOVE != 0 { 4 } else { 0 },
                    Op::EXTEND8_32 => 1,
                    Op::EXTEND16_32 => 3,
                    _ => every(op.operand()),
                },
            ),
            Node::Bin(op, a, b) => {
                let by = self.constant(b);
                let (x, y) = match op {
                    Op::ADD64 | Op::SUB64 | Op::MUL64 | Op::ADD32 | Op::SUB32 | Op::MUL32 => {
                        (below(need), below(need))
                    }
                    Op::AND64 | Op::AND32 => match by {
                        Some(mask) => (need & needed(mask as u64), need),
                        None => (need, need),
                    },
                    Op::OR64 | Op::XOR64 | Op::OR32 | Op::XOR32 => (need, need),
                    Op::SHL64 => match by {
                        Some(by) => (needed(bits(need) >> (by & 63)), 1),
                        None => (below(need), 1),
                    },
                    Op::SHL32 => match by {
                        Some(by) => (needed(bits(need & LOW) >> (by & 31)), 1),
                        None => (below(need), 1),
                    },
                    Op::SHR_U64 => match by {
                        Some(by) => (needed(bits(need) << (by & 63)), 1),
                        None => (ALL, 1),
                    },
                    Op::SHR_U32 => match by {
                        Some(by) => (needed((bits(need & LOW) << (by & 31)) & 0xffff_ffff), 1),
                        None => (LOW, 1),
                    },
                    Op::V_AND | Op::V_OR | Op::V_XOR | Op::V_ANDNOT => (need, need),
                    Op::F64X2_ADD | Op::F64X2_SUB | Op::F64X2_MUL | Op::F64X2_DIV => {
                        (lanes(need), lanes(need))
                    }
                    Op::I16X8_SHL | Op::I16X8_SHR_U | Op::I32X4_SHR_S | Op::I64X2_SHR_U => {
                        (LOW, LOW)
                    }
                    _ => (every(op.operand()), every(op.operand())),
                };
                take(a, x);
                take(b, y);
            }
            Node::Select(condition, a, b) => {
                take(condition, LOW);
                take(a, need);
                take(b, need);
            }
            Node::Insert(size, into, value) => {
                let part = if size == 1 { 1 } else { 3 };
                take(into, need & !part);
                take(value, need & part);
            }
            Node::Alone(value) => {
                let ty = self.type_of(value);
                let part = if matches!(ty, Type::I32 | Type::F32) {
                    1
                } else {
                    3
                };
                take(value, if need & part != 0 { every(ty) } else { 0 });
            }
            Node::Replace(into, value) => {
                let ty = self.type_of(value);
                let part = if matches!(ty, Type::I32 | Type::F32) {
                    1
                } else {
                    3
                };
                take(into, need & !part);
                take(value, if need & part != 0 { every(ty) } else { 0 });
            }
            Node::Lowest(ty, vector) => {
                take(
                    vector,
                    if matches!(ty, Type::I32 | Type::F32) {
                        1
                    } else {
                        3
                    },
                );
            }
            Node::Upper(vector) => take(vector, 4),
            Node::Shuffle(lanes, a, b) => {
                let (mut x, mut y) = (0, 0);
                for (at, &from) in lanes.iter().enumerate() {
                    if need & group(at) != 0 {
                        match from {
                            0..=15 => x |= group(usize::from(from)),
                            _ => y |= group(usize::from(from) - 16),
                        }
                    }
                }
                take(a, x);
                take(b, y);
            }
        }
    }
}

/// The part of a vector that a byte is in.
fn group(byte: usize) -> Need {
    match byte {
        0..=3 => 1,
        4..=7 => 2,
        _ => 4,
    }
}

fn lanes(need: Need) -> Need {
    (need & 4) | if need & 3 != 0 { 3 } else { 0 }
}

/// The needed bits and all below them, on which sums and products depend.
fn below(need: Need) -> Need {
    match need {
        0 => 0,
        _ => (2 << (7 - need.leading_zeros())) - 1,
    }
}

fn bits(need: Need) -> u64 {
    let parts = [0xff, 0xff00, 0xffff_0000, 0xffff_ffff_0000_0000];
    let parts = parts.iter().enumerate();
    parts
        .filter(|(at, _)| need & (1 << at) != 0)
        .fold(0, |all, (_, part)| all | part)
}

fn needed(bits: u64) -> Need {
    let parts = [0xff, 0xff00, 0xffff_0000, 0xffff_ffff_0000_0000];
    let parts = parts.iter().enumerate();
    parts
        .filter(|(_, &part)| bits & part != 0)
        .fold(0, |all, (at, _)| all | 1 << at)
}

/// The result of an operation on constants.
fn fold(op: Op, x: i64, y: i64) -> Option<i64> {
    let (a, b) = (x as i32, y as i32);
    let narrow = |value: i32| Some(i64::from(value));
    let truth = |value: bool| Some(i64::from(value));
    match op {
        Op::ADD64 => Some(x.wrapping_add(y)),
        Op::SUB64 => Some(x.wrapping_sub(y)),
        Op::MUL64 => Some(x.wrapping_mul(y)),
        Op::AND64 => Some(x & y),
        Op::OR64 => Some(x | y),
        Op::XOR64 => Some(x ^ y),
        Op::SHL64 => Some(x.wrapping_shl(y as u32)),
        Op::SHR_S64 => Some(x.wrapping_shr(y as u32)),
        Op::SHR_U64 => Some((x as u64).wrapping_shr(y as u32) as i64),
        Op::ADD32 => narrow(a.wrapping_add(b)),
        Op::SUB32 => narrow(a.wrapping_sub(b)),
        Op::MUL32 => narrow(a.wrapping_mul(b)),
        Op::AND32 => narrow(a & b),
        Op::OR32 => narrow(a | b),
        Op::XOR32 => narrow(a ^ b),
        Op::SHL32 => narrow(a.wrapping_shl(b as u32)),
        Op::SHR_S32 => narrow(a.wrapping_shr(b as u32)),
        Op::SHR_U32 => narrow((a as u32).wrapping_shr(b as u32) as i32),
        Op::EQ32 => truth(a == b),
        Op::NE32 => truth(a != b),
        Op::LT_S32 => truth(a < b),
        Op::LT_U32 => truth((a as u32) < b as u32),
        Op::GT_S32 => truth(a > b),
        Op::GT_U32 => truth(a as u32 > b as u32),
        Op::LE_S32 => truth(a <= b),
        Op::LE_U32 => truth(a as u32 <= b as u32),
        Op::GE_S32 => truth(a >= b),
        Op::GE_U32 => truth(a as u32 >= b as u32),
        Op::EQ64 => truth(x == y),
        Op::NE64 => truth(x != y),
        Op::LT_S64 => truth(x < y),
        Op::LT_U64 => truth((x as u64) < y as u64),
        Op::GT_S64 => truth(x > y),
        Op::GT_U64 => truth(x as u64 > y as u64),
        Op::LE_S64 => truth(x <= y),
        Op::LE_U64 => truth(x as u64 <= y as u64),
        Op::GE_S64 => truth(x >= y),
        Op::GE_U64 => truth(x as u64 >= y as u64),
        _ => None,
    }
}
