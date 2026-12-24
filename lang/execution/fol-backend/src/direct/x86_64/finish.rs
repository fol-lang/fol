//! Optimizes routines after all of them were emitted, some at the same time.

use super::instr::wrap_body;
use super::machine::{known_shape, optimize, CallNote, CallShape, Class, Frame, InlineBody, Kind};
use super::ModuleContext;
use asma::ir::{Function, FunctionItem};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

/// The body of a routine with all that the optimizer has to know about it.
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
    pub returns_into: bool,
    pub epilogue: String,
}

impl Unfinished {
    fn finish(self, inlines: &HashMap<String, InlineBody>) -> Vec<FunctionItem> {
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
            returns_into: self.returns_into,
            epilogue: &self.epilogue,
        };
        optimize(&self.name, &self.items, &frame)
            .unwrap_or_else(|_| wrap_body(&self.name, self.items, self.frame_size))
    }
}

/// Adds a helper that gets `general` addresses, and leaves its body unfinished
/// if the optimizer may read it.
pub fn add_helper(ctx: &mut ModuleContext<'_>, mut helper: Function, general: u8, returns: bool) {
    let shape = CallShape {
        general,
        vector: 0,
        returns: returns.then_some(Class::Gpr),
    };
    if ctx.optimizes {
        if let Some((items, epilogue)) = bare_body(&helper.items) {
            helper.items = Vec::new();
            ctx.unfinished.push(Unfinished {
                name: helper.name.clone(),
                items,
                frame_size: 0,
                locals: Vec::new(),
                notes: HashMap::new(),
                kinds: HashMap::new(),
                entry: shape,
                lent: 0,
                records: 0,
                returns_into: false,
                epilogue,
            });
        }
    }
    ctx.text.functions.push(helper);
}

/// The items between a prologue and an epilogue without a frame, and the label
/// of the epilogue.
fn bare_body(items: &[FunctionItem]) -> Option<(Vec<FunctionItem>, String)> {
    const ENTER: [&str; 4] = ["push", "mov", "push", "push"];
    const LEAVE: [&str; 4] = ["pop", "pop", "pop", "ret"];
    let are = |items: &[FunctionItem], names: [&str; 4]| {
        items
            .iter()
            .zip(names)
            .all(|(item, name)| matches!(item, FunctionItem::Inst(inst) if inst.mnemonic == name))
    };
    let (enter, rest) = items.split_at_checked(ENTER.len())?;
    let (rest, leave) = rest.split_at_checked(rest.len().checked_sub(LEAVE.len())?)?;
    let (last, body) = rest.split_last()?;
    match last {
        FunctionItem::Label { name, .. } if are(enter, ENTER) && are(leave, LEAVE) => {
            Some((body.to_vec(), name.clone()))
        }
        _ => None,
    }
}

/// Gives the routines that were left unfinished their bodies.
pub fn finish_routines(ctx: &mut ModuleContext<'_>) {
    const STACK: usize = 64 << 20;
    const MOST_THREADS: usize = 8;
    let mut left = std::mem::take(&mut ctx.unfinished);
    left.sort_by_key(|routine| std::cmp::Reverse(routine.items.len()));
    let work: Vec<_> = left.into_iter().map(|one| Mutex::new(Some(one))).collect();
    let next = AtomicUsize::new(0);
    let inlines = &ctx.inlines;
    let run = || {
        let mut done = Vec::new();
        while let Some(slot) = work.get(next.fetch_add(1, Ordering::Relaxed)) {
            let routine = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(routine) = routine {
                done.push((routine.name.clone(), routine.finish(inlines)));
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
