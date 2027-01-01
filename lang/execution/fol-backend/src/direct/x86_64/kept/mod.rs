//! The machine code of a debug program by routine, kept beside the program. After
//! an edit inside of bodies only their routines are emitted again and take the
//! places of the old ones.

mod names;
mod store;
#[cfg(test)]
mod tests;

use super::constants::Constants;
use super::places::{self, Call, SourceFile};
use super::{assemble, emission_failure, emit_module, object_of, Emitted};
use crate::direct::eligibility::{check_changed_routines, DirectEligibilityPlan};
use crate::direct::{check_direct_eligibility, link, link_direct_dev_binary, refusal};
use crate::{BackendArtifact, BackendConfig, BackendProductKind, BackendResult, BackendSession};
use asma::ir::{AssembledFunction, Module, Section, SectionKind};
use fol_lower::{LoweredGlobalId, LoweredRoutineId, LoweredWorkspace};
use fol_types::tables::{HashMap, HashSet};
use names::{Names, Role};
use std::collections::BTreeSet;
use std::path::Path;

/// The function that the C library calls.
const ENTRY: &str = "main";
/// The functions that depend on what the whole program uses.
const WHOLE: [&str; 2] = [ENTRY, "__fol_init_globals"];
/// Tells the program which of its functions are active.
const ACTIVE: &str = "fol_rt_backtrace";
/// Starts the names of global variables.
const GLOBAL: &str = "__fol_glob_";

/// A function in machine code. All symbols go by their lasting names.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Function {
    code: AssembledFunction,
    role: Role,
    /// The declared routine whose body the code comes from.
    owner: Option<LoweredRoutineId>,
    /// The declared routines whose bodies were written into this one.
    inlined: BTreeSet<LoweredRoutineId>,
    calls: Vec<Call>,
}

impl Function {
    /// Whether the code comes from the body of one of `routines`.
    fn comes_from(&self, routines: &BTreeSet<LoweredRoutineId>) -> bool {
        let has_body = self.role != Role::Helper;
        let owned = has_body && self.owner.is_some_and(|owner| routines.contains(&owner));
        owned || !self.inlined.is_disjoint(routines)
    }
}

/// The machine code of a program with all that is needed to change some of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptCode {
    /// Tells for which declarations the numbers of routines and globals hold.
    declarations: String,
    entry: LoweredRoutineId,
    needs_runtime: bool,
    uses_tasks: bool,
    /// How often the program was changed since all of it was built.
    edits: u32,
    globals: BTreeSet<LoweredGlobalId>,
    files: Vec<SourceFile>,
    constants: Constants,
    functions: Vec<Function>,
}

/// The routines of kept code whose bodies changed.
pub struct Change<'a> {
    pub code: &'a KeptCode,
    /// The declared routines to emit again: those with another body, and those
    /// that such a body was written into.
    pub routines: &'a BTreeSet<LoweredRoutineId>,
    /// Finds where a line of a source file is now, unless the code there changed.
    pub line: &'a dyn Fn(&str, u32) -> Option<u32>,
}

/// Whether the code of a product can be kept to change it later.
pub fn can_keep(config: &BackendConfig) -> bool {
    let target = &config.machine_target;
    config.product_kind() == BackendProductKind::Executable
        && config.build_profile == crate::BackendBuildProfile::Debug
        && target.arch() == fol_types::TargetArch::X86_64
        && target.os() == fol_types::TargetOs::Linux
        && config.board().is_none()
        && config.abi_exports.is_none()
        && config.linked_imports.is_none()
        && config.sanitizers.is_empty()
        && !config.keep_build_dir
        && link::needs_driver(config).is_none()
}

