//! What was checked or built before, used again while nothing changed.
//!
//! A result stands as long as the compiler, the settings, the environment and
//! every source below the roots of its packages are the same, and its products
//! lie untouched where they were put.

use crate::proof::ProofSummary;
use crate::verdicts::compiler_id;
use fol_lower::LoweredWorkspace;
use fol_stream::is_ignored_dir_name;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(test)]
mod tests;

/// The step in which file systems may count the time of a change.
const CLOCK_STEP: Duration = Duration::from_millis(20);

/// Starts the names of the variables that change what the compiler does.
const VARIABLES: [&str; 3] = ["FOL_", "CC", "AR"];

/// A result that still stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kept {
    pub products: Vec<PathBuf>,
    pub proofs: ProofSummary,
}

/// The place of one result.
#[derive(Debug)]
pub(crate) struct Standing {
    file: PathBuf,
    started: SystemTime,
}

impl Standing {
    /// The result with the name `name` under `settings`, kept in `directory`.
    pub(crate) fn of(directory: &Path, name: &str, settings: &str) -> Self {
        let mut variables: Vec<_> = std::env::vars_os()
            .filter(|(name, _)| {
                let name = name.to_string_lossy();
                VARIABLES.iter().any(|start| name.starts_with(start))
            })
            .collect();
        variables.sort();
        let context = format!("{}\n{settings}\n{variables:?}", compiler_id());
        let context = hash(context.as_bytes());
        Self {
            file: directory.join(format!("{name}-{context:016x}.standing")),
            started: SystemTime::now(),
        }
    }

    /// Another file for the same result.
    pub(crate) fn beside(&self, extension: &str) -> PathBuf {
        self.file.with_extension(extension)
    }

    /// The result, unless a source or a product changed since.
    pub(crate) fn read(&self) -> Option<Kept> {
        let text = std::fs::read_to_string(&self.file).ok()?;
        let mut kept = Kept {
            products: Vec::new(),
            proofs: ProofSummary::default(),
        };
        for line in text.strip_suffix("end\n")?.lines() {
            let fields: Vec<_> = line.split('\t').collect();
            match fields.as_slice() {
                ["sources", root, sum] => {
                    let (now, _) = sources(Path::new(root))?;
                    (format!("{now:016x}") == *sum).then_some(())?;
                }
                ["product", path, state] => {
                    let path = PathBuf::from(path);
                    (state_of(&path)? == *state).then_some(())?;
                    kept.products.push(path);
                }
                ["proofs", theorems, has_proofs] => {
                    kept.proofs.theorems = theorems.parse().ok()?;
                    kept.proofs.cached = kept.proofs.theorems;
                    kept.proofs.has_proofs = *has_proofs == "true";
                }
                ["axiom", line] => kept.proofs.axioms.push(line.to_string()),
                _ => return None,
            }
        }
        Some(kept)
    }

    /// Keeps a result of the sources below `roots`, unless a source changed meanwhile.
    pub(crate) fn keep(&self, roots: &[PathBuf], products: &[PathBuf], proofs: &ProofSummary) {
        if let Some(text) = self.render(roots, products, proofs) {
            crate::verdicts::publish(&self.file, &text);
        }
    }

    fn render(
        &self,
        roots: &[PathBuf],
        products: &[PathBuf],
        proofs: &ProofSummary,
    ) -> Option<String> {
        let mut text = String::new();
        let mut line = |fields: &[&str]| {
            let fits = !fields.iter().any(|field| field.contains(['\t', '\n']));
            text.push_str(&fields.join("\t"));
            text.push('\n');
            fits.then_some(())
        };
        for root in roots {
            let (sum, changed) = sources(root)?;
            (changed + CLOCK_STEP < self.started).then_some(())?;
            line(&["sources", root.to_str()?, &format!("{sum:016x}")])?;
        }
        for product in products {
            line(&["product", product.to_str()?, &state_of(product)?])?;
        }
        let has_proofs = proofs.has_proofs.to_string();
        line(&["proofs", &proofs.theorems.to_string(), &has_proofs])?;
        for axiom in &proofs.axioms {
            line(&["axiom", axiom])?;
        }
        text.push_str("end\n");
        Some(text)
    }
}

