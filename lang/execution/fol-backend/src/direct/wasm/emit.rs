//! The code of functions from their graphs.

use super::encode::{Access, Body, Code, Op, Signature, Type};
use super::graph::{
    is_small, is_vector, Action, Block, Callee, End, Id, Need, Node, Space, Var, ABOVE, REGISTERS,
    RSP,
};
use super::lift::Lift;
use super::needs::{after, within, BlockNeeds, Calls, Needs, Registers, Surface};
use super::shape::Shape;
use super::Width;
use fol_types::tables::HashMap;

/// The type that holds the needed bits of a register.
pub fn type_of(var: Var, need: Need) -> Type {
    if is_small(var) {
        return Type::I32;
    }
    match need {
        _ if !is_vector(var) => {
            if need & ABOVE != 0 {
                Type::I64
            } else {
                Type::I32
            }
        }
        4.. => Type::V128,
        2.. => Type::F64,
        _ => Type::F32,
    }
}

/// The types of a function's registers, which its signature follows.
pub fn signature(surface: &Surface, types: &dyn Fn(Var, Need) -> Type) -> Signature {
    let list = |needs: &Registers, of: &dyn Fn(Var, Need) -> Type| {
        let needed = needs.iter().enumerate().filter(|(_, &need)| need != 0);
        needed
            .map(|(var, &need)| of(var as Var, need))
            .collect::<Vec<Type>>()
    };
    Signature {
        params: list(&surface.takes, types),
        results: list(&surface.gives, &type_of),
    }
}

pub fn registers(needs: &Registers) -> impl Iterator<Item = (Var, Need)> + '_ {
    let all = needs.iter().enumerate();
    all.filter(|(_, &need)| need != 0)
        .map(|(var, &need)| (var as Var, need))
}

/// What the code of a function needs to know of the program.
pub struct Program<'a> {
    pub needs: &'a Needs,
    pub signatures: &'a [Signature],
    /// The number of each function in the module.
    pub numbers: &'a [u32],
    pub indirect: &'a Signature,
    pub width: Width,
    /// Whether the code becomes that of a processor, with frames on its stack.
    pub is_native: bool,
    /// The numbers of the functions that C calls.
    pub entries: &'a [u32],
    /// How many of the functions are not translated.
    pub fixed: usize,
}

pub struct Known<'a>(pub &'a Needs);

impl Calls for Known<'_> {
    fn takes(&self, callee: &Callee) -> &Registers {
        match callee {
            Callee::Function(index) => &self.0.surfaces[*index].takes,
            Callee::Address(_) => &self.0.indirect.takes,
        }
    }

    fn give(&mut self, _: &Callee, _: Var, _: Need) {}
}

/// The type of each general register in a function: one that holds more than 32
/// bits somewhere is wide everywhere.
pub fn wide_registers(blocks: &[Vec<Need>]) -> Vec<bool> {
    let mut wide = vec![false; blocks.first().map_or(0, Vec::len)];
    for block in blocks {
        for (wide, need) in wide.iter_mut().zip(block) {
            *wide |= need & ABOVE != 0;
        }
    }
    wide
}

/// The operation on one number that an operation on pairs does for each.
fn single(op: Op) -> Option<Op> {
    Some(match op {
        Op::F64X2_ADD => Op::F64_ADD,
        Op::F64X2_SUB => Op::F64_SUB,
        Op::F64X2_MUL => Op::F64_MUL,
        Op::F64X2_DIV => Op::F64_DIV,
        Op::F64X2_SQRT => Op::F64_SQRT,
        _ => return None,
    })
}

enum Label {
    Block(usize),
    Loop(usize),
    If,
}

struct Writer<'a> {
    program: &'a Program<'a>,
    lift: &'a Lift,
    index: usize,
    wide: Vec<bool>,
    shape: Shape,
    code: Code,
    locals: Vec<Type>,
    params: usize,
    vars: HashMap<(Var, Type), u32>,
    labels: Vec<Label>,
    /// Locals for values within a block that are free again.
    free: HashMap<Type, Vec<u32>>,
    /// The state of the block at hand.
    number: usize,
    needs: BlockNeeds,
    /// The lowest place of the frame that the code names.
    lowest: Option<i64>,
    counts: Vec<u32>,
    places: Vec<Option<u32>>,
    used: Vec<(Type, u32)>,
}

