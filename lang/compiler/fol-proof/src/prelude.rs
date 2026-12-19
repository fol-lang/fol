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

use std::path::PathBuf;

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
            let heights = &e.heights;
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
    if let Some(session) = try_load_cached(pointer_width) {
        return Ok(session);
    }
    let session = build_for_fresh(pointer_width)?;
    save_cached(pointer_width, &session);
    Ok(session)
}

pub fn build_for_fresh(pointer_width: u16) -> Result<Session, String> {
    let mut s = Session::empty_for(pointer_width);
    s.engine.record_trace = false;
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
    s.engine.record_trace = true;
    s.prelude_len = s.engine.emitted.len();
    s.records.clear();
    Ok(s)
}

pub fn build() -> Result<Session, String> {
    build_for(fol_types::IntWidth::DEFAULT_POINTER_WIDTH)
}

const CACHE_MAGIC: &str = "FOL_PRELUDE_CACHE_V2";

fn prelude_cache_path(pointer_width: u16, fp: u64) -> Option<PathBuf> {
    if std::env::var_os("FOL_NO_PRELUDE_CACHE").is_some() {
        return None;
    }
    let dir = std::env::var_os("FOL_PRELUDE_CACHE_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("XDG_CACHE_HOME")
                .filter(|v| !v.is_empty())
                .map(|d| PathBuf::from(d).join("fol"))
        })
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".cache").join("fol"))
        })
        .unwrap_or_else(|| std::env::temp_dir().join("fol-cache"));
    Some(dir.join(format!("prelude-v2-p{pointer_width}-{fp:016x}.bin")))
}

fn serialize_prelude_cache(pointer_width: u16, fp: u64, session: &Session) -> Vec<u8> {
    let e = &session.engine;
    let mut out = String::new();
    out.push_str(CACHE_MAGIC);
    out.push('\n');
    out.push_str(&format!("WIDTH {pointer_width}\n"));
    out.push_str(&format!("FP {fp:016x}\n"));
    out.push_str(&format!("DECLS {}\n", e.emitted.len()));
    out.push_str("META_BEGIN\n");

    let mut info_rows: Vec<(String, &GlobalKind)> = e
        .globals
        .info
        .iter()
        .map(|(&n, k)| (e.k.store.render_name(n), k))
        .collect();
    info_rows.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, kind) in info_rows {
        match kind {
            GlobalKind::Type {
                ctors,
                fields,
                structure,
            } => {
                out.push_str("K_TYPE\t");
                out.push_str(&name);
                out.push('\t');
                out.push(if *structure { '1' } else { '0' });
                for (c, fs) in ctors.iter().zip(fields.iter()) {
                    out.push('\t');
                    out.push_str(&e.k.store.render_name(*c));
                    out.push('=');
                    out.push_str(&fs.join(","));
                }
                out.push('\n');
            }
            GlobalKind::Fun { eqns, recursive } => {
                out.push_str("K_FUN\t");
                out.push_str(&name);
                out.push('\t');
                out.push(if *recursive { '1' } else { '0' });
                for eq in eqns {
                    out.push('\t');
                    out.push_str(&e.k.store.render_name(*eq));
                }
                out.push('\n');
            }
            GlobalKind::Log { ctors } => {
                out.push_str("K_LOG\t");
                out.push_str(&name);
                for c in ctors {
                    out.push('\t');
                    out.push_str(&e.k.store.render_name(*c));
                }
                out.push('\n');
            }
            GlobalKind::Thm { axm } => {
                out.push_str("K_THM\t");
                out.push_str(&name);
                out.push('\t');
                out.push(if *axm { '1' } else { '0' });
                out.push('\n');
            }
        }
    }
    for &n in &e.globals.smp {
        out.push_str("S\t");
        out.push_str(&e.k.store.render_name(n));
        out.push('\n');
    }
    for &n in &e.globals.instances {
        out.push_str("I\t");
        out.push_str(&e.k.store.render_name(n));
        out.push('\n');
    }
    let mut axioms: Vec<String> = e
        .globals
        .user_axioms
        .iter()
        .map(|&n| e.k.store.render_name(n))
        .collect();
    axioms.sort();
    for a in axioms {
        out.push_str("A\t");
        out.push_str(&a);
        out.push('\n');
    }
    for &(pred, dec) in &e.globals.decidable {
        out.push_str("D\t");
        out.push_str(&e.k.store.render_name(pred));
        out.push('\t');
        out.push_str(&e.k.store.render_name(dec));
        out.push('\n');
    }
    for (fol_name, &hash) in &e.globals.fingerprints {
        out.push_str(&format!("F\t{fol_name}\t{hash:016x}\n"));
    }
    out.push_str("META_END\n");
    let mut bytes = out.into_bytes();
    bytes.extend_from_slice(&fol_kernel::write_binary_export(&e.k.store, &e.emitted));
    bytes
}

