//! Which routines are known to be right, kept from one run to the next.
//!
//! The verdict of a routine stands as long as the routine itself and the
//! surface of every declaration that it can reach by name stay the same. A
//! routine with a standing verdict is parsed without its body, so an edit
//! inside of a body has only its own routine checked again.

use fol_parser::outline::{
    hash_bytes, hash_of, name_key, outline, BodyFacts, BodyPlan, DeclOutline, NameKey, SeenSource,
    SourceKey, SourceOutline, SourcePlan,
};
use fol_types::tables;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod reach;
#[cfg(test)]
mod tests;

use reach::Reach;

/// What a compilation is for.
#[derive(Clone, Copy)]
pub(crate) enum Purpose<'a> {
    /// Only errors matter, so what is known to be right can be left out.
    Check,
    /// Every routine is needed.
    Build,
    /// A debug program is built, and kept to change it later.
    Keep(&'a Work),
}

/// Where a routine is declared: its package, its file, and the row and column
/// of its name.
pub(crate) type RoutinePlace = (String, String, usize, usize);

/// The names of the packages that each package imports.
pub(crate) type Imports = BTreeMap<String, BTreeSet<String>>;

/// What a compilation found that later ones need.
#[derive(Debug, Default)]
pub(crate) struct Findings {
    pub(crate) bodies: HashMap<RoutinePlace, BodyFacts>,
    pub(crate) imports: Imports,
}

/// What is compiled of a program, and what was found while doing it.
#[derive(Default)]
pub(crate) struct Work {
    pub(crate) plan: Arc<BodyPlan>,
    pub(crate) found: std::cell::RefCell<Findings>,
}

/// A routine as it was when it was found right.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Verdict {
    /// A hash of the routine and of all that it reaches.
    stands_for: u128,
    surface: u64,
    facts: BodyFacts,
}

/// The verdicts about the routines of one compilation.
#[derive(Debug)]
pub(crate) struct Verdicts {
    file: PathBuf,
    /// Hash of all that can change a verdict but is no source.
    context: u64,
    /// Every source of the compilation with its routines.
    known: BTreeMap<SourceKey, Vec<Verdict>>,
    imports: Imports,
}

impl Verdicts {
    /// Reads the verdicts kept in `directory` for the package `name` under
    /// `context`.
    pub(crate) fn read(directory: &Path, name: &str, context: &str) -> Self {
        let context = hash_bytes(hash_of(compiler_id().as_bytes()), context.as_bytes());
        let file = directory.join(format!("{name}-{context:016x}.checked"));
        let known = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| parse(&text));
        let (known, imports) = known.unwrap_or_default();
        Self {
            file,
            context,
            known,
            imports,
        }
    }

    /// The bodies that the parser can leave out.
    pub(crate) fn plan(&self) -> BodyPlan {
        self.find_plan().unwrap_or_default()
    }

    fn find_plan(&self) -> Option<BodyPlan> {
        let sources = read_sources(self.known.keys())?;
        let names = Names::new(&sources, &self.imports)?;
        let proven = names.proven();

        let mut left_out = vec![HashMap::new(); sources.len()];
        for (at, stands_for) in names.stand_for(self.context) {
            let verdicts = self.known[&sources[at.0].key].iter();
            let mut standing = verdicts.filter(|verdict| verdict.stands_for == stands_for);
            let Some(verdict) = standing.next().filter(|_| !proven.contains(&at)) else {
                continue;
            };
            left_out[at.0].insert(at.1, verdict.facts.clone());
        }
        Some(plan_of(sources, left_out))
    }

    /// Whether what was compiled under a plan may be wrong, because sources
    /// came or went, or a body now does something else with loans.
    pub(crate) fn misled(&self, plan: &BodyPlan, found: &Findings) -> bool {
        if plan.is_empty() {
            return false;
        }
        let seen = plan.seen();
        if !seen.iter().map(|source| &source.key).eq(self.known.keys()) {
            return true;
        }
        seen.iter().any(|source| {
            let before = &self.known[&source.key];
            let Some(outline) = &source.outline else {
                return true;
            };
            separate_bodies(outline).any(|(_, decl)| {
                let now = found.bodies.get(&place_of(source, decl));
                let mut same = before
                    .iter()
                    .filter(|verdict| verdict.surface == decl.surface);
                now.is_some_and(|now| same.any(|verdict| verdict.facts != *now))
            })
        })
    }

    /// Whether the errors found under `plan` can be told as they are: every
    /// source so far was known.
    pub(crate) fn covers(&self, plan: &BodyPlan) -> bool {
        let seen = plan.seen();
        let mut keys = seen.iter().map(|source| &source.key);
        plan.is_empty() || keys.all(|key| self.known.contains_key(key))
    }

    /// Keeps that all sources of `plan` were found right.
    pub(crate) fn keep(&self, plan: &BodyPlan, found: &Findings) {
        let seen = plan.seen();
        let Some(names) = Names::new(&seen, &found.imports) else {
            return;
        };
        let empty = seen.iter().map(|source| (source.key.clone(), Vec::new()));
        let mut known: BTreeMap<SourceKey, Vec<Verdict>> = empty.collect();
        for (at, stands_for) in names.stand_for(self.context) {
            let source = &seen[at.0];
            let decl = names.decl(at);
            if let Some(facts) = found.bodies.get(&place_of(source, decl)) {
                let verdicts = known.get_mut(&source.key).expect("each source is listed");
                verdicts.push(Verdict {
                    stands_for,
                    surface: decl.surface,
                    facts: facts.clone(),
                });
            }
        }
        if known == self.known && found.imports == self.imports {
            return;
        }
        let Some(text) = render(&known, &found.imports) else {
            return;
        };
        publish(&self.file, &text);
    }
}