/// Builds a program, and returns its code if that can be kept.
pub fn emit_kept_program(
    session: &BackendSession,
    config: &BackendConfig,
    output_root: &Path,
) -> BackendResult<(BackendArtifact, Option<KeptCode>)> {
    let plan = check_direct_eligibility(session, config).map_err(refusal)?;
    crate::progress::notify(crate::BackendProgressEvent::Codegen);
    let emitted = emit_module(session, config, &plan)?;
    let (pieces, emitted) = pieces_of(emitted)?;
    let kept = can_keep(config)
        .then(|| KeptCode::new(session, &plan, &emitted, &pieces))
        .flatten();
    let files = emitted.shown_files();
    let object = object_of(pieces.join(&emitted.names), files, emitted.target)?;
    let product = link_direct_dev_binary(session, config, output_root, &plan, &object)?;
    Ok((product, kept))
}

/// Builds a program from kept code and the routines that changed, or returns
/// nothing if all of it has to be built.
pub fn emit_changed_program(
    session: &BackendSession,
    config: &BackendConfig,
    output_root: &Path,
    change: &Change<'_>,
) -> BackendResult<Option<(BackendArtifact, KeptCode)>> {
    let kept = change.code;
    let roots = &kept.held() & change.routines;
    let mut plan = check_changed_routines(session, config, &roots).map_err(refusal)?;
    if plan.needs_runtime_archive && !kept.needs_runtime {
        return Ok(None);
    }
    plan.needs_runtime_archive = kept.needs_runtime;
    plan.uses_tasks |= kept.uses_tasks;
    plan.reachable_globals.extend(&kept.globals);
    crate::progress::notify(crate::BackendProgressEvent::Codegen);
    let (pieces, emitted) = pieces_of(emit_module(session, config, &plan)?)?;
    let Some(code) = KeptCode::new(session, &plan, &emitted, &pieces)
        .and_then(|fresh| kept.changed(fresh, change))
    else {
        return Ok(None);
    };
    let object = code.object(&emitted)?;
    let product = link_direct_dev_binary(session, config, output_root, &plan, &object)?;
    Ok(Some((product, code)))
}

/// Assembles the module that was emitted, which leaves it empty.
fn pieces_of(mut emitted: Emitted) -> BackendResult<(assemble::Pieces, Emitted)> {
    let mut rest = Module::new(emitted.module.arch, emitted.module.calling_conv);
    let variables = emitted.module.sections.iter();
    let variables = variables.filter(|section| section.kind == SectionKind::Bss);
    rest.sections = variables.cloned().collect();
    let module = std::mem::replace(&mut emitted.module, rest);
    let pieces = assemble::assemble_pieces(module);
    let pieces = pieces.map_err(|error| emission_failure("assembly", &error))?;
    Ok((pieces, emitted))
}

impl KeptCode {
    /// The code of an emitted program, unless a part of it has no lasting name
    /// or depends on more than declarations and bodies.
    fn new(
        session: &BackendSession,
        plan: &DirectEligibilityPlan,
        emitted: &Emitted,
        pieces: &assemble::Pieces,
    ) -> Option<Self> {
        let workspace = &emitted.workspace;
        if !stands_alone(plan, workspace) {
            return None;
        }
        let mut names = Names::new(workspace);
        let mut inlined: HashMap<LoweredRoutineId, BTreeSet<LoweredRoutineId>> = HashMap::default();
        for (caller, callees) in &emitted.inlined {
            let has_assembly = workspace
                .packages()
                .filter_map(|package| package.routine_decls.get(caller))
                .any(|routine| routine.asm_spec.is_some());
            if has_assembly {
                return None;
            }
            let owners = callees.iter().filter_map(|callee| names.owner(*callee));
            inlined.insert(*caller, owners.collect());
        }
        let mut functions: Vec<Function> = Vec::with_capacity(pieces.functions.len());
        let mut known: HashMap<String, usize> = HashMap::default();
        for piece in &pieces.functions {
            let function = Function::new(piece, &mut names, &inlined)?;
            let mut used = function.code.relocations.iter();
            if used.any(|found| found.symbol == ACTIVE) {
                return None;
            }
            // Types that were numbered twice have the same helpers.
            if let Some(&at) = known.get(&function.code.name) {
                if functions[at] != function {
                    return None;
                }
                continue;
            }
            known.insert(function.code.name.clone(), functions.len());
            functions.push(function);
        }
        Some(Self {
            declarations: names::declarations(session.workspace()),
            entry: plan.entry_routine?,
            needs_runtime: plan.needs_runtime_archive,
            uses_tasks: plan.uses_tasks,
            edits: 0,
            globals: plan.reachable_globals.clone(),
            files: emitted.files.clone(),
            constants: emitted.constants.clone(),
            functions,
        })
    }