/// Writes the code of a function.
pub fn function(program: &Program<'_>, lift: &Lift, index: usize) -> Body {
    let next: Vec<Vec<usize>> = lift.blocks.iter().map(Block::successors).collect();
    let switches = lift
        .blocks
        .iter()
        .filter(|block| matches!(block.end, End::Switch(..)));
    let switched: Vec<usize> = switches.flat_map(Block::successors).collect();
    let blocks = &program.needs.blocks[index];
    let mut writer = Writer {
        program,
        lift,
        index,
        wide: wide_registers(blocks),
        shape: Shape::of(&next, &switched),
        code: Code::default(),
        locals: Vec::new(),
        params: 0,
        vars: HashMap::default(),
        labels: Vec::new(),
        free: HashMap::default(),
        number: 0,
        needs: BlockNeeds {
            nodes: Vec::new(),
            first: 0,
        },
        counts: Vec::new(),
        places: Vec::new(),
        used: Vec::new(),
        lowest: None,
    };
    for (var, need) in registers(&program.needs.surfaces[index].takes) {
        let ty = writer.var_type(var, need);
        writer.vars.insert((var, ty), writer.params as u32);
        writer.params += 1;
    }
    let need = blocks[0][usize::from(RSP)];
    let has_stack = !program.is_native;
    if let Some(frame) = lift
        .frame
        .filter(|&frame| has_stack && frame > 0 && need != 0)
    {
        let ty = writer.var_type(RSP, need);
        let local = writer.local(RSP, ty);
        writer.code.get(local);
        writer.code.int(ty, -frame);
        writer.code.op(if ty == Type::I32 {
            Op::ADD32
        } else {
            Op::ADD64
        });
        writer.code.set(local);
    }
    writer.tree(0);
    writer.code.unreachable();
    let end = lift.frame.unwrap_or(0);
    let start = writer.lowest.map_or(end, |lowest| lowest & !7);
    Body {
        locals: writer.locals,
        code: writer.code,
        frame: start..end.max(start),
    }
}

