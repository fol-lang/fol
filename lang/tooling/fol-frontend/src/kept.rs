//! What a debug program was built from, kept with its machine code. As long as
//! only bodies change, the next build compiles the changed routines alone.
//!
//! All declarations have to be the same, in the same order, so that routines and
//! globals keep their numbers. Lines may move.

use crate::standing::hash;
use crate::verdicts::{place_of, plan_of, publish, read_sources, DeclAt, Findings, Imports, Names};
use fol_backend::direct::kept::KeptCode;
use fol_lower::{LoweredRoutineId, LoweredWorkspace, RoutineKey};
use fol_parser::outline::{name_key, BodyFacts, BodyPlan, DeclOutline, SeenSource, SourceKey};
use fol_types::bytes::{Reader, Writer};
use fol_types::tables;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

#[cfg(test)]
mod tests;

/// The separate body of a routine.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Body {
    routine: LoweredRoutineId,
    facts: BodyFacts,
}

/// A declaration as it was when the program was built.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Decl {
    surface: u64,
    /// A hash of its whole text.
    text: u64,
    first_row: usize,
    last_row: usize,
    body: Option<Body>,
}

impl Decl {
    fn new(outline: &DeclOutline, body: Option<Body>) -> Self {
        Self {
            surface: outline.surface,
            text: outline.text,
            first_row: outline.span.start.row,
            last_row: outline.span.end.row,
            body,
        }
    }
}

type Sources = BTreeMap<SourceKey, Vec<Decl>>;
/// The hash of the text of each source.
type Texts = BTreeMap<SourceKey, u64>;

/// What a program was built from.
#[derive(Debug, PartialEq, Eq)]
struct Known {
    sources: Sources,
    texts: Texts,
    imports: Imports,
}

/// A program that was built, and the sources that it was built from.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Program {
    known: Known,
    code: KeptCode,
}

/// What a build starts from.
pub(crate) enum Start {
    /// Only bodies changed since a program was built.
    Edited(Box<Program>, Edit),
    /// All has to be built. The plan leaves no body out, but has the outlines of
    /// the sources that were read.
    Whole(Arc<BodyPlan>),
}

/// What has to be compiled to bring a kept program up to date.
pub(crate) struct Edit {
    pub(crate) bodies: Arc<BodyPlan>,
    /// The sources that the edit is for.
    texts: Texts,
    /// The routines to emit again.
    pub(crate) routines: BTreeSet<LoweredRoutineId>,
    pub(crate) lines: Lines,
}

impl Start {
    /// Compares the program that `write` left in `file` with its sources.
    pub(crate) fn find(file: &Path) -> Self {
        Self::from_file(file).unwrap_or_else(|| Self::Whole(Arc::default()))
    }

    fn from_file(file: &Path) -> Option<Self> {
        let bytes = std::fs::read(file).ok()?;
        let mut from = undamaged(&bytes)?;
        let known = Known::read(&mut from)?;
        let sources = read_sources(known.sources.keys())?;
        if !known.differs_in_bodies(&sources) {
            let left_out = vec![HashMap::new(); sources.len()];
            return Some(Self::Whole(Arc::new(plan_of(sources, left_out))));
        }
        let program = Program::read(known, from)?;
        let edit = program.edit(sources)?;
        Some(Self::Edited(Box::new(program), edit))
    }
}

/// What is in a file behind the hash of it, or nothing if the two do not fit.
fn undamaged(bytes: &[u8]) -> Option<Reader<'_>> {
    let (sum, rest) = bytes.split_first_chunk()?;
    (u64::from_le_bytes(*sum) == hash(rest)).then_some(Reader { rest })
}

impl Known {
    /// Whether the sources changed and their declarations did not. Without any
    /// change all is built, which gives the same bytes as the first time.
    fn differs_in_bodies(&self, sources: &[SeenSource]) -> bool {
        let same = sources.iter().zip(self.sources.values());
        let mut same = same.map(|(source, before)| {
            let decls = source.outline.iter().flat_map(|outline| &outline.decls);
            let before = before.iter().map(|decl| decl.surface);
            decls.map(|decl| decl.surface).eq(before)
        });
        texts_of(sources) != self.texts && same.all(|is_same| is_same)
    }