/// The plan for sources, each with the bodies to leave out of it.
pub(crate) fn plan_of(
    sources: Vec<SeenSource>,
    left_out: Vec<HashMap<usize, BodyFacts>>,
) -> BodyPlan {
    let plans = sources.into_iter().zip(left_out);
    BodyPlan::new(plans.map(|(source, left_out)| SourcePlan { source, left_out }))
}

/// Reads sources again and finds their outlines.
pub(crate) fn read_sources<'a>(
    keys: impl Iterator<Item = &'a SourceKey>,
) -> Option<Vec<SeenSource>> {
    let sources = fol_stack::map_parallel(keys.collect(), |key: &SourceKey| {
        let text = fol_stream::read_source_text(Path::new(&key.path)).ok()?;
        let shown = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let characters: Vec<char> = shown.chars().collect();
        Some(SeenSource {
            key: key.clone(),
            text: hash_of(text.as_bytes()),
            outline: Some(Arc::new(outline(&characters)?)),
        })
    });
    sources.into_iter().collect()
}

/// Writes a file at once, or leaves it as it was.
pub(crate) fn publish(file: &Path, text: impl AsRef<[u8]>) {
    let fresh = file.with_extension(format!("{}", std::process::id()));
    let kept = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&fresh, text))
        .and_then(|()| std::fs::rename(&fresh, file));
    if kept.is_err() {
        let _ = std::fs::remove_file(&fresh);
    }
}

/// What tells this compiler from others.
pub(crate) fn compiler_id() -> String {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let program = std::env::current_exe().and_then(std::fs::metadata);
        let built = program.ok().and_then(|program| {
            let changed = program.modified().ok()?;
            let since = changed.duration_since(std::time::UNIX_EPOCH).ok()?;
            Some((program.len(), since.as_nanos()))
        });
        format!("{} {built:?}", env!("CARGO_PKG_VERSION"))
    })
    .clone()
}

fn separate_bodies(outline: &SourceOutline) -> impl Iterator<Item = (usize, &DeclOutline)> {
    let decls = outline.decls.iter().enumerate();
    decls.filter(|(_, decl)| decl.body.is_some())
}

pub(crate) fn place_of(source: &SeenSource, decl: &DeclOutline) -> RoutinePlace {
    let place = decl.name_place.unwrap_or_default();
    let key = &source.key;
    (key.package.clone(), key.path.clone(), place.row, place.col)
}

/// A declaration by the number of its source and its own number there.
pub(crate) type DeclAt = (usize, usize);

/// The declarations of all sources by the names that lead to them.
pub(crate) struct Names<'a> {
    sources: Vec<(&'a SeenSource, &'a SourceOutline)>,
    /// The number of the package of each source.
    packages: Vec<usize>,
    /// Whether the first package sees the names of the second.
    sees: Vec<Vec<bool>>,
    /// Every declaration in order, and the names that lead to each.
    decls: Vec<DeclAt>,
    declared: tables::HashMap<NameKey, Vec<usize>>,
}