impl Writer<'_> {
    fn var_type(&self, var: Var, need: Need) -> Type {
        if is_vector(var) || is_small(var) {
            type_of(var, need)
        } else if self.wide[usize::from(var)] {
            Type::I64
        } else {
            Type::I32
        }
    }

    fn new_local(&mut self, ty: Type) -> u32 {
        self.locals.push(ty);
        (self.params + self.locals.len() - 1) as u32
    }

    fn local(&mut self, var: Var, ty: Type) -> u32 {
        if let Some(&local) = self.vars.get(&(var, ty)) {
            return local;
        }
        let local = self.new_local(ty);
        self.vars.insert((var, ty), local);
        local
    }

    fn value_local(&mut self, ty: Type) -> u32 {
        let free = self.free.get_mut(&ty).and_then(Vec::pop);
        let local = free.unwrap_or_else(|| self.new_local(ty));
        self.used.push((ty, local));
        local
    }

    fn tree(&mut self, start: usize) {
        let mut next = Some(start);
        let depth = self.labels.len();
        while let Some(block) = next.take() {
            if self.shape.is_loop[block] {
                self.code.loop_();
                self.labels.push(Label::Loop(block));
            }
            let joined = self.shape.joined[block].clone();
            for &one in &joined {
                self.code.block();
                self.labels.push(Label::Block(one));
            }
            let inner = self.block(block);
            if joined.is_empty() {
                next = inner;
                continue;
            }
            if let Some(inner) = inner {
                self.tree(inner);
            }
            for (at, &one) in joined.iter().enumerate().rev() {
                self.labels.pop();
                self.code.end();
                if at == 0 {
                    next = Some(one);
                } else {
                    self.tree(one);
                }
            }
        }
        while self.labels.len() > depth {
            self.labels.pop();
            self.code.end();
        }
    }

    /// The label to leave for a block, unless its code follows here.
    fn way(&self, to: usize) -> Option<usize> {
        let is_back = self.shape.places[to] <= self.shape.places[self.number];
        if !is_back && !self.shape.is_join[to] {
            return None;
        }
        self.labels.iter().rev().position(|label| match label {
            Label::Block(block) => !is_back && *block == to,
            Label::Loop(block) => is_back && *block == to,
            Label::If => false,
        })
    }

    /// Goes to a block: by its label, or to the code that follows.
    fn go(&mut self, to: usize) -> Option<usize> {
        match self.way(to) {
            // The end of the block that is left here comes next.
            Some(0) if matches!(self.labels.last(), Some(Label::Block(_))) => None,
            Some(depth) => {
                self.code.br(depth);
                None
            }
            None => Some(to),
        }
    }

    /// Writes a block, and returns the one whose code is to follow.
    fn block(&mut self, number: usize) -> Option<usize> {
        self.number = number;
        let lift = self.lift;
        let block = &lift.blocks[number];
        self.actions(block);
        match &block.end {
            End::Jump(to) => {
                self.leave(block);
                self.go(*to)
            }
            End::Branch(test, yes, no) => {
                if self.program.is_native && self.is_apart(block, *test) {
                    self.set_variables(block);
                    self.value(*test, Type::I32);
                    self.release();
                } else {
                    self.value(*test, Type::I32);
                    self.leave(block);
                }
                let (one, two) = (self.way(*yes), self.way(*no));
                match (one, two) {
                    (Some(depth), _) => {
                        self.code.br_if(depth);
                        self.go(*no)
                    }
                    (None, Some(depth)) => {
                        self.code.op(Op::EQZ32);
                        self.code.br_if(depth);
                        Some(*yes)
                    }
                    (None, None) => {
                        self.code.if_();
                        self.labels.push(Label::If);
                        self.tree(*yes);
                        self.number = number;
                        self.labels.pop();
                        self.code.end();
                        Some(*no)
                    }
                }
            }
            End::Switch(selector, targets) => {
                self.value(*selector, Type::I32);
                self.leave(block);
                // Every target has a label, for the shape takes them for joins.
                let ways = targets.iter().filter_map(|&to| self.way(to));
                let ways: Vec<usize> = ways.collect();
                self.code.br_table(&ways);
                None
            }
            End::Return => {
                let gives = self.program.needs.surfaces[self.index].gives;
                for (var, need) in registers(&gives) {
                    let ty = type_of(var, need);
                    match block.state.iter().find(|(one, _)| *one == var) {
                        Some(&(_, value)) => self.value(value, ty),
                        None => self.unchanged(var, ty),
                    }
                }
                self.release();
                self.code.return_();
                None
            }
            End::Stop => {
                self.release();
                self.code.unreachable();
                None
            }
        }
    }

    /// The value of a variable that the block at hand leaves alone, in a type.
    fn unchanged(&mut self, var: Var, ty: Type) {
        let need = self.program.needs.blocks[self.index][self.number][usize::from(var)];
        let own = self.var_type(var, need);
        let local = self.local(var, own);
        self.code.get(local);
        self.convert(own, ty);
    }

    fn release(&mut self) {
        for (ty, local) in std::mem::take(&mut self.used) {
            self.free.entry(ty).or_default().push(local);
        }
    }

    /// Whether a value stays what it is when the block has set its variables.
    fn is_apart(&self, block: &Block, value: Id) -> bool {
        let graph = &self.lift.graph;
        let mut pending = vec![value];
        while let Some(id) = pending.pop() {
            if self.places[(id - self.needs.first) as usize].is_some() {
                continue;
            }
            match graph.node(id) {
                Node::Get(var) if block.state.iter().any(|(one, _)| *one == var) => return false,
                Node::Loaded(at, _) => {
                    if let Action::Load { base, .. } = &block.actions[at as usize] {
                        pending.push(*base);
                    }
                }
                _ => graph.uses(id, self.needs.of(id), |used, need| {
                    if need != 0 {
                        pending.push(used);
                    }
                }),
            }
        }
        true
    }

    /// Puts the values that later blocks need into the locals of their variables.
    fn leave(&mut self, block: &Block) {
        self.set_variables(block);
        self.release();
    }

    fn set_variables(&mut self, block: &Block) {
        let blocks = &self.program.needs.blocks[self.index];
        let mut targets: Vec<(u32, Type)> = Vec::new();
        for to in block.successors() {
            for (var, &need) in blocks[to].iter().enumerate() {
                if need == 0 {
                    continue;
                }
                let var = var as Var;
                let ty = self.var_type(var, need);
                let value = block.state.iter().find(|(one, _)| *one == var);
                let own = blocks[self.number][usize::from(var)];
                if value.is_none() && self.var_type(var, own) == ty {
                    continue;
                }
                let local = self.local(var, ty);
                if targets.contains(&(local, ty)) {
                    continue;
                }
                match value {
                    Some(&(_, value)) => self.value(value, ty),
                    None => self.unchanged(var, ty),
                }
                targets.push((local, ty));
            }
        }
        for (local, _) in targets.into_iter().rev() {
            self.code.set(local);
        }
    }

    /// Writes what a block does, but for how it ends.
    fn actions(&mut self, block: &Block) {
        let program = self.program;
        let all = &program.needs.blocks[self.index];
        let out = after(self.lift, all, self.number);
        let gives = &program.needs.surfaces[self.index].gives;
        let mut calls = Known(program.needs);
        self.needs = within(
            self.lift,
            self.number,
            &out,
            gives,
            program.width,
            &mut calls,
        );

        let first = block.nodes.start;
        let at = |id: Id| (id - first) as usize;
        let last = block.actions.len();
        let mut counts = vec![0_u32; block.nodes.len()];
        // The action that first needs a value.
        let mut firsts = vec![usize::MAX; block.nodes.len()];
        {
            let mut root = |id: Id, place: usize| {
                counts[at(id)] += 1;
                firsts[at(id)] = firsts[at(id)].min(place);
            };
            for &(var, value) in &block.state {
                let is_given = matches!(block.end, End::Return)
                    && usize::from(var) < REGISTERS
                    && gives[usize::from(var)] != 0;
                if out[usize::from(var)] != 0 || is_given {
                    root(value, last);
                }
            }
            if let End::Branch(test, ..) | End::Switch(test, _) = block.end {
                root(test, last);
            }
            for (place, action) in block.actions.iter().enumerate() {
                match action {
                    Action::Load { .. } => {}
                    Action::Store { base, value, .. } => {
                        root(*base, place);
                        root(*value, place);
                    }
                    Action::Call {
                        callee,
                        state,
                        is_pure,
                    } => {
                        if *is_pure && !self.is_called(block, place) {
                            continue;
                        }
                        for (var, _) in registers(calls.takes(callee)) {
                            root(state[usize::from(var)], place);
                        }
                        if let Callee::Address(id) = callee {
                            root(*id, place);
                        }
                    }
                    Action::Copy(a, b, c) | Action::Fill(a, b, c) => {
                        [a, b, c].into_iter().for_each(|id| root(*id, place));
                    }
                }
            }
        }
        let mut barriers = vec![0_usize; last + 2];
        for (place, action) in block.actions.iter().enumerate() {
            let is_barrier = match action {
                Action::Load { .. } => false,
                Action::Call { is_pure, .. } => !is_pure,
                _ => true,
            };
            barriers[place + 1] = barriers[place] + usize::from(is_barrier);
        }
        let mut is_early = vec![false; last];
        for id in block.nodes.clone().rev() {
            let need = self.needs.of(id);
            if need == 0 || counts[at(id)] == 0 {
                continue;
            }
            let place = firsts[at(id)];
            let mut root = |id: Id, place: usize| {
                counts[at(id)] += 1;
                firsts[at(id)] = firsts[at(id)].min(place);
            };
            match self.lift.graph.node(id) {
                Node::Loaded(from, _) => {
                    let from = from as usize;
                    let Action::Load { base, .. } = &block.actions[from] else {
                        continue;
                    };
                    let place = place.min(last);
                    let waits = barriers[place] == barriers[from + 1];
                    is_early[from] = !waits;
                    root(*base, if waits { place } else { from });
                }
                Node::Result(..) => {}
                _ => self.lift.graph.uses(id, need, |used, need| {
                    if need != 0 {
                        root(used, place);
                    }
                }),
            }
        }
        self.counts = counts;
        self.places = vec![None; block.nodes.len()];

        let address = program.width.address();
        for (place, action) in block.actions.iter().enumerate() {
            match action {
                Action::Load { result, .. } => {
                    if is_early[place] {
                        let ty = self.form(*result);
                        self.compute(*result, ty);
                        let local = self.value_local(ty);
                        self.code.set(local);
                        self.places[at(*result)] = Some(local);
                    }
                }
                Action::Store {
                    access,
                    base,
                    offset,
                    value,
                } => {
                    self.value(*base, address);
                    let ty = match access {
                        Access::Int(8) => Type::I64,
                        Access::Int(_) => {
                            if self.form(*value) == Type::I64 {
                                Type::I64
                            } else {
                                Type::I32
                            }
                        }
                        Access::F32 => Type::F32,
                        Access::F64 => Type::F64,
                        Access::V128 => Type::V128,
                    };
                    self.value(*value, ty);
                    self.code.store(*access, ty, *offset);
                }
                Action::Copy(to, from, count) => {
                    [to, from, count]
                        .into_iter()
                        .for_each(|id| self.value(*id, address));
                    self.code.memory_copy();
                }
                Action::Fill(to, value, count) => {
                    self.value(*to, address);
                    self.value(*value, Type::I32);
                    self.value(*count, address);
                    self.code.memory_fill();
                }
                Action::Call {
                    callee,
                    state,
                    is_pure,
                } => {
                    if !*is_pure || self.is_called(block, place) {
                        self.call(block, place, callee, state);
                    }
                }
            }
        }
    }

    /// Whether something needs a result of a call.
    fn is_called(&self, block: &Block, place: usize) -> bool {
        block.nodes.clone().any(|id| {
            self.needs.of(id) != 0
                && matches!(self.lift.graph.node(id), Node::Result(at, _) if at as usize == place)
        })
    }

    fn call(&mut self, block: &Block, place: usize, callee: &Callee, state: &[Id]) {
        let program = self.program;
        let (surface, signature) = match callee {
            Callee::Function(index) => {
                (&program.needs.surfaces[*index], &program.signatures[*index])
            }
            Callee::Address(_) => (&program.needs.indirect, program.indirect),
        };
        for ((var, _), &ty) in registers(&surface.takes).zip(&signature.params) {
            self.value(state[usize::from(var)], ty);
        }
        match callee {
            Callee::Function(index) => self.code.call(program.numbers[*index]),
            Callee::Address(at) => {
                self.value(*at, Type::I32);
                // The first signature of the module is that of these calls.
                self.code.call_indirect(0);
            }
        }
        let results: Vec<(Var, Need)> = registers(&surface.gives).collect();
        for (var, need) in results.into_iter().rev() {
            let ty = type_of(var, need);
            let node = block.nodes.clone().find(|&id| {
                self.lift.graph.node(id) == Node::Result(place as u32, var)
                    && self.needs.of(id) != 0
            });
            match node {
                Some(id) => {
                    let local = self.value_local(ty);
                    self.code.set(local);
                    self.places[(id - block.nodes.start) as usize] = Some(local);
                }
                None => self.code.discard(),
            }
        }
    }

    /// The type that a value takes for what is needed of it.
    fn form(&self, id: Id) -> Type {
        let graph = &self.lift.graph;
        let need = self.needs.of(id);
        let own = graph.type_of(id);
        let narrow = if need & ABOVE != 0 {
            Type::I64
        } else {
            Type::I32
        };
        match graph.node(id) {
            Node::Get(var) => {
                let all = self.program.needs.blocks[self.index][self.number][usize::from(var)];
                self.var_type(var, all)
            }
            Node::Result(at, var) => {
                let block = &self.lift.blocks[self.number];
                let Action::Call { callee, .. } = &block.actions[at as usize] else {
                    return own;
                };
                let needs = self.program.needs;
                let gives = match callee {
                    Callee::Function(index) => &needs.surfaces[*index].gives,
                    Callee::Address(_) => &needs.indirect.gives,
                };
                type_of(var, gives[usize::from(var)])
            }
            Node::Undefined(_, var) if var >= super::graph::VECTORS => {
                type_of(super::graph::VECTORS, need)
            }
            Node::Undefined(..) | Node::Int64(_) | Node::Insert(..) | Node::Place(..) => narrow,
            Node::Select(..) | Node::Loaded(..) if own == Type::I64 => narrow,
            // The upper number of a pair may count for nothing.
            Node::Un(op, _) | Node::Bin(op, ..) if need & 4 == 0 && single(op).is_some() => {
                Type::F64
            }
            Node::Un(Op::EXTEND_U | Op::EXTEND_S, _) => narrow,
            Node::Bin(
                Op::ADD64 | Op::SUB64 | Op::MUL64 | Op::AND64 | Op::OR64 | Op::XOR64,
                _,
                _,
            ) => narrow,
            Node::Bin(Op::SHL64, _, by) if graph.constant(by).is_some() => narrow,
            Node::Replace(_, value) => {
                let is_half = matches!(graph.type_of(value), Type::I32 | Type::F32);
                if is_half && need & 2 != 0 {
                    Type::V128
                } else {
                    type_of(super::graph::VECTORS, need)
                }
            }
            Node::Alone(_) | Node::Vector(_) => type_of(super::graph::VECTORS, need),
            Node::Select(..) | Node::Loaded(..) if own == Type::V128 => {
                type_of(super::graph::VECTORS, need)
            }
            _ => own,
        }
    }

    /// Puts a value on the stack in a type.
    fn value(&mut self, id: Id, ty: Type) {
        let at = (id - self.needs.first) as usize;
        if let Some(local) = self.places[at] {
            self.code.get(local);
            let own = self.form(id);
            self.convert(own, ty);
            return;
        }
        let node = self.lift.graph.node(id);
        if let Node::Int64(value) = node {
            self.code.int(ty, value);
            return;
        }
        let own = self.form(id);
        self.compute(id, own);
        let is_simple = matches!(node, Node::Get(_) | Node::Int32(_));
        if self.counts[at] > 1 && !is_simple {
            let local = self.value_local(own);
            self.code.tee(local);
            self.places[at] = Some(local);
        }
        self.convert(own, ty);
    }

    /// Turns the needed bits of a value into another type.
    fn convert(&mut self, from: Type, to: Type) {
        convert(&mut self.code, from, to);
    }

    /// The operation of 32 bits that gives the low half of one of 64.
    fn narrow(op: Op) -> Op {
        match op {
            Op::ADD64 => Op::ADD32,
            Op::SUB64 => Op::SUB32,
            Op::MUL64 => Op::MUL32,
            Op::AND64 => Op::AND32,
            Op::OR64 => Op::OR32,
            Op::XOR64 => Op::XOR32,
            Op::SHL64 => Op::SHL32,
            other => other,
        }
    }

    /// Computes a value in the type of its form.
    fn compute(&mut self, id: Id, ty: Type) {
        let lift = self.lift;
        let graph = &lift.graph;
        let need = self.needs.of(id);
        match graph.node(id) {
            Node::Get(var) => {
                let local = self.local(var, ty);
                self.code.get(local);
            }
            Node::Undefined(..) => zero(&mut self.code, ty),
            Node::Int32(value) => self.code.int(Type::I32, i64::from(value)),
            Node::Int64(value) => self.code.int(ty, value),
            Node::Place(space, offset) => {
                if space == Space::Frame {
                    self.lowest = Some(self.lowest.map_or(offset, |least| least.min(offset)));
                }
                match space {
                    Space::Code => self.code.function(self.program.entries[offset as usize]),
                    _ => self.code.address_of(space, offset),
                }
                self.convert(Type::I32, ty);
            }
            Node::Vector(value) => match ty {
                Type::V128 => self.code.vector(value),
                _ => {
                    self.code.int(Type::I64, value as i64);
                    self.convert(Type::I64, ty);
                }
            },
            Node::Un(Op::WRAP, a) => self.value(a, Type::I32),
            Node::Un(Op::EXTEND_U | Op::EXTEND_S, a) if ty == Type::I32 => self.value(a, ty),
            Node::Un(op, a) if ty == Type::F64 && single(op).is_some() => {
                self.value(a, ty);
                self.code.op(single(op).unwrap_or(op));
            }
            Node::Bin(op, a, b) if ty == Type::F64 && single(op).is_some() => {
                self.value(a, ty);
                self.value(b, ty);
                self.code.op(single(op).unwrap_or(op));
            }
            Node::Un(op, a) => {
                self.value(a, op.operand());
                self.code.op(op);
            }
            Node::Bin(
                op @ (Op::I16X8_SHL | Op::I16X8_SHR_U | Op::I32X4_SHR_S | Op::I64X2_SHR_U),
                a,
                by,
            ) => {
                self.value(a, Type::V128);
                self.value(by, Type::I32);
                self.code.op(op);
            }
            Node::Bin(op, a, b) if ty == Type::I32 && op.result() == Type::I64 => {
                let by = graph.constant(b);
                if op == Op::SHL64 && by.is_some_and(|by| by & 63 >= 32) {
                    // The count of its uses includes this one.
                    self.code.int(Type::I32, 0);
                    return;
                }
                self.value(a, Type::I32);
                self.value(b, Type::I32);
                self.code.op(Self::narrow(op));
            }
            Node::Bin(op, a, b) => {
                self.value(a, op.operand());
                self.value(b, op.operand());
                self.code.op(op);
            }
            Node::Select(test, a, b) => {
                self.value(a, ty);
                self.value(b, ty);
                self.value(test, Type::I32);
                self.code.select();
            }
            Node::Insert(size, into, value) => {
                let mask = if size == 1 { 0xff } else { 0xffff };
                let part = if size == 1 { 1 } else { 3 };
                if need & !part == 0 {
                    self.value(value, Type::I32);
                    self.convert(Type::I32, ty);
                    return;
                }
                let (and, or) = match ty {
                    Type::I64 => (Op::AND64, Op::OR64),
                    _ => (Op::AND32, Op::OR32),
                };
                self.value(into, ty);
                self.code.int(ty, !mask);
                self.code.op(and);
                if need & part != 0 {
                    self.value(value, Type::I32);
                    self.code.int(Type::I32, mask);
                    self.code.op(Op::AND32);
                    self.convert(Type::I32, ty);
                    self.code.op(or);
                }
            }
            Node::Alone(value) => {
                let own = graph.type_of(value);
                if ty != Type::V128 {
                    self.value(value, own);
                    self.convert(own, ty);
                    return;
                }
                self.code.vector(0);
                self.value(value, own);
                self.replace_lane(own);
            }
            Node::Replace(into, value) => {
                let own = graph.type_of(value);
                if ty != Type::V128 {
                    self.value(value, own);
                    self.convert(own, ty);
                    return;
                }
                self.value(into, Type::V128);
                let half = matches!(own, Type::I32 | Type::F32);
                if need & if half { 1 } else { 3 } != 0 {
                    self.value(value, own);
                    self.replace_lane(own);
                }
            }
            Node::Lowest(to, vector) => {
                let own = self.form(vector);
                self.value(vector, own);
                self.convert(own, to);
            }
            Node::Upper(vector) => {
                self.value(vector, Type::V128);
                self.code.lane(29, 1);
            }
            Node::Shuffle(lanes, a, b) => {
                self.value(a, Type::V128);
                self.value(b, Type::V128);
                self.code.shuffle(lanes);
            }
            Node::Loaded(at, access) => {
                let block = &lift.blocks[self.number];
                let Action::Load { base, offset, .. } = &block.actions[at as usize] else {
                    return;
                };
                self.value(*base, self.program.width.address());
                let access = match (access, ty) {
                    (Access::V128, Type::F64) => Access::F64,
                    (Access::V128, Type::F32) => Access::F32,
                    _ => access,
                };
                self.code.load(access, ty, *offset);
            }
            // The call has put it into a local.
            Node::Result(..) => self.code.unreachable(),
        }
    }

    fn replace_lane(&mut self, ty: Type) {
        let code = match ty {
            Type::I32 => 28,
            Type::I64 => 30,
            Type::F32 => 32,
            _ => 34,
        };
        self.code.lane(code, 0);
    }
}

