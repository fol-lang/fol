//! Which sources are known to be right, kept from one run to the next.
//!
//! The verdict of a source stands as long as its own text and the surface of
//! every declaration that it can reach by name stay the same. A source with a
//! standing verdict is parsed without its routine bodies, so an edit inside of
//! a body has only its own source checked again.

use fol_parser::outline::{
    hash_bytes, hash_of, outline, BodyFacts, BodyPlan, DeclOutline, NameKey, SeenSource, SourceKey,
    SourceOutline, SourcePlan,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(test)]
mod tests;

/// What a compilation is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// Only errors matter.
    Check,
    /// Every routine that the entry package can reach is needed.
    Build,
    /// Every routine is needed.
    Whole,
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

/// A source as it was when it was found right.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Verdict {
    key: SourceKey,
    /// A hash of the text and of all that it reaches.
    stands_for: u128,
    /// For each routine with a separate body, its surface and its facts.
    facts: Vec<(usize, u64, BodyFacts)>,
}

/// The verdicts about the sources of one compilation.
#[derive(Debug)]
pub(crate) struct Verdicts {
    file: PathBuf,
    purpose: Purpose,
    /// The package that is compiled.
    entry: String,
    /// Hash of all that can change a verdict but is no source.
    context: u64,
    known: BTreeMap<SourceKey, Verdict>,
    imports: Imports,
}

impl Verdicts {
    /// Reads the verdicts kept in `directory` for the package `name` under
    /// `context`, which is compiled as `entry`.
    pub(crate) fn read(
        directory: &Path,
        name: &str,
        entry: String,
        context: &str,
        purpose: Purpose,
    ) -> Self {
        let context = hash_bytes(hash_of(compiler_id().as_bytes()), context.as_bytes());
        let file = directory.join(format!("{name}-{context:016x}.checked"));
        let known = match purpose {
            Purpose::Whole => None,
            _ => std::fs::read_to_string(&file)
                .ok()
                .and_then(|text| parse(&text)),
        };
        let (known, imports) = known.unwrap_or_default();
        Self {
            file,
            purpose,
            entry,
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
        if self.known.is_empty() {
            return None;
        }
        let known: Vec<_> = self.known.values().collect();
        let sources = fol_stack::map_parallel(known, |verdict| {
            let text = fol_stream::read_source_text(Path::new(&verdict.key.path)).ok()?;
            let shown = text.strip_prefix('\u{feff}').unwrap_or(&text);
            let characters: Vec<char> = shown.chars().collect();
            Some(SeenSource {
                key: verdict.key.clone(),
                text: hash_of(text.as_bytes()),
                outline: Some(Arc::new(outline(&characters)?)),
            })
        });
        let sources: Vec<SeenSource> = sources.into_iter().collect::<Option<_>>()?;
        let names = Names::new(&sources, &self.imports)?;
        let mut needed = names.proven();
        if self.purpose == Purpose::Build {
            needed.extend(names.needed_by(&self.entry));
        }

        let standing = names.stand_for(self.context);
        let mut plans = HashMap::new();
        for (at, (source, stands_for)) in sources.iter().zip(standing).enumerate() {
            let verdict = &self.known[&source.key];
            if verdict.stands_for != stands_for {
                continue;
            }
            let left_out = verdict.facts.iter();
            let left_out = left_out
                .filter(|(decl, ..)| !needed.contains(&(at, *decl)))
                .map(|(decl, _, facts)| (*decl, facts.clone()));
            let plan = SourcePlan {
                text: source.text,
                left_out: left_out.collect(),
            };
            plans.insert(source.key.clone(), plan);
        }
        Some(BodyPlan::new(plans))
    }

    /// Whether what was compiled under a plan may be wrong, because sources
    /// came or went, or a body now does something else with loans.
    pub(crate) fn misled(&self, plan: &BodyPlan, found: &Findings) -> bool {
        if self.known.is_empty() {
            return false;
        }
        let seen = plan.seen();
        if !seen.iter().map(|source| &source.key).eq(self.known.keys()) {
            return true;
        }
        seen.iter().any(|source| {
            let before = &self.known[&source.key].facts;
            let Some(outline) = &source.outline else {
                return true;
            };
            separate_bodies(outline).any(|(_, decl)| {
                let now = found.bodies.get(&place_of(source, decl));
                let mut same = before
                    .iter()
                    .filter(|(_, surface, _)| *surface == decl.surface);
                now.is_some_and(|now| same.any(|(_, _, facts)| facts != now))
            })
        })
    }

    /// Whether the errors found under `plan` can be told as they are: every
    /// source so far was known.
    pub(crate) fn covers(&self, plan: &BodyPlan) -> bool {
        let seen = plan.seen();
        let mut keys = seen.iter().map(|source| &source.key);
        self.known.is_empty() || keys.all(|key| self.known.contains_key(key))
    }

    /// Keeps that all sources of `plan` were found right.
    pub(crate) fn keep(&self, plan: &BodyPlan, found: &Findings) {
        if self.purpose == Purpose::Whole {
            return;
        }
        let seen = plan.seen();
        let Some(names) = Names::new(&seen, &found.imports) else {
            return;
        };
        let standing = names.stand_for(self.context);
        let verdicts = seen.iter().zip(standing).map(|(source, stands_for)| {
            let outline = source.outline.as_deref();
            let facts = outline.into_iter().flat_map(separate_bodies);
            Verdict {
                key: source.key.clone(),
                stands_for,
                facts: facts
                    .filter_map(|(at, decl)| {
                        let facts = found.bodies.get(&place_of(source, decl))?;
                        Some((at, decl.surface, facts.clone()))
                    })
                    .collect(),
            }
        });
        let verdicts: Vec<_> = verdicts.collect();
        if verdicts.iter().eq(self.known.values()) && found.imports == self.imports {
            return;
        }
        let Some(text) = render(&verdicts, &found.imports) else {
            return;
        };
        let fresh = self.file.with_extension(format!("{}", std::process::id()));
        let kept = self
            .file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&fresh, text))
            .and_then(|()| std::fs::rename(&fresh, &self.file));
        if kept.is_err() {
            let _ = std::fs::remove_file(&fresh);
        }
    }
}

