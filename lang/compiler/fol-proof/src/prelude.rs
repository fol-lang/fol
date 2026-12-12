//! The prelude: raw kernel declarations, then ghost modules proved with the
//! engine's own tactics, in the order of [`SOURCES`]. `width.sexp` is a
//! template, loaded once per integer width (see [`crate::widths`]).
//!
//! FOL name to kernel name: `nat` `Nat`, `big` `Int`, `int` `Int64`, `i8`
//! `Int8` (and each other width), `bol` `Bool`, `str` `String`, `chr`
//! `Char`, `lst` `List`, `par` `Prod`, `prp` `Prop`; `==` `Eq`, `and` `And`,
//! `or` `Or`, `not` `Not`, `<->` `Iff`, `exi` `Exists`, `true`/`false` in a
//! proposition `True`/`False`. The `std::logic` axioms are
//! `std.logic.propext`, `std.logic.quot_sound`, and `std.logic.choice`.

use fol_kernel::{Declaration, NameId};

use crate::engine::{kernel_limits, Engine, GlobalKind, DEFAULT_FUEL};
use crate::session::Session;

#[derive(Copy, Clone)]
enum Stage {
    Raw,
    Pre,
}

/// Prelude sources, in load order.
pub const SOURCES: &[(&str, &str)] = &[
    ("base.sexp", include_str!("prelude/base.sexp")),
    ("nat.sexp", include_str!("prelude/nat.sexp")),
    ("decide.sexp", include_str!("prelude/decide.sexp")),
    ("list.sexp", include_str!("prelude/list.sexp")),
    ("lin.sexp", include_str!("prelude/lin.sexp")),
    ("int.sexp", include_str!("prelude/int.sexp")),
    ("decide_int.sexp", include_str!("prelude/decide_int.sexp")),
    ("std.sexp", include_str!("prelude/std.sexp")),
    ("str.sexp", include_str!("prelude/str.sexp")),
    ("rel.sexp", include_str!("prelude/rel.sexp")),
    ("decide_str.sexp", include_str!("prelude/decide_str.sexp")),
    ("nat_div.sexp", include_str!("prelude/nat_div.sexp")),
    ("nat_lia.sexp", include_str!("prelude/nat_lia.sexp")),
    ("big_lin.sexp", include_str!("prelude/big_lin.sexp")),
    ("big_lia.sexp", include_str!("prelude/big_lia.sexp")),
    ("exec.sexp", include_str!("prelude/exec.sexp")),
    ("str_ops.sexp", include_str!("prelude/str_ops.sexp")),
    ("str_lemmas.sexp", include_str!("prelude/str_lemmas.sexp")),
    ("bit.sexp", include_str!("prelude/bit.sexp")),
    ("wf.sexp", include_str!("prelude/wf.sexp")),
    ("wf_nat.sexp", include_str!("prelude/wf_nat.sexp")),
    ("laws_bol.sexp", include_str!("prelude/laws_bol.sexp")),
    ("laws_nat.sexp", include_str!("prelude/laws_nat.sexp")),
    ("laws_big.sexp", include_str!("prelude/laws_big.sexp")),
    (WIDTH_TEMPLATE, include_str!("prelude/width.sexp")),
    ("laws_chr.sexp", include_str!("prelude/laws_chr.sexp")),
    ("laws_str.sexp", include_str!("prelude/laws_str.sexp")),
    ("inst.sexp", include_str!("prelude/inst.sexp")),
];

/// The source loaded once per integer width.
const WIDTH_TEMPLATE: &str = "width.sexp";

/// Standard instances, registered once their source has loaded.
const INSTANCES: &[(&str, &[&str])] = &[(
    "inst.sexp",
    &[
        "ord_nat", "ord_big", "ord_bol", "ord_chr", "ord_str", "eqs_nat", "eqs_big", "eqs_bol",
        "eqs_chr", "eqs_str",
    ],
)];

fn stage_of(name: &str) -> Stage {
    match name {
        "base.sexp" | "decide.sexp" | "decide_int.sexp" | "std.sexp" | "str.sexp"
        | "decide_str.sexp" => Stage::Raw,
        "exec.sexp" | "str_ops.sexp" | "wf.sexp" | "inst.sexp" | WIDTH_TEMPLATE => Stage::Raw,
        _ => Stage::Pre,
    }
}

/// One loaded source: its name, text, and the instances it declares.
pub struct Source {
    pub file: String,
    pub stage_file: &'static str,
    pub text: String,
    pub instances: Vec<String>,
}

