//! Names of symbols that stay the same when other routines change. The emitter
//! numbers routines and types as it meets them; here a routine goes by its
//! declaration and a type by what it is made of.

use super::super::constants;
use fol_lower::{LoweredRoutineId, LoweredTypeId, LoweredTypeTable, LoweredWorkspace, RoutineKey};
use fol_types::tables::HashMap;
use std::collections::BTreeMap;

/// Starts the name of the function that holds the body of a routine.
const BODY: &str = "fn_";
/// Start the names of functions for a routine, its number follows.
const ROUTINES: [&str; 8] = [
    BODY,
    "asm_bridge_",
    "thunk_",
    "closure_drop_",
    "cthunk_",
    "spawn_thunk_",
    "async_thunk_",
    "env_drop_",
];
/// Start the names of functions for a type, its number follows.
const TYPES: [&str; 9] = [
    "drop_ty_",
    "inc_ty_",
    "clone_ty_",
    "drop_level_",
    "clone_level_",
    "cmp_ty_",
    "ord_ty_",
    "fmt_ty_",
    "default_ty_",
];
const RECOVERABLE: &str = "drop_rec_";
/// Start the names that hold no number of a routine or a type.
const FIXED: [&str; 6] = ["rt_", "asm_", "glob_", "init_globals", "places", "code"];

/// What a function is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The body of a routine.
    Body,
    /// The body of a routine value, or what calls and drops one.
    Inner,
    /// What follows from declarations alone.
    Helper,
}

/// Finds the lasting names of the symbols of one workspace.
pub struct Names<'a> {
    types: &'a LoweredTypeTable,
    routines: HashMap<LoweredRoutineId, &'a RoutineKey>,
    known: HashMap<LoweredTypeId, String>,
}

impl<'a> Names<'a> {
    pub fn new(workspace: &'a LoweredWorkspace) -> Self {
        let routines = workspace
            .packages()
            .flat_map(|package| package.routine_decls.iter());
        Self {
            types: workspace.type_table(),
            routines: routines
                .filter_map(|(id, routine)| Some((*id, routine.key.as_ref()?)))
                .collect(),
            known: HashMap::default(),
        }
    }

    pub fn owner(&self, routine: LoweredRoutineId) -> Option<LoweredRoutineId> {
        self.routines.get(&routine)?.owner()
    }

    /// The routine that a function is for, by its emitted name.
    pub fn routine_of(name: &str) -> Option<(LoweredRoutineId, bool)> {
        let rest = name.strip_prefix("__fol_")?;
        let (kind, number, _) = numbered(rest, &ROUTINES)?;
        Some((LoweredRoutineId(number), kind == BODY))
    }

    pub fn role(&self, name: &str) -> Role {
        match Self::routine_of(name) {
            Some((id, _)) if self.routines.get(&id).is_some_and(|key| key.is_inner()) => {
                Role::Inner
            }
            Some((_, true)) => Role::Body,
            _ if name.starts_with("__fol_asm_") => Role::Body,
            _ => Role::Helper,
        }
    }

    /// The lasting name of an emitted symbol, or nothing for one that has none.
    pub fn lasting(&mut self, name: &str) -> Option<String> {
        let Some(rest) = name.strip_prefix("__fol_") else {
            return Some(name.to_string());
        };
        if name.starts_with(constants::PREFIX) {
            return Some(name.to_string());
        }
        if let Some((kind, number, more)) = numbered(rest, &ROUTINES) {
            let routine = self.routine(LoweredRoutineId(number))?;
            return Some(format!("__fol_{kind}{routine}{more}"));
        }
        if let Some((kind, number, "")) = numbered(rest, &TYPES) {
            let of = self.type_name(LoweredTypeId(number))?;
            return Some(format!("__fol_{kind}{of}"));
        }
        if let Some((value, error)) = rest
            .strip_prefix(RECOVERABLE)
            .and_then(|types| types.split_once('_'))
        {
            let value = match value {
                "void" => value.to_string(),
                number => self.type_name(LoweredTypeId(number.parse().ok()?))?,
            };
            let error = self.type_name(LoweredTypeId(error.parse().ok()?))?;
            return Some(format!("__fol_{RECOVERABLE}{value}_{error}"));
        }
        let is_fixed = FIXED.iter().any(|start| rest.starts_with(start));
        is_fixed.then(|| name.to_string())
    }