fn deserialize_prelude_cache(pointer_width: u16, expected_fp: u64, raw: &[u8]) -> Option<Session> {
    const MARKER: &[u8] = b"META_END\n";
    let marker_pos = raw.windows(MARKER.len()).position(|w| w == MARKER)?;
    let header_text = std::str::from_utf8(&raw[..marker_pos + MARKER.len()]).ok()?;
    let bin_tail = &raw[marker_pos + MARKER.len()..];
    fn next_line<'a>(s: &mut &'a str) -> Option<&'a str> {
        let (line, tail) = s.split_once('\n')?;
        *s = tail;
        Some(line.strip_suffix('\r').unwrap_or(line))
    }
    let mut rest = header_text;
    if next_line(&mut rest)? != CACHE_MAGIC {
        return None;
    }
    let width: u16 = next_line(&mut rest)?.strip_prefix("WIDTH ")?.parse().ok()?;
    if width != pointer_width {
        return None;
    }
    let fp = u64::from_str_radix(next_line(&mut rest)?.strip_prefix("FP ")?, 16).ok()?;
    if fp != expected_fp {
        return None;
    }
    let expected_decls: usize = next_line(&mut rest)?.strip_prefix("DECLS ")?.parse().ok()?;
    if next_line(&mut rest)? != "META_BEGIN" {
        return None;
    }
    let mut meta_lines = Vec::new();
    loop {
        let line = next_line(&mut rest)?;
        if line == "META_END" {
            break;
        }
        meta_lines.push(line);
    }

    let mut s = Session::empty_for(pointer_width);
    let limits = kernel_limits(DEFAULT_FUEL);
    let decls = fol_kernel::read_binary_export(&mut s.engine.k.store, bin_tail)?;
    for decl in decls {
        s.engine.add_decl(decl, limits).ok()?;
    }
    if s.engine.emitted.len() != expected_decls {
        return None;
    }

    let existing_name = |e: &mut Engine, raw: &str| -> Option<NameId> {
        let n = e.k.store.name(raw);
        e.k.env.contains(n).then_some(n)
    };
    for line in meta_lines {
        let mut parts = line.split('\t');
        match parts.next()? {
            "K_TYPE" => {
                let n = existing_name(&mut s.engine, parts.next()?)?;
                let structure = parts.next()? == "1";
                let mut ctors = Vec::new();
                let mut fields = Vec::new();
                for item in parts {
                    let (cname, fstr) = item.split_once('=')?;
                    ctors.push(existing_name(&mut s.engine, cname)?);
                    let fvec = if fstr.is_empty() {
                        Vec::new()
                    } else {
                        fstr.split(',').map(str::to_string).collect()
                    };
                    fields.push(fvec);
                }
                s.engine.globals.info.insert(
                    n,
                    GlobalKind::Type {
                        ctors,
                        fields,
                        structure,
                    },
                );
            }
            "K_FUN" => {
                let n = existing_name(&mut s.engine, parts.next()?)?;
                let recursive = parts.next()? == "1";
                let mut eqns = Vec::new();
                for eq in parts {
                    eqns.push(existing_name(&mut s.engine, eq)?);
                }
                s.engine
                    .globals
                    .info
                    .insert(n, GlobalKind::Fun { eqns, recursive });
            }
            "K_LOG" => {
                let n = existing_name(&mut s.engine, parts.next()?)?;
                let mut ctors = Vec::new();
                for c in parts {
                    ctors.push(existing_name(&mut s.engine, c)?);
                }
                s.engine.globals.info.insert(n, GlobalKind::Log { ctors });
            }
            "K_THM" => {
                let n = existing_name(&mut s.engine, parts.next()?)?;
                let axm = parts.next()? == "1";
                s.engine.globals.info.insert(n, GlobalKind::Thm { axm });
            }
            "S" => {
                let n = existing_name(&mut s.engine, parts.next()?)?;
                s.engine.globals.smp.push(n);
            }
            "I" => {
                let n = existing_name(&mut s.engine, parts.next()?)?;
                s.engine.globals.instances.push(n);
            }
            "A" => {
                let n = existing_name(&mut s.engine, parts.next()?)?;
                s.engine.globals.user_axioms.insert(n);
            }
            "D" => {
                let pred = existing_name(&mut s.engine, parts.next()?)?;
                let dec = existing_name(&mut s.engine, parts.next()?)?;
                s.engine.globals.decidable.push((pred, dec));
            }
            "F" => {
                let fol_name = parts.next()?.to_string();
                let hash = u64::from_str_radix(parts.next()?, 16).ok()?;
                s.engine.globals.fingerprints.insert(fol_name, hash);
            }
            _ => return None,
        }
    }
    s.prelude_len = s.engine.emitted.len();
    s.records.clear();
    Some(s)
}

fn try_load_cached(pointer_width: u16) -> Option<Session> {
    let fp = crate::cache::prelude_fingerprint_for(pointer_width);
    let path = prelude_cache_path(pointer_width, fp)?;
    let bytes = std::fs::read(path).ok()?;
    deserialize_prelude_cache(pointer_width, fp, &bytes)
}

fn save_cached(pointer_width: u16, session: &Session) {
    let fp = crate::cache::prelude_fingerprint_for(pointer_width);
    let Some(path) = prelude_cache_path(pointer_width, fp) else {
        return;
    };
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let content = serialize_prelude_cache(pointer_width, fp, session);
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    if std::fs::write(&tmp, content).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}