/// What tells this compiler from others.
fn compiler_id() -> String {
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

fn place_of(source: &SeenSource, decl: &DeclOutline) -> RoutinePlace {
    let place = decl.name_place.unwrap_or_default();
    let key = &source.key;
    (key.package.clone(), key.path.clone(), place.row, place.col)
}

/// A declaration by the number of its source and its own number there.
type DeclAt = (usize, usize);

/// The declarations of all sources by the names that lead to them.
struct Names<'a> {
    sources: Vec<(&'a SeenSource, &'a SourceOutline)>,
    /// The number of the package of each source.
    packages: Vec<usize>,
    /// Whether the first package sees the names of the second.
    sees: Vec<Vec<bool>>,
    declared: HashMap<NameKey, Vec<DeclAt>>,
}

impl<'a> Names<'a> {
    fn new(seen: &'a [SeenSource], imports: &Imports) -> Option<Self> {
        let sources = seen
            .iter()
            .map(|source| Some((source, &**source.outline.as_ref()?)));
        let sources: Vec<_> = sources.collect::<Option<_>>()?;
        let mut declared: HashMap<NameKey, Vec<DeclAt>> = HashMap::new();
        for (at, (_, outline)) in sources.iter().enumerate() {
            for (number, decl) in outline.decls.iter().enumerate() {
                for name in &decl.names {
                    declared.entry(*name).or_default().push((at, number));
                }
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
            declared,
        })
    }