    fn read(from: &mut Reader<'_>) -> Option<Self> {
        let sources: Vec<_> = from.list(|from| {
            let key = SourceKey {
                path: from.text()?,
                package: from.text()?,
                namespace: from.text()?,
            };
            Some((key, from.list(read_decl)?))
        })?;
        let texts: Vec<u64> = from.list(Reader::number)?;
        let imports: Vec<_> = from.list(|from| Some((from.text()?, from.list(Reader::text)?)))?;
        let keys = sources.iter().map(|(key, _)| key.clone());
        Some(Self {
            texts: keys.zip(texts).collect(),
            sources: sources.into_iter().collect(),
            imports: imports.into_iter().collect(),
        })
    }

    fn write(&self, out: &mut Writer) {
        out.list(&self.sources, |out, (key, decls)| {
            out.data(&key.path);
            out.data(&key.package);
            out.data(&key.namespace);
            out.list(decls, write_decl);
        });
        out.list(self.texts.values().copied(), Writer::number);
        out.list(&self.imports, |out, (package, imported)| {
            out.data(package);
            out.list(imported, Writer::data);
        });
    }
}

impl Program {
    /// The program that `code` belongs to. The whole of it was compiled under
    /// `plan`.
    pub(crate) fn new(
        plan: &BodyPlan,
        found: &Findings,
        lowered: &LoweredWorkspace,
        code: KeptCode,
    ) -> Option<Self> {
        let mut routines = HashMap::new();
        for package in lowered.packages() {
            for (id, routine) in &package.routine_decls {
                let declared = routine.key == Some(RoutineKey::Declared(*id));
                let origin = routine.declared_at.as_ref().filter(|_| declared);
                if let Some((origin, file)) = origin.and_then(|at| Some((at, at.file.as_ref()?))) {
                    let name = package.identity.display_name.clone();
                    let place = (name, file.to_string(), origin.line, origin.column);
                    routines.insert(place, *id);
                }
            }
        }
        let sources = sources_of(plan, |source, _, decl| {
            let place = place_of(source, decl);
            Some(Body {
                routine: *routines.get(&place)?,
                facts: found.bodies.get(&place)?.clone(),
            })
        })?;
        Some(Self {
            known: Known {
                sources,
                texts: texts_of(&plan.seen()),
                imports: found.imports.clone(),
            },
            code,
        })
    }

    pub(crate) fn code(&self) -> &KeptCode {
        &self.code
    }

    /// This program after `edit`, with the code that came of it.
    pub(crate) fn after(&self, edit: &Edit, found: &Findings, code: KeptCode) -> Option<Self> {
        let sources = sources_of(&edit.bodies, |source, at, decl| {
            let known = self.known.sources.get(&source.key)?.get(at)?.body.clone()?;
            let facts = found.bodies.get(&place_of(source, decl)).cloned();
            Some(Body {
                facts: facts.unwrap_or(known.facts),
                ..known
            })
        })?;
        Some(Self {
            known: Known {
                sources,
                texts: edit.texts.clone(),
                imports: self.known.imports.clone(),
            },
            code,
        })
    }

