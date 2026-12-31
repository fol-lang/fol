use crate::{PackageError, PackageErrorKind, RevisionRequest, RevisionSelection, SelectedRevision};
use fol_parser::ast::SyntaxOrigin;
use std::collections::BTreeSet;
use std::path::Path;

/// The lock format that this build reads and writes.
pub const LOCKFILE_VERSION: u32 = 2;
const FNV_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x00000100000001b3;

/// A stable 64-bit name for a list of texts.
pub fn stable_hash<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut hash = FNV_OFFSET_BASIS;
    for part in parts {
        let length = (part.len() as u64).to_le_bytes();
        for &byte in length.iter().chain(part.as_bytes()) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    }
    format!("{hash:016x}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageLockfile {
    pub version: u32,
    pub entries: Vec<PackageLockEntry>,
}

/// One package at one revision, with every request that led to it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PackageLockEntry {
    pub package: String,
    pub repository: String,
    pub selected_revision: String,
    pub selected_tag: Option<String>,
    pub wants: BTreeSet<RevisionRequest>,
}

impl PackageLockEntry {
    /// The repository without its transport, as requests are compared by it.
    pub fn repository_identity(&self) -> String {
        crate::normalize_git_repository_identity(&self.repository)
    }
}

impl PackageLockfile {
    pub fn new(mut entries: Vec<PackageLockEntry>) -> Self {
        entries.sort();
        Self {
            version: LOCKFILE_VERSION,
            entries,
        }
    }

    pub fn identity_hash(&self) -> String {
        stable_hash([render_package_lockfile(self).as_str()])
    }

    /// What the lock answers to each request.
    pub fn selection(&self) -> RevisionSelection {
        self.entries
            .iter()
            .flat_map(|entry| {
                let repository = entry.repository_identity();
                entry.wants.iter().map(move |request| {
                    (
                        (repository.clone(), request.clone()),
                        SelectedRevision {
                            revision: entry.selected_revision.clone(),
                            tag: entry.selected_tag.clone(),
                        },
                    )
                })
            })
            .collect()
    }
}