impl<'a> Names<'a> {
    pub(crate) fn new(seen: &'a [SeenSource], imports: &Imports) -> Option<Self> {
        let sources = seen
            .iter()
            .map(|source| Some((source, &**source.outline.as_ref()?)));
        let sources: Vec<_> = sources.collect::<Option<_>>()?;
        let mut decls = Vec::new();
        let mut declared: tables::HashMap<NameKey, Vec<usize>> = tables::HashMap::default();
        for (source, (_, outline)) in sources.iter().enumerate() {
            for (number, decl) in outline.decls.iter().enumerate() {
                for name in &decl.names {
                    declared.entry(*name).or_default().push(decls.len());
                }
                decls.push((source, number));
            }
        }
        let packages: BTreeSet<&str> = seen.iter().map(|one| one.key.package.as_str()).collect();
        let packages: Vec<&str> = packages.into_iter().collect();
        let number = |name: &str| packages.binary_search(&name).ok();
        let sees = packages.iter().map(|package| {
            let mut sees = vec![false; packages.len()];
            let mut open = vec![*package];
            while let Some(next) = open.pop() {
                if let Some(at) = number(next) {
                    if !std::mem::replace(&mut sees[at], true) {
                        let further = imports.get(next).into_iter().flatten();
                        open.extend(further.map(String::as_str));
                    }
                }
            }
            sees
        });
        Some(Self {
            sees: sees.collect(),
            packages: seen
                .iter()
                .map(|one| number(&one.key.package))
                .collect::<Option<_>>()?,
            sources,
            decls,
            declared,
        })
    }

    /// The declaration with a number among those of all sources.
    pub(crate) fn at(&self, number: usize) -> DeclAt {
        self.decls[number]
    }

    pub(crate) fn decl(&self, (source, number): DeclAt) -> &'a DeclOutline {
        &self.sources[source].1.decls[number]
    }

    pub(crate) fn all(&self) -> impl Iterator<Item = (DeclAt, &'a DeclOutline)> + '_ {
        self.decls.iter().map(|&at| (at, self.decl(at)))
    }

    /// The declarations that `names` mean in the source `source`.
    pub(crate) fn meant<'b>(
        &'b self,
        source: usize,
        names: &'b [NameKey],
    ) -> impl Iterator<Item = usize> + 'b {
        let sees = &self.sees[self.packages[source]];
        let found = names.iter().filter_map(|name| self.declared.get(name));
        found
            .flatten()
            .copied()
            .filter(|&decl| sees[self.packages[self.decls[decl].0]])
    }

    /// The declarations that proofs look into, and those that owe one.
    pub(crate) fn proven(&self) -> tables::HashSet<DeclAt> {
        let lawful = self.all().filter(|(_, decl)| decl.standard && decl.proves);
        let lawful: tables::HashSet<_> = lawful.flat_map(|(_, decl)| &decl.names).collect();
        // A type that claims a standard with laws owes proofs of them.
        let proofs = self
            .all()
            .filter(|(_, decl)| decl.proves || decl.uses.iter().any(|name| lawful.contains(name)));
        let mut open: Vec<DeclAt> = proofs.map(|(at, _)| at).collect();
        // A routine runs the finalizers of its values without naming them.
        if self.all().any(|(_, decl)| decl.promises) {
            let finalizers = self.declared.get(&name_key("finalize"));
            open.extend(finalizers.into_iter().flatten().map(|&at| self.decls[at]));
        }
        let mut proven = tables::HashSet::default();
        while let Some(at) = open.pop() {
            if proven.insert(at) {
                let decl = self.decl(at);
                let meant = self
                    .meant(at.0, &decl.uses)
                    .chain(self.meant(at.0, &decl.body_uses));
                open.extend(meant.map(|decl| self.decls[decl]));
            }
        }
        let demanding = self.all().filter(|(_, decl)| decl.requires);
        let demanding: tables::HashSet<_> = demanding.flat_map(|(_, decl)| &decl.names).collect();
        let owing = self
            .all()
            .filter(|(_, decl)| decl.body_uses.iter().any(|name| demanding.contains(name)));
        proven.extend(owing.map(|(at, _)| at));
        proven
    }

    /// For each routine with a separate body, a hash of itself and of all the
    /// surfaces that it reaches.
    fn stand_for(&self, context: u64) -> Vec<(DeclAt, u128)> {
        let numbers = (0..self.decls.len()).collect();
        let edges: Vec<Vec<usize>> = fol_stack::map_parallel(numbers, |decl: usize| {
            let at = self.decls[decl];
            let mut edges: Vec<_> = self.meant(at.0, &self.decl(at).uses).collect();
            edges.sort_unstable();
            edges.dedup();
            edges
        });
        let reach = Reach::new(&edges);
        let places: Vec<u64> = (0..self.sources.len()).map(|at| self.place(at)).collect();
        let surfaces: Vec<u128> = self
            .all()
            .map(|(at, decl)| wide_hash(context, &[places[at.0], decl.surface]))
            .collect();

        let routines = (0..self.decls.len()).filter(|&decl| {
            let at = self.decls[decl];
            self.decl(at).body.is_some()
        });
        let empty = || reach::Set::new(self.decls.len());
        fol_stack::map_parallel_with(routines.collect(), empty, |reached, decl: usize| {
            let at = self.decls[decl];
            let outline = self.decl(at);
            reached.clear();
            reached.extend(reach.from(decl));
            for meant in self.meant(at.0, &outline.body_uses) {
                if !reached.contains(meant) {
                    reached.extend(reach.from(meant));
                }
            }
            let own = wide_hash(
                !context,
                &[places[at.0], outline.surface, outline.body_text],
            );
            let sum = reached
                .iter()
                .fold(own, |sum, decl| sum.wrapping_add(surfaces[decl]));
            (at, sum)
        })
    }

    /// A hash of which file a source is and as what it is read.
    fn place(&self, source: usize) -> u64 {
        let SourceKey {
            path,
            package,
            namespace,
        } = &self.sources[source].0.key;
        hash_of(format!("{path}\n{package}\n{namespace}").as_bytes())
    }
}