    /// Finds what has to be compiled for `sources`, in which other bodies may stand,
    /// or nothing if that is not certain.
    fn edit(&self, sources: Vec<SeenSource>) -> Option<Edit> {
        let texts = texts_of(&sources);
        let names = Names::new(&sources, &self.known.imports)?;
        let before: Vec<&Vec<Decl>> = self.known.sources.values().collect();
        let known = |at: DeclAt| &before[at.0][at.1];

        let mut changed = BTreeSet::new();
        let mut declared = HashMap::new();
        for (at, decl) in names.all().filter(|(_, decl)| decl.body.is_some()) {
            let before = known(at);
            match &before.body {
                Some(body) => {
                    declared.insert(body.routine, at);
                    if before.text != decl.text {
                        changed.insert(body.routine);
                    }
                }
                None if before.text != decl.text => return None,
                None => {}
            }
        }
        let routines = &changed | &self.code.users(&changed);
        let roots = routines.iter().filter_map(|id| declared.get(id).copied());
        let needed = self.needed(&names, &known, roots.collect());
        let proven = names.proven();

        let mut left_out = vec![HashMap::new(); sources.len()];
        for (at, _) in names.all().filter(|(_, decl)| decl.body.is_some()) {
            let body = known(at).body.as_ref();
            let body = body.filter(|_| !needed.contains(&at) && !proven.contains(&at));
            if let Some(body) = body {
                left_out[at.0].insert(at.1, body.facts.clone());
            }
        }
        Some(Edit {
            texts,
            lines: Lines::new(&self.known.sources, &sources),
            bodies: Arc::new(plan_of(sources, left_out)),
            routines,
        })
    }

    /// The declarations whose bodies are needed to emit those of `roots` again:
    /// themselves and, as far as names tell, the routines that they reach and that
    /// the program has no function for or writes into others.
    fn needed<'a>(
        &self,
        names: &Names<'_>,
        known: &impl Fn(DeclAt) -> &'a Decl,
        roots: Vec<DeclAt>,
    ) -> tables::HashSet<DeclAt> {
        let held = &self.code.held() - &self.code.inlined();
        let is_held = |at: DeclAt| {
            let body = known(at).body.as_ref();
            body.is_some_and(|body| held.contains(&body.routine))
        };
        // Finalizers run without being named.
        let finalize = name_key("finalize");
        let finalizers = names
            .all()
            .filter(|(_, decl)| decl.names.contains(&finalize));
        let finalizers = finalizers.filter(|(at, _)| !roots.is_empty() && !is_held(*at));
        let finalizers: Vec<DeclAt> = finalizers.map(|(at, _)| at).collect();
        let mut open = roots;
        open.extend(finalizers);
        let mut needed: tables::HashSet<DeclAt> = open.iter().copied().collect();
        while let Some(at) = open.pop() {
            let decl = names.decl(at);
            let used = names.meant(at.0, &decl.uses);
            for next in used.chain(names.meant(at.0, &decl.body_uses)) {
                let next = names.at(next);
                if !is_held(next) && needed.insert(next) {
                    open.push(next);
                }
            }
        }
        needed
    }

    /// Whether errors found for `edit` can be told as they are: every source so
    /// far is one of this program and has the text that the edit is for.
    pub(crate) fn covers(&self, edit: &Edit) -> bool {
        let seen = edit.bodies.seen();
        let mut known = seen
            .iter()
            .map(|one| edit.texts.get(&one.key) == Some(&one.text));
        known.all(|is_known| is_known)
    }

    /// Whether what was compiled for `edit` belongs to this program: no source
    /// came, went or changed meanwhile, and the bodies do with loans what they did.
    pub(crate) fn fits(&self, edit: &Edit, found: &Findings) -> bool {
        let seen = edit.bodies.seen();
        let texts = seen.iter().map(|source| (&source.key, &source.text));
        if !texts.eq(&edit.texts) || found.imports != self.known.imports {
            return false;
        }
        seen.iter().all(|source| {
            let outline = source.outline.as_ref().map(|outline| &outline.decls);
            let decls = outline.into_iter().flatten();
            let mut decls = decls.zip(&self.known.sources[&source.key]);
            decls.all(|(decl, before)| {
                let now = found.bodies.get(&place_of(source, decl));
                let facts = before.body.as_ref().map(|body| &body.facts);
                now.is_none() || facts.is_none() || now == facts
            })
        })
    }

    /// Reads the code of a program behind what it was built from.
    fn read(known: Known, mut from: Reader<'_>) -> Option<Self> {
        let code = KeptCode::read(&mut from)?;
        from.rest.is_empty().then_some(Self { known, code })
    }

    pub(crate) fn write(&self, file: &Path) {
        let mut out = Writer::default();
        out.bytes.extend([0; 8]);
        self.known.write(&mut out);
        self.code.write(&mut out);
        let sum = hash(&out.bytes[8..]);
        out.bytes[..8].copy_from_slice(&sum.to_le_bytes());
        publish(file, &out.bytes);
    }
}

