//! Optimizes the code of a routine after it was emitted.

mod ahead;
#[cfg(test)]
mod aliasing;
mod alloc;
mod arms;
#[cfg(test)]
mod borders;
mod bounds;
mod bytes;
mod carry;
mod check;
#[cfg(test)]
mod choices;
mod code;
mod copies;
mod count;
mod divide;
mod early;
mod encode;
mod equal;
mod fold;
mod frame;
mod inline;
#[cfg(test)]
mod joins;
mod keep;
mod lanes;
mod multiply;
mod pack;
mod passes;
pub mod place;
mod recall;
mod region;
mod rounds;
mod select;
mod shape;
mod sieve;
mod sign;
mod split;
mod ssa;
mod table;
mod twins;
mod unite;
mod wide;

use super::super::layout::{ParamLoc, ReturnLoc, RoutineAbi};
use super::super::runtime_archive::runtime_sources;
use asma::ir::FunctionItem;
use code::decode;
pub use code::{Aim, CallShape, Class, Frame, Reach};
pub use encode::JUMP_TABLE;
pub use inline::InlineBody;
pub use place::{fill_borders, keep_borders};
pub use region::{Kind, Region, Shape};
use std::collections::HashMap;
use std::sync::OnceLock;

/// What the emitter knows about a call.
#[derive(Clone, Copy)]
pub struct CallNote {
    pub shape: CallShape,
    /// Bytes of arguments on the stack.
    pub stack: u64,
    /// Whether the callee leaves no copy of an address it gets.
    pub forgets: bool,
}

/// What a routine takes and returns in registers.
pub fn shape_of(abi: &RoutineAbi) -> CallShape {
    let mut shape = CallShape {
        general: u8::from(abi.has_sret),
        vector: 0,
        returns: match abi.return_loc {
            ReturnLoc::GprRax => Some(Class::Gpr),
            ReturnLoc::Xmm0 => Some(Class::Xmm),
            ReturnLoc::Void | ReturnLoc::Sret => None,
        },
    };
    for param in &abi.params {
        match param.loc {
            ParamLoc::RegGpr(at) => shape.general = shape.general.max(at + 1),
            ParamLoc::RegXmm(at) => shape.vector = shape.vector.max(at + 1),
            ParamLoc::StackArg(_) | ParamLoc::None => {}
        }
    }
    shape
}

/// What a runtime routine takes and returns, read from its declaration.
fn declared(line: &str) -> Option<(&str, CallShape)> {
    let rest = line.trim().strip_prefix(".export fn ")?;
    let (name, rest) = rest.split_once('(')?;
    let (params, rest) = rest.split_once(')')?;
    let is_float = |ty: &str| matches!(ty.trim(), "f32" | "f64");
    let mut shape = CallShape {
        general: 0,
        vector: 0,
        returns: None,
    };
    for param in params.split(',').filter(|param| !param.trim().is_empty()) {
        if is_float(param.split_once(':')?.1) {
            shape.vector += 1;
        } else {
            shape.general += 1;
        }
    }
    let returned = rest.trim().strip_prefix("->")?.trim();
    let returned = returned.trim_end_matches('{').trim();
    shape.returns = match returned {
        "void" => None,
        ty if is_float(ty) => Some(Class::Xmm),
        _ => Some(Class::Gpr),
    };
    Some((name, shape))
}

/// The shape of a call to a routine of the runtime.
pub fn runtime_shape(name: &str) -> Option<CallShape> {
    static SHAPES: OnceLock<HashMap<&'static str, CallShape>> = OnceLock::new();
    let shapes = SHAPES.get_or_init(|| {
        runtime_sources()
            .iter()
            .flat_map(|(_, source)| source.lines())
            .filter_map(declared)
            .collect()
    });
    shapes.get(name).copied()
}

/// The shape of a call to a routine that the backend makes for a type.
fn helper_shape(name: &str) -> Option<CallShape> {
    let general = match name.strip_prefix("__fol_")? {
        rest if rest.starts_with("drop_ty_") || rest.starts_with("inc_ty_") => 1,
        rest if rest.starts_with("clone_ty_") => 2,
        _ => return None,
    };
    Some(CallShape {
        general,
        vector: 0,
        returns: None,
    })
}