    /// The declared routines with functions of their own.
    pub fn held(&self) -> BTreeSet<LoweredRoutineId> {
        let bodies = self.functions.iter().filter_map(|one| {
            let number = one.code.name.strip_prefix("__fol_fn_")?;
            Some(LoweredRoutineId(number.parse().ok()?))
        });
        bodies.collect()
    }

    /// The declared routines that were written into others.
    pub fn inlined(&self) -> BTreeSet<LoweredRoutineId> {
        let functions = self.functions.iter();
        functions.flat_map(|one| &one.inlined).copied().collect()
    }

    /// The declared routines that one of `routines` was written into.
    pub fn users(&self, routines: &BTreeSet<LoweredRoutineId>) -> BTreeSet<LoweredRoutineId> {
        let functions = self.functions.iter();
        let users = functions.filter(|one| !one.inlined.is_disjoint(routines));
        users.filter_map(|one| one.owner).collect()
    }

    /// How often the program was changed since all of it was built.
    pub fn edits(&self) -> u32 {
        self.edits
    }

    /// This code with the functions of `fresh` for those that changed, or
    /// nothing if the two do not fit together.
    fn changed(&self, mut fresh: Self, change: &Change<'_>) -> Option<Self> {
        if self.declarations != fresh.declarations || self.entry != fresh.entry {
            return None;
        }
        let files = places::join(&mut fresh.files, &self.files);
        let mut new: HashMap<String, usize> = HashMap::default();
        for (at, one) in fresh.functions.iter().enumerate() {
            new.insert(one.code.name.clone(), at);
        }
        let mut emitted: Vec<Option<Function>> = fresh.functions.into_iter().map(Some).collect();
        let mut functions = Vec::with_capacity(self.functions.len() + emitted.len());
        for old in &self.functions {
            let again = new.get(&old.code.name).and_then(|&at| emitted[at].take());
            let is_whole = WHOLE.contains(&old.code.name.as_str());
            if is_whole || old.comes_from(change.routines) {
                functions.extend(again);
                continue;
            }
            if again.is_some_and(|again| again.role == Role::Helper && again.code != old.code) {
                return None;
            }
            let mut old = old.clone();
            for call in &mut old.calls {
                *call = call.moved(|file, line| {
                    let path = &self.files[file].path;
                    Some((files[file], (change.line)(path, line)?))
                })?;
            }
            functions.push(old);
        }
        functions.extend(emitted.into_iter().flatten());
        let mut constants = self.constants.clone();
        constants.join(fresh.constants);
        let code = Self {
            edits: self.edits + 1,
            constants,
            functions,
            ..fresh
        };
        code.without_unused()
    }

