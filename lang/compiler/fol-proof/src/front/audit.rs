//! What a program and its proofs take on trust: everything that no proof of the
//! kernel stands behind.

use std::collections::{BTreeMap, BTreeSet};

use fol_lower::{LoweredInstrKind, LoweredWorkspace};

use super::collect::ProofInput;
use super::run::ProofOutcome;
use crate::pre::{DeclKind, Span, TacArgKind, Tactic};

/// Why something is trusted, the most doubtful first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TrustKind {
    /// An `admit;` in a proof.
    Admit,
    /// A theorem that `thm[axm]` assumes.
    Theorem,
    /// The `req` and `ens` of an `asm` routine.
    AsmContract,
    /// The code of an `asm` routine without a contract.
    Asm,
    /// What an `asm` routine promises never to do.
    AsmPromise,
    /// The declared signature and effects of a C function.
    CFunction,
}

impl TrustKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Admit => "admit",
            Self::Theorem => "assumed-theorem",
            Self::AsmContract => "asm-contract",
            Self::Asm => "asm",
            Self::AsmPromise => "asm-promise",
            Self::CFunction => "c-function",
        }
    }
}

/// One thing that is trusted, at each place in the source that says so.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Trusted {
    pub kind: TrustKind,
    /// The theorem or routine, or the C function as `alias.symbol`.
    pub name: String,
    pub file: String,
    pub line: usize,
}

/// The trust that one or more programs need.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Audit {
    pub trusted: BTreeSet<Trusted>,
    /// The theorems that rest on more than the kernel, with what they rest on.
    pub theorems: BTreeMap<String, BTreeSet<String>>,
}

impl Audit {
    /// Audits a program whose proofs were checked.
    pub fn of(input: &ProofInput, lowered: &LoweredWorkspace, outcome: &ProofOutcome) -> Self {
        let mut audit = Self::default();
        audit.add_proofs(input, outcome);
        audit.add_asm(input, lowered);
        audit.add_c_functions(lowered);
        audit
    }

    pub fn join(&mut self, other: Self) {
        self.trusted.extend(other.trusted);
        for (theorem, grounds) in other.theorems {
            self.theorems.entry(theorem).or_default().extend(grounds);
        }
    }

    pub fn count(&self, kind: TrustKind) -> usize {
        self.trusted.iter().filter(|one| one.kind == kind).count()
    }

    fn add(&mut self, kind: TrustKind, name: &str, file: &str, line: usize) {
        self.trusted.insert(Trusted {
            kind,
            name: name.to_string(),
            file: file.to_string(),
            line,
        });
    }

    fn add_proofs(&mut self, input: &ProofInput, outcome: &ProofOutcome) {
        for decl in &input.decls {
            let file = &decl.module.file;
            for inner in &decl.module.decls {
                let DeclKind::Thm(theorem) = &inner.kind else {
                    continue;
                };
                if theorem.opts.axm {
                    let line = line_of(input, file, inner.span);
                    self.add(TrustKind::Theorem, &decl.path, file, line);
                }
                let mut admits = Vec::new();
                if let Some(proof) = &theorem.proof {
                    find_admits(&proof.tactics, &mut admits);
                }
                for span in admits {
                    let line = line_of(input, file, span);
                    self.add(TrustKind::Admit, &decl.path, file, line);
                }
            }
        }
        for verdict in outcome.theorems().filter(|one| !one.assumed) {
            if !verdict.axioms.is_empty() {
                let grounds = self.theorems.entry(verdict.path.clone()).or_default();
                grounds.extend(verdict.axioms.iter().cloned());
            }
        }
    }

    fn add_asm(&mut self, input: &ProofInput, lowered: &LoweredWorkspace) {
        let mut known = BTreeSet::new();
        for contract in &input.trusted_asm_contracts {
            let line = line_of(input, &contract.file, contract.span);
            let (name, file) = (&contract.routine, &contract.file);
            self.add(TrustKind::AsmContract, name, file, line);
            known.insert(name.clone());
        }
        for routine in &input.asm_routines {
            if known.insert(routine.routine.clone()) {
                let line = line_of(input, &routine.file, routine.span);
                self.add(TrustKind::Asm, &routine.routine, &routine.file, line);
            }
        }
        // Routines that no declaration of the source stands for.
        for package in lowered.packages() {
            let routines = package.routine_decls.values();
            for routine in routines.filter(|one| one.asm_spec.is_some()) {
                let path = crate::reflect::full_routine_path(lowered, package, routine);
                let path = path.unwrap_or_else(|| routine.name.clone());
                for promise in &routine.promises {
                    let origin = routine.declared_at.as_ref();
                    let file = origin.and_then(|one| one.file.as_deref()).unwrap_or("");
                    let line = origin.map_or(0, |one| one.line);
                    let name = format!("{path} {}", promise.word());
                    self.add(TrustKind::AsmPromise, &name, file, line);
                }
                if known.insert(path.clone()) {
                    self.add(TrustKind::Asm, &path, "", 0);
                }
            }
        }
    }

    fn add_c_functions(&mut self, lowered: &LoweredWorkspace) {
        let routines = lowered.packages().flat_map(|one| &one.routine_decls);
        for (_, routine) in routines {
            for block in routine.blocks.iter() {
                for &id in &block.instructions {
                    let instr = routine.instructions.get(id);
                    let Some(LoweredInstrKind::ForeignCall(call)) = instr.map(|one| &one.kind)
                    else {
                        continue;
                    };
                    let name = format!("{}.{}", call.alias, call.symbol);
                    let place = routine.place(id);
                    let (file, line) = place.map_or(("", 0), |place| (&*place.file, place.line));
                    self.add(TrustKind::CFunction, &name, file, line as usize);
                }
            }
        }
    }
}

fn line_of(input: &ProofInput, file: &str, span: Span) -> usize {
    let source = input.sources.get(file);
    source.map_or(0, |source| source.position(span.start).0)
}

fn find_admits(tactics: &[Tactic], found: &mut Vec<Span>) {
    for tactic in tactics {
        if tactic.name.text == "admit" {
            found.push(tactic.span);
        }
        for arg in &tactic.args {
            if let TacArgKind::Step { proof, .. } = &arg.kind {
                find_admits(proof, found);
            }
        }
        for arm in &tactic.arms {
            find_admits(&arm.body, found);
        }
    }
}
