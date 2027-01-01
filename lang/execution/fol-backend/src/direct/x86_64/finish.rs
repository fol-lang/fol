//! Optimizes routines after all of them were emitted, some at the same time.

use super::super::translate::{boundary::CBoundary, fits};
use super::emit::RSP;
use super::instr::wrap_body;
use super::machine::{
    known_shape, optimize, Aim, CallNote, CallShape, Frame, InlineBody, Kind, Reach,
};
use super::{make_asma_function, ModuleContext};
use asma::ir::{Function, FunctionItem, Operand};
use fol_types::tables::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

/// The body of a routine with all that the optimizer has to know about it.
#[derive(Clone)]
pub struct Unfinished {
    pub name: String,
    pub items: Vec<FunctionItem>,
    pub frame_size: u64,
    pub locals: Vec<(i64, u64)>,
    pub notes: HashMap<usize, CallNote>,
    pub kinds: HashMap<usize, Kind>,
    pub entry: CallShape,
    pub lent: u32,
    pub records: u32,
    pub reaches: Vec<Reach>,
    pub returns_into: bool,
    pub epilogue: String,
}

impl Unfinished {
    /// Optimizes the body. A routine whose code is translated over `boundary`
    /// stays as it is if the better code cannot be.
    fn finish(
        self,
        inlines: &HashMap<String, InlineBody>,
        arch: asma::target::Arch,
        boundary: Option<&CBoundary>,
        aim: Aim,
    ) -> Vec<FunctionItem> {
        let frame = Frame {
            locals: self.locals,
            calls: &known_shape,
            inlines,
            notes: &self.notes,
            kinds: &self.kinds,
            entry: self.entry,
            returns: self.entry.returns,
            lent: self.lent,
            records: self.records,
            reaches: self.reaches,
            returns_into: self.returns_into,
            epilogue: &self.epilogue,
            aim,
        };
        if let Ok(items) = optimize(&self.name, &self.items, &frame) {
            let Some(boundary) = boundary else {
                return items;
            };
            let mut function = make_asma_function(self.name.clone(), false, items);
            if fits(arch, &function, boundary) {
                return std::mem::take(&mut function.items);
            }
        }
        wrap_body(&self.name, self.items, self.frame_size, aim == Aim::Small)
    }
}

/// Puts each routine behind the first one that calls it.
pub fn follow_calls(functions: &mut Vec<Function>) {
    let names = functions.iter().enumerate();
    let place: HashMap<String, usize> = names.map(|(at, one)| (one.name.clone(), at)).collect();
    let mut left: Vec<Option<Function>> = functions.drain(..).map(Some).collect();
    for start in 0..left.len() {
        let mut open = vec![start];
        while let Some(at) = open.pop() {
            let Some(function) = left[at].take() else {
                continue;
            };
            let called = function.items.iter().rev().filter_map(|item| match item {
                FunctionItem::Inst(inst) if matches!(&*inst.mnemonic, "call" | "jmp") => {
                    match inst.operands.first() {
                        Some(Operand::Symbol(symbol)) => place.get(&symbol.name).copied(),
                        _ => None,
                    }
                }
                _ => None,
            });
            open.extend(called);
            functions.push(function);
        }
    }
}

/// Adds a helper, and leaves its body unfinished if the optimizer may read it.
pub fn add_helper(ctx: &mut ModuleContext<'_>, mut helper: Function, entry: CallShape) {
    if ctx.optimizes {
        if let Some((items, frame_size, epilogue)) = bare_body(&helper.items) {
            const SAVED: i64 = 16;
            let frame = (-(SAVED + frame_size as i64), frame_size);
            helper.items = Vec::new();
            ctx.unfinished.push(Unfinished {
                name: helper.name.clone(),
                items,
                frame_size,
                locals: (frame_size > 0).then_some(frame).into_iter().collect(),
                notes: HashMap::default(),
                kinds: HashMap::default(),
                entry,
                lent: 0,
                records: 0,
                reaches: Vec::new(),
                returns_into: false,
                epilogue,
            });
        }
    }
    ctx.text.functions.push(helper);
}