/// A function in the place of one that has an address, with the signature that
/// calls through addresses have.
pub fn bridge(program: &Program<'_>, index: usize) -> Body {
    let mut code = Code::default();
    let own = &program.needs.surfaces[index];
    let all = &program.needs.indirect;
    let signature = &program.signatures[index];
    let mut params = registers(&all.takes)
        .zip(&program.indirect.params)
        .enumerate();
    for ((var, _), &to) in registers(&own.takes).zip(&signature.params) {
        let found = params.find(|(_, ((one, _), _))| *one == var);
        if let Some((local, (_, &from))) = found {
            code.get(local as u32);
            convert(&mut code, from, to);
        }
    }
    code.call(program.numbers[index]);
    let mut locals = Vec::new();
    let base = program.indirect.params.len() as u32;
    let results: Vec<(Var, Type)> = registers(&own.gives)
        .zip(&signature.results)
        .map(|((var, _), &ty)| (var, ty))
        .collect();
    for (at, (_, ty)) in results.iter().enumerate() {
        locals.push(*ty);
        let _ = at;
    }
    for at in (0..results.len()).rev() {
        code.set(base + at as u32);
    }
    for ((var, _), &to) in registers(&all.gives).zip(&program.indirect.results) {
        match results.iter().position(|(one, _)| *one == var) {
            Some(at) => {
                code.get(base + at as u32);
                convert(&mut code, results[at].1, to);
            }
            None => match registers(&all.takes).position(|(one, _)| one == var) {
                // What a function leaves alone the caller gets back.
                Some(at) => {
                    code.get(at as u32);
                    convert(&mut code, program.indirect.params[at], to);
                }
                None => zero(&mut code, to),
            },
        }
    }
    Body {
        locals,
        code,
        ..Body::default()
    }
}