fn wide_hash(context: u64, parts: &[u64]) -> u128 {
    let half = |start: u64| {
        let hash = parts
            .iter()
            .fold(start, |hash, part| hash_bytes(hash, &part.to_le_bytes()));
        (hash ^ hash >> 32).wrapping_mul(0x9e37_79b9_7f4a_7c15)
    };
    u128::from(half(hash_bytes(context, b"one"))) << 64
        | u128::from(half(hash_bytes(context, b"two")))
}

/// Writes verdicts as lines of fields, unless a field does not fit in one.
fn render(known: &BTreeMap<SourceKey, Vec<Verdict>>, imports: &Imports) -> Option<String> {
    let mut text = String::new();
    for (package, imported) in imports {
        text.push_str(&format!("package\t{package}"));
        imported
            .iter()
            .for_each(|name| text.push_str(&format!("\t{name}")));
        text.push('\n');
    }
    for (key, verdicts) in known {
        let fields = [&key.path, &key.package, &key.namespace];
        if fields.iter().any(|field| field.contains(['\t', '\n'])) {
            return None;
        }
        text.push_str(&format!(
            "source\t{}\t{}\t{}\n",
            key.path, key.package, key.namespace
        ));
        for verdict in verdicts {
            let facts = &verdict.facts;
            let kept = facts
                .kept
                .iter()
                .map(|(into, from)| format!("{into}<{from}"));
            text.push_str(&format!(
                "body\t{:032x}\t{:016x}\t{}\t{}\t{}\n",
                verdict.stands_for,
                verdict.surface,
                u8::from(facts.plain),
                kept.collect::<Vec<_>>().join(","),
                facts.lent.join(",")
            ));
        }
    }
    text.push_str("end\n");
    Some(text)
}

fn parse(text: &str) -> Option<(BTreeMap<SourceKey, Vec<Verdict>>, Imports)> {
    let list = |field: &str| -> Vec<String> {
        let parts = field.split(',').filter(|part| !part.is_empty());
        parts.map(str::to_string).collect()
    };
    let mut known: BTreeMap<SourceKey, Vec<Verdict>> = BTreeMap::new();
    let mut imports = Imports::new();
    let mut verdicts = None;
    for line in text.strip_suffix("end\n")?.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        match fields.as_slice() {
            ["package", package, imported @ ..] => {
                let imported = imported.iter().map(|name| name.to_string());
                imports.insert(package.to_string(), imported.collect());
            }
            ["source", path, package, namespace] => {
                let key = SourceKey {
                    path: path.to_string(),
                    package: package.to_string(),
                    namespace: namespace.to_string(),
                };
                verdicts = Some(known.entry(key).or_default());
            }
            ["body", stands_for, surface, plain, kept, lent] => {
                let pair = |kept: String| {
                    let (into, from) = kept.split_once('<')?;
                    Some((into.to_string(), from.to_string()))
                };
                verdicts.as_mut()?.push(Verdict {
                    stands_for: u128::from_str_radix(stands_for, 16).ok()?,
                    surface: u64::from_str_radix(surface, 16).ok()?,
                    facts: BodyFacts {
                        plain: *plain == "1",
                        kept: list(kept).into_iter().map(pair).collect::<Option<_>>()?,
                        lent: list(lent),
                    },
                });
            }
            _ => return None,
        }
    }
    Some((known, imports))
}