/// Where the sources of a lowered program lie: the roots of its packages, each
/// inside of no other, and the assembly files outside of them.
pub(crate) fn roots_of(lowered: &LoweredWorkspace) -> Vec<PathBuf> {
    let packages = lowered.packages();
    let packages = packages.map(|package| PathBuf::from(&package.identity.canonical_root));
    let mut roots: BTreeSet<PathBuf> = packages.collect();
    for package in lowered.packages() {
        for routine in package.routine_decls.values() {
            let spec = routine.asm_spec.as_ref();
            roots.extend(spec.and_then(|spec| spec.external_file.as_ref().map(PathBuf::from)));
        }
    }
    let is_ignored =
        |step: std::path::Component| is_ignored_dir_name(&step.as_os_str().to_string_lossy());
    let covers = |outer: &Path, inner: &Path| {
        let rest = inner.strip_prefix(outer).ok();
        let mut steps = rest.into_iter().flat_map(Path::components);
        outer != inner && rest.is_some() && !steps.any(is_ignored)
    };
    let is_covered = |root: &PathBuf| roots.iter().any(|outer| covers(outer, root));
    roots
        .iter()
        .filter(|root| !is_covered(root))
        .cloned()
        .collect()
}

/// A hash of the names and texts of all sources below `root`, and the time of
/// the last change to one or to a folder of them. Of a link to a folder only the target counts, as
/// it lies below the root too.
fn sources(root: &Path) -> Option<(u64, SystemTime)> {
    let mut open = vec![root.to_path_buf()];
    let mut found = Vec::new();
    let mut changed = UNIX_EPOCH;
    while let Some(path) = open.pop() {
        if path.is_file() {
            let text = std::fs::read(&path).ok()?;
            changed = changed.max(changed_at(&path)?);
            found.push((path, hash(&text)));
            continue;
        }
        changed = changed.max(changed_at(&path)?);
        for entry in std::fs::read_dir(&path).ok()? {
            let entry = entry.ok()?;
            let (path, kind) = (entry.path(), entry.file_type().ok()?);
            if is_ignored_dir_name(&entry.file_name().to_string_lossy()) {
                continue;
            }
            let extension = path.extension().and_then(OsStr::to_str);
            if kind.is_symlink() && path.is_dir() {
                let target = std::fs::read_link(&path).ok()?;
                let target = hash(target.as_os_str().as_encoded_bytes());
                found.push((path, target));
            } else if kind.is_dir() || matches!(extension, Some("fol" | "asm")) {
                open.push(path);
            }
        }
    }
    found.sort();
    let sum = found.iter().fold(0, |sum, (path, text)| {
        mix(mix(sum, hash(path.as_os_str().as_encoded_bytes())), *text)
    });
    Some((sum, changed))
}

/// When a file or folder was changed, moved or given another time.
fn changed_at(path: &Path) -> Option<SystemTime> {
    let known = std::fs::metadata(path).ok()?;
    let changed = known.modified().ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let seconds = u64::try_from(known.ctime()).ok()?;
        let nanoseconds = u32::try_from(known.ctime_nsec()).ok()?;
        let noted = UNIX_EPOCH + Duration::new(seconds, nanoseconds);
        Some(changed.max(noted))
    }
    #[cfg(not(unix))]
    Some(changed)
}

/// The length of a file and the time of its last change.
fn state_of(path: &Path) -> Option<String> {
    let known = std::fs::metadata(path).ok()?;
    let changed = known.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(format!("{}@{}", known.len(), changed.as_nanos()))
}

/// Multiplies two numbers and joins the halves of the product.
fn mix(one: u64, two: u64) -> u64 {
    const ODD: u64 = 0x9e37_79b9_7f4a_7c15;
    const OTHER: u64 = 0xc2b2_ae3d_27d4_eb4f;
    let product = u128::from(one ^ ODD) * u128::from(two ^ OTHER);
    (product >> 64) as u64 ^ product as u64
}

/// The hash of `bytes`, eight at a time.
pub(crate) fn hash(bytes: &[u8]) -> u64 {
    let words = bytes.chunks(8).map(|chunk| {
        let mut word = [0; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        u64::from_le_bytes(word)
    });
    words.fold(bytes.len() as u64, |sum, word| {
        mix(sum, word).rotate_left(23) ^ word
    })
}