    fn decl(&self, (source, number): DeclAt) -> &'a DeclOutline {
        &self.sources[source].1.decls[number]
    }

    fn decls(&self) -> impl Iterator<Item = (DeclAt, &'a DeclOutline)> + '_ {
        self.sources
            .iter()
            .enumerate()
            .flat_map(|(at, (_, outline))| {
                let decls = outline.decls.iter().enumerate();
                decls.map(move |(number, decl)| ((at, number), decl))
            })
    }

    /// The declarations that the names in `from` lead to, on through what
    /// these use.
    fn reach(&self, from: impl IntoIterator<Item = DeclAt>, with_bodies: bool) -> HashSet<DeclAt> {
        let mut open = Vec::new();
        let mut asked = HashSet::new();
        let mut ask = |at: DeclAt, bodies: bool, open: &mut Vec<_>| {
            let decl = self.decl(at);
            let package = self.packages[at.0];
            let bodies = decl.body_uses.iter().filter(|_| bodies);
            let names = decl.uses.iter().chain(bodies);
            open.extend(
                names
                    .map(|name| (*name, package))
                    .filter(|name| asked.insert(*name)),
            );
        };
        for at in from {
            ask(at, true, &mut open);
        }
        let mut reached = HashSet::new();
        while let Some((name, package)) = open.pop() {
            let sees = &self.sees[package];
            let found = self.declared.get(&name).into_iter().flatten();
            for &at in found.filter(|at| sees[self.packages[at.0]]) {
                if reached.insert(at) {
                    ask(at, with_bodies, &mut open);
                }
            }
        }
        reached
    }

    /// The declarations that proofs look into, and those that owe one.
    fn proven(&self) -> HashSet<DeclAt> {
        let lawful = self
            .decls()
            .filter(|(_, decl)| decl.standard && decl.proves);
        let lawful: HashSet<_> = lawful.flat_map(|(_, decl)| &decl.names).collect();
        // A type that claims a standard with laws owes proofs of them.
        let proofs = self
            .decls()
            .filter(|(_, decl)| decl.proves || decl.uses.iter().any(|name| lawful.contains(name)));
        let mut proven = self.reach(proofs.map(|(at, _)| at), true);
        let demanding = self.decls().filter(|(_, decl)| decl.requires);
        let demanding: HashSet<_> = demanding.flat_map(|(_, decl)| &decl.names).collect();
        let owing = self
            .decls()
            .filter(|(_, decl)| decl.body_uses.iter().any(|name| demanding.contains(name)));
        proven.extend(owing.map(|(at, _)| at));
        proven
    }

    /// The declarations that the package `entry` needs, bodies included.
    fn needed_by(&self, entry: &str) -> HashSet<DeclAt> {
        let own = self.decls().map(|(at, _)| at);
        let own: Vec<_> = own
            .filter(|at| self.sources[at.0].0.key.package == entry)
            .collect();
        let mut needed = self.reach(own.iter().copied(), true);
        needed.extend(own);
        needed
    }

    /// For each source, a hash of its text and of the surfaces it reaches.
    fn stand_for(&self, context: u64) -> Vec<u128> {
        let numbers = (0..self.sources.len()).collect();
        fol_stack::map_parallel(numbers, |at: usize| {
            let (source, outline) = self.sources[at];
            let own = (0..outline.decls.len()).map(|number| (at, number));
            let mut reached: Vec<_> = self
                .reach(own, false)
                .into_iter()
                .map(|at| (self.place(at.0), self.decl(at).surface))
                .collect();
            reached.sort_unstable();
            let mut halves = [context, !context];
            for half in &mut halves {
                *half = hash_bytes(*half, &self.place(at).to_le_bytes());
                *half = hash_bytes(*half, &source.text.to_le_bytes());
                for (place, surface) in &reached {
                    *half = hash_bytes(*half, &place.to_le_bytes());
                    *half = hash_bytes(*half, &surface.to_le_bytes());
                }
            }
            u128::from(halves[0]) << 64 | u128::from(halves[1])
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

/// Writes verdicts as lines of fields, unless a field does not fit in one.
fn render(verdicts: &[Verdict], imports: &Imports) -> Option<String> {
    let mut text = String::new();
    for (package, imported) in imports {
        text.push_str(&format!("package\t{package}"));
        imported
            .iter()
            .for_each(|name| text.push_str(&format!("\t{name}")));
        text.push('\n');
    }
    for verdict in verdicts {
        let key = &verdict.key;
        let fields = [&key.path, &key.package, &key.namespace];
        if fields.iter().any(|field| field.contains(['\t', '\n'])) {
            return None;
        }
        text.push_str(&format!(
            "source\t{:032x}\t{}\t{}\t{}\n",
            verdict.stands_for, key.path, key.package, key.namespace
        ));
        for (decl, surface, facts) in &verdict.facts {
            let kept = facts
                .kept
                .iter()
                .map(|(into, from)| format!("{into}<{from}"));
            text.push_str(&format!(
                "body\t{decl}\t{surface:016x}\t{}\t{}\t{}\n",
                u8::from(facts.plain),
                kept.collect::<Vec<_>>().join(","),
                facts.lent.join(",")
            ));
        }
    }
    text.push_str("end\n");
    Some(text)
}

fn parse(text: &str) -> Option<(BTreeMap<SourceKey, Verdict>, Imports)> {
    let list = |field: &str| -> Vec<String> {
        let parts = field.split(',').filter(|part| !part.is_empty());
        parts.map(str::to_string).collect()
    };
    let mut verdicts: Vec<Verdict> = Vec::new();
    let mut imports = Imports::new();
    for line in text.strip_suffix("end\n")?.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        match fields.as_slice() {
            ["package", package, imported @ ..] => {
                let imported = imported.iter().map(|name| name.to_string());
                imports.insert(package.to_string(), imported.collect());
            }
            ["source", stands_for, path, package, namespace] => verdicts.push(Verdict {
                key: SourceKey {
                    path: path.to_string(),
                    package: package.to_string(),
                    namespace: namespace.to_string(),
                },
                stands_for: u128::from_str_radix(stands_for, 16).ok()?,
                facts: Vec::new(),
            }),
            ["body", decl, surface, plain, kept, lent] => {
                let pair = |kept: String| {
                    let (into, from) = kept.split_once('<')?;
                    Some((into.to_string(), from.to_string()))
                };
                let facts = BodyFacts {
                    plain: *plain == "1",
                    kept: list(kept).into_iter().map(pair).collect::<Option<_>>()?,
                    lent: list(lent),
                };
                let surface = u64::from_str_radix(surface, 16).ok()?;
                let verdict = verdicts.last_mut()?;
                verdict.facts.push((decl.parse().ok()?, surface, facts));
            }
            _ => return None,
        }
    }
    let verdicts = verdicts.into_iter();
    Some((
        verdicts
            .map(|verdict| (verdict.key.clone(), verdict))
            .collect(),
        imports,
    ))
}