/// The items between a prologue and an epilogue, the size of the frame, and the
/// label of the epilogue.
fn bare_body(items: &[FunctionItem]) -> Option<(Vec<FunctionItem>, u64, String)> {
    const ENTER: [&str; 4] = ["push", "mov", "push", "push"];
    const LEAVE: [&str; 4] = ["pop", "pop", "pop", "ret"];
    let are = |items: &[FunctionItem], names: [&str; 4]| {
        items
            .iter()
            .zip(names)
            .all(|(item, name)| matches!(item, FunctionItem::Inst(inst) if inst.mnemonic == name))
    };
    let moved = |item: &FunctionItem, name: &str| match item {
        FunctionItem::Inst(inst) if inst.mnemonic == name => match inst.operands.as_slice() {
            [Operand::Reg(reg), Operand::Imm(by)] if reg.id == RSP => u64::try_from(*by).ok(),
            _ => None,
        },
        _ => None,
    };
    let (enter, rest) = items.split_at_checked(ENTER.len())?;
    let (rest, leave) = rest.split_at_checked(rest.len().checked_sub(LEAVE.len())?)?;
    let (last, mut body) = rest.split_last()?;
    let mut label = last;
    let mut size = 0;
    if let Some(frame) = moved(last, "add") {
        (label, body) = body.split_last()?;
        let (first, inner) = body.split_first()?;
        size = moved(first, "sub").filter(|&taken| taken == frame)?;
        body = inner;
    }
    match label {
        FunctionItem::Label { name, .. } if are(enter, ENTER) && are(leave, LEAVE) => {
            Some((body.to_vec(), size, name.clone()))
        }
        _ => None,
    }
}

/// Gives the routines that were left unfinished their bodies.
pub fn finish_routines(ctx: &mut ModuleContext<'_>) {
    const STACK: usize = 64 << 20;
    const MOST_THREADS: usize = 16;
    let mut left = std::mem::take(&mut ctx.unfinished);
    left.sort_by_key(|routine| std::cmp::Reverse(routine.items.len()));
    let work: Vec<_> = left.into_iter().map(|one| Mutex::new(Some(one))).collect();
    let next = AtomicUsize::new(0);
    let inlines = &ctx.inlines;
    let boundary = (ctx.arch != asma::target::Arch::X86_64).then_some(&ctx.c_boundary);
    let aim = match ctx.plan.arch {
        _ if ctx.arch == asma::target::Arch::Riscv64 => Aim::Halves,
        _ if boundary.is_some() => Aim::Processor,
        fol_types::TargetArch::Wasm => Aim::Module,
        fol_types::TargetArch::ThumbV7em => Aim::Small,
        _ => Aim::Machine,
    };
    let run = || {
        let mut done = Vec::new();
        while let Some(slot) = work.get(next.fetch_add(1, Ordering::Relaxed)) {
            let routine = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(routine) = routine {
                done.push((
                    routine.name.clone(),
                    routine.finish(inlines, ctx.arch, boundary, aim),
                ));
            }
        }
        done
    };
    let count = std::thread::available_parallelism().map_or(1, usize::from);
    let count = count.min(MOST_THREADS).min(work.len());
    let mut bodies: HashMap<String, Vec<FunctionItem>> = std::thread::scope(|scope| {
        let start = |_| {
            let thread = std::thread::Builder::new().stack_size(STACK);
            thread.spawn_scoped(scope, run).ok()
        };
        let threads: Vec<_> = (1..count).filter_map(start).collect();
        let mut bodies: HashMap<_, _> = run().into_iter().collect();
        for thread in threads {
            match thread.join() {
                Ok(done) => bodies.extend(done),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        bodies
    });
    for function in &mut ctx.text.functions {
        if let Some(items) = bodies.remove(&function.name) {
            function.items = items;
        }
    }
}
