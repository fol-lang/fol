//! Finds the C library that programs of this computer run with.

use super::object::{loader_of, offers, Refusal};
use fol_types::tables::HashMap;
use std::path::{Path, PathBuf};

/// The loader of dynamic programs, and the directory of the libraries that it
/// belongs to.
pub struct Host {
    pub loader: String,
    directory: PathBuf,
}

/// What a program takes from a library.
pub struct Import {
    pub library: &'static str,
    pub version: Option<String>,
}

const LOADER: &str = "/lib64/ld-linux-x86-64.so.2";
/// The libraries that hold the functions which the runtime may call, in the
/// order in which they are searched.
const LIBRARIES: [&str; 4] = ["libc.so.6", "libm.so.6", "libpthread.so.0", "libdl.so.2"];

impl Import {
    /// A function of the C library in any version.
    pub fn usual() -> Self {
        Self {
            library: LIBRARIES[0],
            version: None,
        }
    }
}

impl Host {
    /// The loader of the C compiler in a Nix shell, the usual one, or that of a
    /// program that every system has.
    pub fn find() -> Option<Self> {
        let shell = std::env::var_os("NIX_CC").and_then(|compiler| {
            let named = Path::new(&compiler).join("nix-support/dynamic-linker");
            Some(std::fs::read_to_string(named).ok()?.trim().to_string())
        });
        let candidates = shell.into_iter().chain([LOADER.to_string()]);
        let programs = ["/bin/sh", "/usr/bin/env"].into_iter();
        let loader_of = |program| loader_of(&std::fs::read(Path::new(program)).ok()?);
        candidates
            .chain(programs.filter_map(loader_of))
            .find_map(Self::with_loader)
    }

    /// Takes a loader that lies beside its C library.
    fn with_loader(loader: String) -> Option<Self> {
        if !loader.ends_with("/ld-linux-x86-64.so.2") {
            return None;
        }
        let file = std::fs::canonicalize(&loader).ok()?;
        let directory = file.parent()?.to_path_buf();
        let is_whole = directory.join(LIBRARIES[0]).is_file();
        is_whole.then_some(Self { loader, directory })
    }

    /// Tells this C library from others.
    pub fn name(&self) -> String {
        format!("{} {}", self.loader, self.directory.display())
    }

    /// Finds the library and the version of each function.
    pub fn imports<'a>(
        &self,
        names: impl IntoIterator<Item = &'a str>,
    ) -> Result<Vec<(&'a str, Import)>, Refusal> {
        let mut left: Vec<&str> = names.into_iter().collect();
        let mut found: HashMap<&str, Import> = HashMap::default();
        for library in LIBRARIES {
            let missing = |name: &&&str| !found.contains_key(**name);
            let wanted: Vec<&str> = left.iter().filter(missing).copied().collect();
            if wanted.is_empty() {
                break;
            }
            let Ok(file) = std::fs::read(self.directory.join(library)) else {
                continue;
            };
            let offered = offers(&file)?;
            for name in wanted {
                if let Some(version) = offered.get(name) {
                    let version = version.map(str::to_string);
                    found.insert(name, Import { library, version });
                }
            }
        }
        left.sort_unstable();
        left.into_iter()
            .map(|name| match found.remove(name) {
                Some(import) => Ok((name, import)),
                None => Err(format!("the C library has no function '{name}'")),
            })
            .collect()
    }
}