/// Every source in load order, with the width template expanded for `pointer_width`.
pub fn sources_for(pointer_width: u16) -> Vec<Source> {
    let mut out = Vec::new();
    for &(file, text) in SOURCES {
        if file == WIDTH_TEMPLATE {
            for w in crate::widths::all_for(pointer_width) {
                out.push(Source {
                    file: format!("{file}[{}]", w.fol),
                    stage_file: file,
                    text: crate::widths::instantiate(text, &w),
                    instances: vec![format!("ord_{}", w.fol), format!("eqs_{}", w.fol)],
                });
            }
            continue;
        }
        let instances = INSTANCES
            .iter()
            .filter(|(src, _)| *src == file)
            .flat_map(|(_, names)| names.iter().map(|n| n.to_string()))
            .collect();
        out.push(Source {
            file: file.to_string(),
            stage_file: file,
            text: text.to_string(),
            instances,
        });
    }
    out
}

/// Every source in load order at the default 64-bit pointer width.
pub fn sources() -> Vec<Source> {
    sources_for(fol_types::IntWidth::DEFAULT_POINTER_WIDTH)
}

fn add_raw(e: &mut Engine, file: &str, text: &str) -> Result<(), String> {
    let forms = crate::text::parse_sexps(text).map_err(|x| format!("{file}: {x}"))?;
    for f in &forms {
        let decl = {
            let heights = e.heights.clone();
            let h = move |n: NameId| heights.get(&n).copied().unwrap_or(0);
            let mut r = crate::raw::RawReader::new(&mut e.k.store, &h);
            r.decl(f).map_err(|x| format!("{file}: {x}"))?
        };
        let name = decl
            .name()
            .map(|n| e.render_name(n))
            .unwrap_or_else(|| "quot".to_string());
        let ind = match &decl {
            Declaration::Inductive(i) => i.types.first().map(|t| t.name),
            _ => None,
        };
        e.add_decl(decl, kernel_limits(DEFAULT_FUEL))
            .map_err(|x| format!("{file}: prelude declaration `{name}` rejected: {x}"))?;
        if let Some(n) = ind {
            register_type(e, n);
            e.add_no_confusion(n)
                .map_err(|x| format!("{file}: noConfusion for `{name}` rejected: {x}"))?;
        }
    }
    Ok(())
}

/// Records constructor and field names of a raw inductive for patterns and rendering.
fn register_type(e: &mut Engine, n: NameId) {
    let ctors = match e.find(n).and_then(|c| c.as_inductive()) {
        Some(i) => i.ctors.clone(),
        None => return,
    };
    let mut fields = Vec::new();
    for &c in &ctors {
        let (ty, np) = match e.find(c) {
            Some(i) => (i.ty, i.as_constructor().map(|x| x.num_params).unwrap_or(0)),
            None => continue,
        };
        let mut names = Vec::new();
        let mut t = ty;
        let mut k = 0;
        while let fol_kernel::ExprKind::Pi(bn, _, _, b) = e.k.store.kind(t) {
            if k >= np {
                names.push(e.k.store.name_last_str(bn).unwrap_or("_").to_string());
            }
            k += 1;
            t = b;
        }
        fields.push(names);
    }
    let structure = ctors.len() == 1;
    e.globals.info.insert(
        n,
        GlobalKind::Type {
            ctors,
            fields,
            structure,
        },
    );
}

pub fn build_for(pointer_width: u16) -> Result<Session, String> {
    let mut s = Session::empty_for(pointer_width);
    for src in sources_for(pointer_width) {
        let (file, text) = (src.file.as_str(), src.text.as_str());
        match stage_of(src.stage_file) {
            Stage::Raw => add_raw(&mut s.engine, file, text)?,
            Stage::Pre => {
                let m = crate::text::read_module(file, text).map_err(|x| format!("{file}: {x}"))?;
                let r = s.check_module_inner(&m);
                if let Some(err) = r.errors.first() {
                    return Err(format!("{file}: {err}"));
                }
            }
        }
        for inst in &src.instances {
            let n = s.engine.k.store.name(inst);
            s.engine.globals.instances.push(n);
        }
    }
    s.prelude_len = s.engine.emitted.len();
    s.records.clear();
    Ok(s)
}

pub fn build() -> Result<Session, String> {
    build_for(fol_types::IntWidth::DEFAULT_POINTER_WIDTH)
}