/// Puts a zero of a type on the stack.
pub fn zero(code: &mut Code, ty: Type) {
    match ty {
        Type::I32 | Type::I64 => code.int(ty, 0),
        Type::V128 => code.vector(0),
        _ => {
            code.int(Type::I32, 0);
            convert(code, Type::I32, ty);
        }
    }
}

/// Turns a register from one type to another for the bits that both hold.
pub fn convert(code: &mut Code, from: Type, to: Type) {
    use Type::*;
    let ops: &[Op] = match (from, to) {
        _ if from == to => &[],
        (I64, I32) => &[Op::WRAP],
        (I32, I64) => &[Op::EXTEND_U],
        (I64, F64) => &[Op::F64_BITS],
        (F64, I64) => &[Op::BITS64],
        (I32, F32) => &[Op::F32_BITS],
        (F32, I32) => &[Op::BITS32],
        (I64, F32) => &[Op::WRAP, Op::F32_BITS],
        (F64, F32) => &[Op::BITS64, Op::WRAP, Op::F32_BITS],
        (F64, I32) => &[Op::BITS64, Op::WRAP],
        (I32, F64) => &[Op::EXTEND_U, Op::F64_BITS],
        (F32, F64) => &[Op::BITS32, Op::EXTEND_U, Op::F64_BITS],
        (F32, I64) => &[Op::BITS32, Op::EXTEND_U],
        (F64, _) => &[Op::F64X2_SPLAT],
        (F32, _) => &[Op::F32X4_SPLAT],
        (I32, _) => &[Op::F32_BITS, Op::F32X4_SPLAT],
        (I64, _) => &[Op::F64_BITS, Op::F64X2_SPLAT],
        (V128, _) => {
            code.lane(
                match to {
                    I32 => 27,
                    I64 => 29,
                    F32 => 31,
                    _ => 33,
                },
                0,
            );
            &[]
        }
    };
    ops.iter().for_each(|&op| code.op(op));
}