/// The shape of a call to a routine for one level of a recursive type. It may keep
/// the addresses that it gets until the outermost routine is done.
fn level_shape(name: &str) -> Option<CallShape> {
    let general = match name.strip_prefix("__fol_")? {
        rest if rest.starts_with("drop_level_") => 3,
        rest if rest.starts_with("clone_level_") => 4,
        _ => return None,
    };
    Some(CallShape {
        general,
        vector: 0,
        returns: None,
    })
}

/// Whether a routine that is no part of the program leaves no copy of an
/// address it gets.
pub fn forgets_addresses(name: &str) -> bool {
    const FORGET: [&str; 9] = [
        "fol_rt_vec_",
        "__fol_rt_vec_",
        "fol_rt_str_",
        "__fol_rt_str_",
        "fol_rt_panic",
        "fol_rt_free",
        "fol_rt_echo_",
        "fol_rt_clock_",
        "__fol_rt_move",
    ];
    helper_shape(name).is_some() || FORGET.iter().any(|start| name.starts_with(start))
}

/// The shape of a call by the name of its target.
pub fn known_shape(name: &str) -> Option<CallShape> {
    helper_shape(name)
        .or_else(|| level_shape(name))
        .or_else(|| runtime_shape(name))
}

/// Rewrites the body of a routine, or says why it has to stay as it is.
pub fn optimize(
    name: &str,
    items: &[FunctionItem],
    frame: &Frame<'_>,
) -> Result<Vec<FunctionItem>, String> {
    const ROUNDS: usize = 3;
    let mut code = decode(items, frame)?;
    let registers: Vec<code::Val> = (0..code::FIRST_VALUE).collect();
    ssa::rename(&mut code, &registers)?;
    passes::merge(&mut code);
    for _ in 0..ROUNDS {
        tidy(&mut code);
        let order = ssa::Order::new(&code);
        ssa::loops(&mut code, &order);
        split::copies(&mut code);
        if !passes::promote(&mut code)? {
            break;
        }
    }
    tidy(&mut code);
    passes::merge(&mut code);
    if divide::by_constants(&mut code) | bytes::turn(&mut code) {
        tidy(&mut code);
    }
    if divide::exactly(&mut code) {
        tidy(&mut code);
    }
    if equal::settle(&mut code) {
        tidy(&mut code);
        passes::merge(&mut code);
    }
    if sign::settle(&mut code) {
        tidy(&mut code);
        passes::merge(&mut code);
    }
    if wide::widen(&mut code)? {
        tidy(&mut code);
        passes::merge(&mut code);
    }
    const MOST_THREADED: usize = 16;
    const MOST_AHEAD: usize = 2;
    let most_threaded = match code.aim {
        Aim::Small => MOST_AHEAD,
        _ => MOST_THREADED,
    };
    for round in 0..most_threaded {
        let which = match round < MOST_AHEAD {
            true => shape::Copies::All,
            false => shape::Copies::Inside,
        };
        if !shape::thread(&mut code, which)? {
            break;
        }
        tidy(&mut code);
        passes::merge(&mut code);
    }
    if equal::settle(&mut code) {
        tidy(&mut code);
    }
    settle(&mut code, false);
    const MOST_AGAIN: usize = 3;
    for _ in 0..MOST_AGAIN {
        if !shape::thread(&mut code, shape::Copies::Settled)? {
            break;
        }
        tidy(&mut code);
        settle(&mut code, false);
    }
    if count::cancel(&mut code) {
        tidy(&mut code);
        passes::merge(&mut code);
    }
    const MOST_UNROLLED: usize = 24;
    for _ in 0..MOST_UNROLLED {
        if !shape::unroll(&mut code)? {
            break;
        }
        tidy(&mut code);
        passes::merge(&mut code);
        if passes::promote(&mut code)? {
            tidy(&mut code);
        }
        settle(&mut code, false);
    }
    if shape::double(&mut code)? {
        tidy(&mut code);
        passes::merge(&mut code);
        settle(&mut code, false);
    }
    if passes::hoist(&mut code) {
        tidy(&mut code);
    }
    if rounds::pair(&mut code)? {
        tidy(&mut code);
        passes::merge(&mut code);
        settle(&mut code, false);
        if passes::hoist(&mut code) {
            tidy(&mut code);
        }
    }
    const MOST_TESTS: usize = 6;
    for _ in 0..MOST_TESTS {
        if !ahead::tests(&mut code) {
            break;
        }
        passes::merge(&mut code);
        passes::hoist(&mut code);
        tidy(&mut code);
    }
    const MOST_CARRIED: usize = 2;
    for _ in 0..MOST_CARRIED {
        if !carry::carry(&mut code)? {
            break;
        }
        tidy(&mut code);
        passes::merge(&mut code);
    }
    select::lower_tested(&mut code);
    settle(&mut code, true);
    if multiply::by_constants(&mut code) {
        tidy(&mut code);
    }
    select::join_tests(&mut code);
    const MOST_CHOSEN: usize = 4;
    for _ in 0..MOST_CHOSEN {
        if !arms::choose(&mut code) {
            break;
        }
        passes::merge(&mut code);
        tidy(&mut code);
    }
    if unite::unite(&mut code) {
        passes::merge(&mut code);
        tidy(&mut code);
    }
    shape::part_exits(&mut code)?;
    passes::merge(&mut code);
    tidy(&mut code);
    sieve::sieve(&mut code);
    passes::merge(&mut code);
    passes::reuse(&mut code);
    passes::join_sums(&mut code);
    passes::sweep(&mut code);
    select::join_sets(&mut code);
    select::share_constants(&mut code);
    if matches!(code.aim, Aim::Machine | Aim::Module) {
        shape::search(&mut code);
    }
    if code.aim != Aim::Small && pack::pack(&mut code) {
        passes::hoist(&mut code);
    }
    if code.aim != Aim::Small && twins::join(&mut code) {
        passes::hoist(&mut code);
    }
    frame::drop_stores(&mut code);
    shape::sink_loads(&mut code);
    shape::sink_clears(&mut code);
    passes::pair(&mut code);
    divide::share_number(&mut code);
    shape::sink_results(&mut code);
    shape::sink(&mut code);
    fold::floats(&mut code);
    passes::sweep(&mut code);
    fold::loads(&mut code);
    shape::share_faults(&mut code);

    let order = ssa::Order::new(&code);
    ssa::loops(&mut code, &order);
    debug_assert!(ssa::is_sound(&code), "a pass broke the code");
    alloc::lower(&mut code);
    let order = ssa::Order::new(&code);
    let cold = alloc::cold(&code);
    let often = alloc::frequencies(&code, &order, &cold);
    let layout = encode::layout(&code, &order, &cold, &often);
    let slots = code.objects.len();
    let mut homes = alloc::allocate(&mut code, &layout, &often)?;
    debug_assert!(
        check::keeps_values(&code, &homes),
        "a register was given out twice"
    );
    keep::keep(&mut code, &mut homes, &often, slots);
    recall::recall(&mut code, &mut homes, slots);
    frame::drop_dead(&mut code);
    copies::forward(&mut code, &mut homes);
    encode::encode(&mut code, &homes, &layout, &often, name)
}

/// Drops the branches that never happen.
fn settle(code: &mut code::Code, last: bool) {
    if bounds::decide_branches(code, last) {
        passes::merge(code);
        tidy(code);
    }
    passes::merge(code);
}

/// Applies the simplifications until they find nothing more.
fn tidy(code: &mut code::Code) {
    const MOST: usize = 6;
    for _ in 0..MOST {
        let mut changed = passes::simplify(code);
        changed |= passes::narrow(code);
        changed |= passes::fuse(code);
        changed |= passes::reuse(code);
        passes::sweep(code);
        debug_assert!(ssa::is_sound(code), "a pass broke the code");
        if !changed {
            break;
        }
    }
}