    fn routine(&mut self, id: LoweredRoutineId) -> Option<String> {
        let key = *self.routines.get(&id)?;
        self.key_name(key)
    }

    fn key_name(&mut self, key: &RoutineKey) -> Option<String> {
        Some(match key {
            RoutineKey::Declared(id) => id.0.to_string(),
            RoutineKey::Inner(owner, number) => format!("{}i{number}", owner.0),
            RoutineKey::Instance(template, types) => {
                let template = self.key_name(template)?;
                format!("{template}t{}", self.all(String::new(), types)?)
            }
            RoutineKey::Release(of) => format!("r{}", self.type_name(*of)?),
        })
    }

    fn type_name(&mut self, id: LoweredTypeId) -> Option<String> {
        if let Some(name) = self.known.get(&id) {
            return Some(name.clone());
        }
        let (shape, parts) = self.types.shape_of(id)?;
        let name = self.all(shape, &parts)?;
        self.known.insert(id, name.clone());
        Some(name)
    }

    /// A short name for a text with the names of types behind it.
    fn all(&mut self, mut text: String, types: &[LoweredTypeId]) -> Option<String> {
        const DIGITS: usize = 32;
        for &one in types {
            text.push('\n');
            text.push_str(&self.type_name(one)?);
        }
        let mut digest = asma::content_digest_hex(text.as_bytes());
        digest.truncate(DIGITS);
        Some(digest)
    }
}

/// The start of a name among `starts`, the number behind it and the rest.
fn numbered<'a>(name: &'a str, starts: &[&'static str]) -> Option<(&'static str, usize, &'a str)> {
    starts.iter().find_map(|start| {
        let rest = name.strip_prefix(start)?;
        let end = rest.find(|digit: char| !digit.is_ascii_digit());
        let (number, more) = rest.split_at(end.unwrap_or(rest.len()));
        let is_whole = more.is_empty() || more.starts_with('_');
        let number = number.parse().ok().filter(|_| is_whole)?;
        Some((*start, number, more))
    })
}

/// Tells the declarations of a workspace apart from others: two with the same
/// digest give the same numbers to their declared routines and globals, and to
/// the symbols that types are named by.
pub fn declarations(workspace: &LoweredWorkspace) -> String {
    let mut text = String::new();
    for package in workspace.packages() {
        text.push_str(&format!("package {:?}\n", package.identity));
        let routines = package
            .routine_decls
            .iter()
            .chain(&package.generic_routines);
        let declared: BTreeMap<_, _> = routines
            .filter(|(id, routine)| routine.key == Some(RoutineKey::Declared(**id)))
            .collect();
        for (id, routine) in declared {
            let asm = routine.asm_spec.as_ref().map(|spec| &spec.link_symbol);
            let of = (id.0, routine.symbol_id, routine.source_unit_id);
            text.push_str(&format!("routine {of:?} {} {asm:?}\n", routine.name));
        }
        // The types made while lowering have numbers that no source can reach.
        let types = package
            .type_decls
            .values()
            .map(|one| (one.symbol_id.0, &one.name));
        let types: BTreeMap<_, _> = types.filter(|(id, _)| u32::try_from(*id).is_ok()).collect();
        text.push_str(&format!("types {types:?}\n"));
        for (id, global) in &package.global_decls {
            text.push_str(&format!("global {} {:?}\n", id.0, global.symbol_id));
        }
    }
    asma::content_digest_hex(text.as_bytes())
}