fn is_full_revision(revision: &str) -> bool {
    matches!(revision.len(), 40 | 64)
        && revision
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

/// Checks that every field can be written and read back.
pub fn validate_package_lockfile(lockfile: &PackageLockfile) -> Result<(), PackageError> {
    for entry in &lockfile.entries {
        let wants: Vec<String> = entry.wants.iter().map(ToString::to_string).collect();
        let fields = [
            ("package", &entry.package),
            ("repository", &entry.repository),
            ("revision", &entry.selected_revision),
        ];
        let tag = entry.selected_tag.iter().map(|tag| ("tag", tag));
        let wants = wants.iter().map(|want| ("wants", want));
        for (field, value) in fields.into_iter().chain(tag).chain(wants) {
            if value.contains(['\n', '\r']) {
                return Err(PackageError::new(
                    PackageErrorKind::InvalidInput,
                    format!("package lockfile field '{field}' must not contain newline characters"),
                ));
            }
        }
    }
    Ok(())
}

pub fn try_render_package_lockfile(lockfile: &PackageLockfile) -> Result<String, PackageError> {
    validate_package_lockfile(lockfile)?;
    Ok(render_package_lockfile(lockfile))
}

fn render_package_lockfile(lockfile: &PackageLockfile) -> String {
    let mut rendered = format!("version: {}\n", lockfile.version);
    for entry in &lockfile.entries {
        rendered.push_str(&format!("- package: {}\n", entry.package));
        rendered.push_str(&format!("  repository: {}\n", entry.repository));
        rendered.push_str(&format!("  revision: {}\n", entry.selected_revision));
        if let Some(tag) = &entry.selected_tag {
            rendered.push_str(&format!("  tag: {tag}\n"));
        }
        for request in &entry.wants {
            rendered.push_str(&format!("  wants: {request}\n"));
        }
    }
    rendered
}

/// Reads the lockfile at `path`. An error names the file and the line.
pub fn read_package_lockfile(path: &Path) -> Result<PackageLockfile, PackageError> {
    let bytes = std::fs::read(path).map_err(|error| {
        PackageError::new(
            PackageErrorKind::InvalidInput,
            format!("could not read the lockfile '{}': {error}", path.display()),
        )
    })?;
    let file = path.display().to_string();
    let raw = String::from_utf8(bytes).map_err(|error| {
        let line = 1 + error.as_bytes()[..error.utf8_error().valid_up_to()]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count();
        lockfile_error("lockfile is not UTF-8 text", Some(&file), line, 1)
    })?;
    read_lockfile_lines(&raw, Some(&file))
}

/// The version that the lockfile at `path` declares.
pub fn declared_lockfile_version(path: &Path) -> Option<u32> {
    let raw = std::fs::read_to_string(path).ok()?;
    let line = raw.lines().find(|line| !line.trim().is_empty())?;
    line.strip_prefix("version: ")?.trim().parse().ok()
}

pub fn parse_package_lockfile(raw: &str) -> Result<PackageLockfile, PackageError> {
    read_lockfile_lines(raw, None)
}

fn lockfile_error(message: &str, file: Option<&str>, line: usize, length: usize) -> PackageError {
    PackageError::with_origin(
        PackageErrorKind::InvalidInput,
        format!("package {message}"),
        SyntaxOrigin {
            file: file.map(Into::into),
            line,
            column: 1,
            length: length.max(1),
        },
    )
}

fn read_lockfile_lines(raw: &str, file: Option<&str>) -> Result<PackageLockfile, PackageError> {
    let mut reader = LockReader::default();
    for (index, line) in raw.lines().enumerate() {
        let line = line.trim_end();
        reader
            .take_line(line, index + 1)
            .map_err(|message| lockfile_error(&message, file, index + 1, line.chars().count()))?;
    }
    let entry_line = reader.entry_line.max(1);
    reader
        .close_entry()
        .map_err(|message| lockfile_error(&message, file, entry_line, 1))?;
    match reader.version {
        Some(version) => Ok(PackageLockfile {
            version,
            entries: reader.entries,
        }),
        None => Err(lockfile_error(
            "lockfile is missing required version header",
            file,
            1,
            1,
        )),
    }
}

#[derive(Default)]
struct LockReader {
    version: Option<u32>,
    entries: Vec<PackageLockEntry>,
    current: Option<PendingLockEntry>,
    /// The requests that an entry has answered already.
    answered: BTreeSet<(String, RevisionRequest)>,
    /// The line where the current entry starts.
    entry_line: usize,
}

impl LockReader {
    fn take_line(&mut self, line: &str, number: usize) -> Result<(), String> {
        if line.contains('\r') {
            return Err("lockfile line must not contain embedded carriage returns".to_string());
        }
        if line.is_empty() {
            return Ok(());
        }
        if let Some(version) = line.strip_prefix("version: ") {
            return self.take_version(version.trim());
        }
        if self.version.is_none() {
            return Err("lockfile must start with its version".to_string());
        }
        if let Some(package) = line.strip_prefix("- package: ") {
            self.close_entry().map_err(|message| {
                format!("{message}; the entry of line {} ends here", self.entry_line)
            })?;
            self.entry_line = number;
            self.current = Some(PendingLockEntry {
                package: package.trim().to_string(),
                ..PendingLockEntry::default()
            });
            return Ok(());
        }
        let field = line
            .strip_prefix("  ")
            .and_then(|field| field.split_once(": "))
            .filter(|(name, _)| matches!(*name, "repository" | "revision" | "tag" | "wants"));
        let Some((name, value)) = field else {
            return Err(format!("lockfile contains an unrecognized line '{line}'"));
        };
        let value = value.trim();
        let Some(entry) = &mut self.current else {
            return Err(format!(
                "lockfile field '{name}' appeared before '- package:'"
            ));
        };
        let slot = match name {
            "repository" => {
                let locator = crate::parse_package_locator(value)
                    .map_err(|error| format!("lockfile repository: {}", error.message()))?;
                if locator.git.is_none() {
                    return Err(format!("lockfile repository '{value}' is no git address"));
                }
                &mut entry.repository
            }
            "revision" => {
                if !is_full_revision(value) {
                    return Err(format!(
                        "lockfile revision '{value}' is not a full commit id"
                    ));
                }
                &mut entry.selected_revision
            }
            "tag" => &mut entry.selected_tag,
            _ => {
                let request = parse_request(value)
                    .ok_or_else(|| format!("lockfile request '{value}' is not understood"))?;
                if !entry.wants.insert(request) {
                    return Err(format!("lockfile entry contains '{value}' twice"));
                }
                return Ok(());
            }
        };
        if slot.is_some() {
            return Err(format!("lockfile entry contains duplicate field '{name}'"));
        }
        *slot = Some(value.to_string());
        Ok(())
    }

    fn take_version(&mut self, text: &str) -> Result<(), String> {
        if self.version.is_some() {
            return Err("lockfile declares duplicate 'version' header".to_string());
        }
        let version = text
            .parse::<u32>()
            .map_err(|_| format!("lockfile version '{text}' is not a valid integer"))?;
        if version > LOCKFILE_VERSION {
            return Err(format!(
                "lockfile has version {version}, written by a newer FOL; this one reads version \
                 {LOCKFILE_VERSION}, so update the toolchain with `fol self update`"
            ));
        }
        if version < LOCKFILE_VERSION {
            return Err(format!(
                "lockfile has version {version}, written by an older FOL; \
                 run `fol pack fetch` to write it again"
            ));
        }
        self.version = Some(version);
        Ok(())
    }

    fn close_entry(&mut self) -> Result<(), String> {
        let Some(entry) = self.current.take() else {
            return Ok(());
        };
        let entry = entry.finish()?;
        for request in &entry.wants {
            let key = (entry.repository_identity(), request.clone());
            if !self.answered.insert(key) {
                return Err(format!(
                    "lockfile answers '{request}' of '{}' twice",
                    entry.repository
                ));
            }
        }
        self.entries.push(entry);
        Ok(())
    }
}

#[derive(Default)]
struct PendingLockEntry {
    package: String,
    repository: Option<String>,
    selected_revision: Option<String>,
    selected_tag: Option<String>,
    wants: BTreeSet<RevisionRequest>,
}

impl PendingLockEntry {
    fn finish(self) -> Result<PackageLockEntry, String> {
        let present = |field: &str, value: Option<String>| {
            value.ok_or_else(|| format!("lockfile entry is missing required field '{field}'"))
        };
        if self.wants.is_empty() {
            return Err("lockfile entry is missing required field 'wants'".to_string());
        }
        Ok(PackageLockEntry {
            package: self.package,
            repository: present("repository", self.repository)?,
            selected_revision: present("revision", self.selected_revision)?,
            selected_tag: self.selected_tag,
            wants: self.wants,
        })
    }
}

fn parse_request(raw: &str) -> Option<RevisionRequest> {
    let exact = raw == "default"
        || ["tag:", "branch:", "commit:"].iter().any(|kind| {
            raw.strip_prefix(kind)
                .is_some_and(|value| !value.is_empty())
        });
    if exact {
        return Some(RevisionRequest::Exact(raw.to_string()));
    }
    crate::SemverReq::parse(raw).map(RevisionRequest::Version)
}

#[cfg(test)]
mod tests {
    use super::{
        parse_package_lockfile, stable_hash, try_render_package_lockfile, PackageLockEntry,
        PackageLockfile,
    };
    use crate::{RevisionRequest, SemverReq};

    const REVISION: &str = "f49abfa1038f0f5a3a2e09b9b3dd533182551006";

    fn entry(package: &str, wants: &[&str]) -> PackageLockEntry {
        PackageLockEntry {
            package: package.to_string(),
            repository: format!("https://github.com/bresilla/{package}.git"),
            selected_revision: REVISION.to_string(),
            selected_tag: Some("v0.1.2".to_string()),
            wants: wants
                .iter()
                .map(|raw| super::parse_request(raw).unwrap())
                .collect(),
        }
    }

    fn sample() -> PackageLockfile {
        PackageLockfile::new(vec![
            entry("tiny", &["^0.1.0", "tag:v0.1.2"]),
            entry("logtiny", &["default"]),
        ])
    }

    fn text(lines: &str) -> String {
        format!("version: 2\n- package: a\n  repository: https://x.org/a/b\n  {lines}")
    }

    #[test]
    fn a_lockfile_is_sorted_and_reads_back_the_same() {
        let rendered = try_render_package_lockfile(&sample()).unwrap();
        assert_eq!(
            rendered,
            format!(
                "version: 2\n\
                 - package: logtiny\n  repository: https://github.com/bresilla/logtiny.git\n  \
                 revision: {REVISION}\n  tag: v0.1.2\n  wants: default\n\
                 - package: tiny\n  repository: https://github.com/bresilla/tiny.git\n  \
                 revision: {REVISION}\n  tag: v0.1.2\n  wants: ^0.1.0\n  wants: tag:v0.1.2\n"
            )
        );
        assert_eq!(parse_package_lockfile(&rendered).unwrap(), sample());
        assert_eq!(sample().identity_hash().len(), 16);
    }

    #[test]
    fn a_lockfile_answers_requests_whatever_the_transport() {
        let selection = sample().selection();
        let key = (
            "github.com/bresilla/tiny".to_string(),
            RevisionRequest::Version(SemverReq::parse("^0.1.0").unwrap()),
        );
        assert_eq!(selection[&key].revision, REVISION);
        assert_eq!(selection.len(), 3);
    }

    #[test]
    fn other_lockfile_versions_say_what_to_do() {
        let newer = parse_package_lockfile("version: 3\n- unknown: x\n").unwrap_err();
        assert!(newer.message().contains("written by a newer FOL"));
        assert!(newer.message().contains("fol self update"));
        let older = parse_package_lockfile("version: 1\n- alias: a\n").unwrap_err();
        assert!(older.message().contains("written by an older FOL"));
        assert!(older.message().contains("fol pack fetch"));
    }

    #[test]
    fn a_damaged_lockfile_is_reported_with_its_line() {
        let revision = format!("revision: {REVISION}\n");
        let twice = format!(
            "{}{}",
            text(&format!("{revision}  wants: ^1.0.0\n")),
            &text(&format!("{revision}  wants: ^1.0.0\n"))["version: 2\n".len()..]
        );
        let cases = [
            (text("revision: main\n"), 4),
            (text("revision: abc123\n"), 4),
            (text("wants: 1.x\n"), 4),
            (text("wants: ^1.0.0\n  wants: ^1.0.0\n"), 5),
            (text(&format!("{revision}  {revision}")), 5),
            (text(&revision), 2),
            (text("wants: ^1.0.0\n"), 2),
            (twice, 6),
            (
                "version: 2\n- package: a\n  repository: ../a\n".to_string(),
                3,
            ),
            ("version: 2\n\nnonsense\n".to_string(), 3),
            ("version: 2\nversion: 2\n".to_string(), 2),
            ("version: 2\n  tag: x\n".to_string(), 2),
            ("- package: a\nversion: 2\n".to_string(), 1),
            (String::new(), 1),
        ];
        for (text, line) in cases {
            let error = parse_package_lockfile(&text).expect_err(&text);
            assert_eq!(
                error.origin().map(|origin| origin.line),
                Some(line),
                "{text}\n{}",
                error.message()
            );
        }
    }

    #[test]
    fn a_field_with_a_line_break_is_not_written() {
        for break_in in 0..4 {
            let mut bad = entry("tiny", &["default"]);
            let evil = "x\n- package: injected".to_string();
            match break_in {
                0 => bad.package = evil,
                1 => bad.repository = evil,
                2 => bad.selected_tag = Some(evil),
                _ => {
                    bad.wants.insert(RevisionRequest::Exact(evil));
                }
            }
            let error = try_render_package_lockfile(&PackageLockfile::new(vec![bad])).unwrap_err();
            assert!(error
                .message()
                .contains("must not contain newline characters"));
        }
    }

    #[test]
    fn stable_hash_separates_its_parts() {
        assert_eq!(stable_hash(["a", "b"]), stable_hash(["a", "b"]));
        assert_ne!(stable_hash(["ab"]), stable_hash(["a", "b"]));
        assert_ne!(stable_hash(["a", "bc"]), stable_hash(["ab", "c"]));
    }
}