    /// The code that the program reaches, or nothing if a symbol is missing.
    fn without_unused(mut self) -> Option<Self> {
        let functions = self.functions.iter().enumerate();
        let known: HashMap<&str, usize> = functions
            .map(|(at, one)| (one.code.name.as_str(), at))
            .collect();
        let entry = *known.get(ENTRY)?;
        let mut is_used = vec![false; self.functions.len()];
        is_used[entry] = true;
        let constants: HashSet<&str> = self.constants.names().collect();
        let mut used: HashSet<&str> = HashSet::default();
        let mut open = vec![entry];
        while let Some(at) = open.pop() {
            for found in &self.functions[at].code.relocations {
                let name = found.symbol.as_str();
                if let Some(&to) = known.get(name) {
                    if !std::mem::replace(&mut is_used[to], true) {
                        open.push(to);
                    }
                } else if used.insert(name) && !constants.contains(name) && !self.defines(name) {
                    return None;
                }
            }
        }
        let constants = self.constants.only(|name| used.contains(name));
        let mut is_used = is_used.into_iter();
        self.functions.retain(|_| is_used.next() == Some(true));
        self.constants = constants;
        Some(self)
    }

    /// Whether a symbol that is no function or constant of the program is one of
    /// its variables or comes from the runtime or the linker.
    fn defines(&self, name: &str) -> bool {
        if let Some(number) = name.strip_prefix(GLOBAL) {
            let global = number.parse().map(LoweredGlobalId);
            return global.is_ok_and(|global| self.globals.contains(&global));
        }
        const OTHERS: [&str; 3] = ["__fol_rt_", places::TABLE, places::CODE];
        !name.starts_with("__fol_") || OTHERS.iter().any(|start| name.starts_with(start))
    }

    /// The object of the program. The variables are those of `emitted`.
    fn object(&self, emitted: &Emitted) -> BackendResult<Vec<u8>> {
        let (constants, names) = self.constants.section();
        let mut sections = vec![Section::text(emitted.module.arch), constants];
        sections.extend(emitted.module.sections.iter().cloned());
        let mut module = Module::new(emitted.module.arch, emitted.module.calling_conv);
        module.sections = sections;
        let data = asma::assemble_module(&module);
        let functions = self.functions.iter().map(|one| assemble::Piece {
            section: 0,
            function: one.code.clone(),
            calls: one.calls.clone(),
        });
        let pieces = assemble::Pieces {
            data: data.map_err(|error| emission_failure("assembly", &error))?,
            functions: functions.collect(),
        };
        let shown = self.files.iter().map(|file| file.shown.clone()).collect();
        let files = self.needs_runtime.then_some(shown);
        object_of(pieces.join(&names), files, emitted.target)
    }
}

impl Function {
    fn new(
        piece: &assemble::Piece,
        names: &mut Names<'_>,
        inlined: &HashMap<LoweredRoutineId, BTreeSet<LoweredRoutineId>>,
    ) -> Option<Self> {
        let mut code = piece.function.clone();
        let routine = Names::routine_of(&code.name);
        let body = routine.filter(|(_, is_body)| *is_body).map(|(id, _)| id);
        let role = names.role(&code.name);
        let is_entry = code.name == ENTRY;
        if piece.section != 0 || code.export != is_entry {
            return None;
        }
        code.name = names.lasting(&code.name)?;
        for found in &mut code.relocations {
            found.symbol = names.lasting(&found.symbol)?;
        }
        let inlined = body.and_then(|id| inlined.get(&id));
        Some(Self {
            code,
            role,
            owner: routine.and_then(|(id, _)| names.owner(id)),
            inlined: inlined.cloned().unwrap_or_default(),
            calls: piece.calls.clone(),
        })
    }
}

/// Whether the code of each routine depends on declarations, its own body and
/// those written into it alone.
fn stands_alone(plan: &DirectEligibilityPlan, workspace: &LoweredWorkspace) -> bool {
    let has_logic = !plan.reachable_logic_facts.is_empty()
        || !plan.reachable_logic_components.is_empty()
        || !plan.reachable_logic_relations.is_empty();
    let mut routines = workspace
        .packages()
        .flat_map(|package| package.routine_decls.values());
    let needs_more = routines.any(|routine| {
        let from_file = routine.asm_spec.as_ref();
        from_file.is_some_and(|spec| spec.external_file.is_some())
    });
    !has_logic && !needs_more && plan.abi_exported_routines.is_empty()
}