fn texts_of(sources: &[SeenSource]) -> Texts {
    let texts = sources.iter().map(|one| (one.key.clone(), one.text));
    texts.collect()
}

/// The declarations of all sources that were parsed under `plan`, with the
/// bodies that `body` knows.
fn sources_of(
    plan: &BodyPlan,
    body: impl Fn(&SeenSource, usize, &DeclOutline) -> Option<Body>,
) -> Option<Sources> {
    let seen = plan.seen();
    let sources = seen.iter().map(|source| {
        let decls = source.outline.as_ref()?.decls.iter().enumerate();
        let decls = decls.map(|(at, decl)| {
            let separate = decl.body.and_then(|_| body(source, at, decl));
            Decl::new(decl, separate)
        });
        Some((source.key.clone(), decls.collect()))
    });
    sources.collect()
}

/// Where the lines of the sources are since a program was built.
#[derive(Debug, Default)]
pub(crate) struct Lines {
    /// For each file that changed, the first and last row of its declarations
    /// and how far they moved, unless their own text changed.
    files: HashMap<String, Vec<(usize, usize, Option<isize>)>>,
}

impl Lines {
    fn new(before: &Sources, now: &[SeenSource]) -> Self {
        let mut files = HashMap::new();
        for source in now {
            let outline = source.outline.as_ref().map(|outline| &outline.decls);
            let decls = outline.into_iter().flatten();
            let moves = before[&source.key].iter().zip(decls).map(|(old, new)| {
                let by = new.span.start.row as isize - old.first_row as isize;
                let is_same = old.text == new.text;
                (old.first_row, old.last_row, is_same.then_some(by))
            });
            files.insert(source.key.path.clone(), moves.collect());
        }
        Self { files }
    }

    /// Where a line of a file is now, or nothing if that is not certain.
    pub(crate) fn now(&self, file: &str, line: u32) -> Option<u32> {
        let decls = self.files.get(file)?;
        let line = usize::try_from(line).ok()?;
        let first = decls.partition_point(|(_, last, _)| *last < line);
        let around = decls[first..].iter();
        let mut moves = around
            .take_while(|(first, _, _)| *first <= line)
            .map(|(_, _, by)| *by);
        let by = moves.next()??;
        let is_certain = moves.all(|other| other == Some(by));
        let now = line.checked_add_signed(by).filter(|_| is_certain)?;
        now.try_into().ok()
    }
}

fn write_decl(out: &mut Writer, decl: &Decl) {
    out.number(decl.surface);
    out.number(decl.text);
    out.size(decl.first_row);
    out.size(decl.last_row);
    out.flag(decl.body.is_some());
    if let Some(Body { routine, facts }) = &decl.body {
        out.size(routine.0);
        out.flag(facts.plain);
        out.list(&facts.kept, |out, (into, from)| {
            out.data(into);
            out.data(from);
        });
        out.list(&facts.lent, Writer::data);
    }
}

fn read_decl(from: &mut Reader<'_>) -> Option<Decl> {
    Some(Decl {
        surface: from.number()?,
        text: from.number()?,
        first_row: from.size()?,
        last_row: from.size()?,
        body: match from.flag()? {
            false => None,
            true => Some(Body {
                routine: LoweredRoutineId(from.size()?),
                facts: BodyFacts {
                    plain: from.flag()?,
                    kept: from.list(|from| Some((from.text()?, from.text()?)))?,
                    lent: from.list(Reader::text)?,
                },
            }),
        },
    })
}
