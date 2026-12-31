use crate::{PackageDependencySourceKind, PackageError, PackageErrorKind};
use fol_parser::ast::SyntaxOrigin;
use std::hash::{Hash, Hasher};
use std::path::Path;

const LOCKFILE_VERSION: u32 = 1;
const FNV_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x00000100000001b3;

fn fnv1a_bytes(hash: &mut u64, bytes: &[u8]) {
    for &byte in bytes {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(FNV_PRIME);
    }
}

fn fnv1a_str(hash: &mut u64, value: &str) {
    fnv1a_bytes(hash, &(value.len() as u64).to_le_bytes());
    fnv1a_bytes(hash, value.as_bytes());
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageLockfile {
    pub version: u32,
    pub entries: Vec<PackageLockEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageLockEntry {
    pub alias: String,
    pub source_kind: PackageDependencySourceKind,
    pub locator: String,
    pub selected_revision: String,
    pub selected_tag: Option<String>,
    pub materialized_root: String,
}

impl PackageLockfile {
    pub fn new(entries: Vec<PackageLockEntry>) -> Self {
        Self {
            version: LOCKFILE_VERSION,
            entries,
        }
    }

    pub fn identity_hash(&self) -> String {
        let mut hash = FNV_OFFSET_BASIS;
        fnv1a_bytes(&mut hash, &self.version.to_le_bytes());
        fnv1a_bytes(&mut hash, &(self.entries.len() as u64).to_le_bytes());
        for entry in &self.entries {
            fnv1a_str(&mut hash, &entry.alias);
            fnv1a_str(&mut hash, source_kind_label(entry.source_kind));
            fnv1a_str(&mut hash, &entry.locator);
            fnv1a_str(&mut hash, &entry.selected_revision);
            if let Some(tag) = &entry.selected_tag {
                fnv1a_bytes(&mut hash, &[1u8]);
                fnv1a_str(&mut hash, tag);
            } else {
                fnv1a_bytes(&mut hash, &[0u8]);
            }
        }
        format!("{hash:016x}")
    }
}

impl Hash for PackageLockEntry {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.alias.hash(state);
        self.source_kind.hash(state);
        self.locator.hash(state);
        self.selected_revision.hash(state);
        self.selected_tag.hash(state);
    }
}

fn reject_lockfile_newlines(field: &str, value: &str) -> Result<(), PackageError> {
    if value.contains('\n') || value.contains('\r') {
        return Err(PackageError::new(
            PackageErrorKind::InvalidInput,
            format!("package lockfile field '{field}' must not contain newline characters"),
        ));
    }
    Ok(())
}

pub fn validate_package_lockfile(lockfile: &PackageLockfile) -> Result<(), PackageError> {
    for entry in &lockfile.entries {
        reject_lockfile_newlines("alias", &entry.alias)?;
        reject_lockfile_newlines("locator", &entry.locator)?;
        reject_lockfile_newlines("revision", &entry.selected_revision)?;
        if let Some(tag) = &entry.selected_tag {
            reject_lockfile_newlines("tag", tag)?;
        }
        reject_lockfile_newlines("root", &entry.materialized_root)?;
    }
    Ok(())
}

pub fn try_render_package_lockfile(lockfile: &PackageLockfile) -> Result<String, PackageError> {
    validate_package_lockfile(lockfile)?;
    Ok(render_package_lockfile(lockfile))
}

fn sanitize_single_line(value: &str) -> String {
    value.replace(['\r', '\n'], " ")
}

pub fn render_package_lockfile(lockfile: &PackageLockfile) -> String {
    let mut rendered = format!("version: {}\n", lockfile.version);
    for entry in &lockfile.entries {
        rendered.push_str("- alias: ");
        rendered.push_str(&sanitize_single_line(&entry.alias));
        rendered.push('\n');
        rendered.push_str("  source: ");
        rendered.push_str(source_kind_label(entry.source_kind));
        rendered.push('\n');
        rendered.push_str("  locator: ");
        rendered.push_str(&sanitize_single_line(&entry.locator));
        rendered.push('\n');
        rendered.push_str("  revision: ");
        rendered.push_str(&sanitize_single_line(&entry.selected_revision));
        rendered.push('\n');
        if let Some(tag) = &entry.selected_tag {
            rendered.push_str("  tag: ");
            rendered.push_str(&sanitize_single_line(tag));
            rendered.push('\n');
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
        if let Some(alias) = line.strip_prefix("- alias: ") {
            self.close_entry().map_err(|message| {
                format!("{message}; the entry of line {} ends here", self.entry_line)
            })?;
            self.entry_line = number;
            self.current = Some(PendingLockEntry {
                alias: alias.trim().to_string(),
                ..PendingLockEntry::default()
            });
            return Ok(());
        }
        let field = line
            .strip_prefix("  ")
            .and_then(|field| field.split_once(": "))
            .filter(|(name, _)| {
                matches!(*name, "source" | "locator" | "revision" | "tag" | "root")
            });
        let Some((name, value)) = field else {
            return Err(format!("lockfile contains an unrecognized line '{line}'"));
        };
        let Some(entry) = &mut self.current else {
            return Err(format!(
                "lockfile field '{name}' appeared before '- alias:'"
            ));
        };
        let slot = match name {
            "source" => &mut entry.source,
            "locator" => &mut entry.locator,
            "revision" => &mut entry.selected_revision,
            "tag" => &mut entry.selected_tag,
            _ => &mut entry.materialized_root,
        };
        if slot.is_some() {
            return Err(format!("lockfile entry contains duplicate field '{name}'"));
        }
        if name == "source" {
            parse_source_kind(value.trim())?;
        }
        *slot = Some(value.trim().to_string());
        Ok(())
    }

    fn take_version(&mut self, text: &str) -> Result<(), String> {
        if self.version.is_some() {
            return Err("lockfile declares duplicate 'version' header".to_string());
        }
        let version = text
            .parse::<u32>()
            .map_err(|_| format!("lockfile version '{text}' is not a valid integer"))?;
        if version != LOCKFILE_VERSION {
            return Err(format!(
                "lockfile version {version} is not compatible with supported version {LOCKFILE_VERSION}"
            ));
        }
        self.version = Some(version);
        Ok(())
    }

    fn close_entry(&mut self) -> Result<(), String> {
        if let Some(entry) = self.current.take() {
            self.entries.push(entry.finish()?);
        }
        Ok(())
    }
}

#[derive(Default)]
struct PendingLockEntry {
    alias: String,
    source: Option<String>,
    locator: Option<String>,
    selected_revision: Option<String>,
    selected_tag: Option<String>,
    materialized_root: Option<String>,
}

impl PendingLockEntry {
    fn finish(self) -> Result<PackageLockEntry, String> {
        let present = |field: &str, value: Option<String>| {
            value.ok_or_else(|| format!("lockfile entry is missing required field '{field}'"))
        };
        Ok(PackageLockEntry {
            alias: self.alias,
            source_kind: parse_source_kind(&present("source", self.source)?)?,
            locator: present("locator", self.locator)?,
            selected_revision: present("revision", self.selected_revision)?,
            selected_tag: self.selected_tag,
            materialized_root: self.materialized_root.unwrap_or_default(),
        })
    }
}

fn source_kind_label(kind: PackageDependencySourceKind) -> &'static str {
    match kind {
        PackageDependencySourceKind::Local => "loc",
        PackageDependencySourceKind::PackageStore => "pkg",
        PackageDependencySourceKind::Git => "git",
        PackageDependencySourceKind::Internal => "internal",
    }
}

fn parse_source_kind(raw: &str) -> Result<PackageDependencySourceKind, String> {
    match raw {
        "loc" => Ok(PackageDependencySourceKind::Local),
        "pkg" => Ok(PackageDependencySourceKind::PackageStore),
        "git" => Ok(PackageDependencySourceKind::Git),
        "internal" => Ok(PackageDependencySourceKind::Internal),
        _ => Err(format!("lockfile uses unsupported source kind '{raw}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        parse_package_lockfile, render_package_lockfile, PackageLockEntry, PackageLockfile,
    };
    use crate::PackageDependencySourceKind;

    fn sample_lockfile() -> PackageLockfile {
        PackageLockfile::new(vec![PackageLockEntry {
            alias: "logtiny".to_string(),
            source_kind: PackageDependencySourceKind::Git,
            locator: "https://github.com/bresilla/logtiny.git".to_string(),
            selected_revision: "abc123def456".to_string(),
            selected_tag: None,
            materialized_root: String::new(),
        }])
    }

    #[test]
    fn package_lockfile_renders_stably() {
        let rendered = render_package_lockfile(&sample_lockfile());

        assert_eq!(
            rendered,
            "version: 1\n- alias: logtiny\n  source: git\n  locator: https://github.com/bresilla/logtiny.git\n  revision: abc123def456\n"
        );
        assert!(!rendered.contains("root:"));
    }

    #[test]
    fn package_lockfile_accepts_legacy_root_field_and_optional_tag() {
        let legacy = "version: 1\n- alias: logtiny\n  source: git\n  locator: https://github.com/bresilla/logtiny.git\n  revision: abc123def456\n  tag: v0.1.2\n  root: /tmp/machine-local/rev_abc123def456\n";
        let parsed =
            parse_package_lockfile(legacy).expect("legacy lockfile with root should parse");
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].selected_tag.as_deref(), Some("v0.1.2"));
        assert_eq!(
            parsed.entries[0].materialized_root,
            "/tmp/machine-local/rev_abc123def456"
        );
        let rerendered = render_package_lockfile(&parsed);
        assert!(!rerendered.contains("root:"));
        assert!(rerendered.contains("  tag: v0.1.2\n"));
    }

    #[test]
    fn package_lockfile_roundtrips_through_text_format() {
        let lockfile = sample_lockfile();
        let reparsed = parse_package_lockfile(&render_package_lockfile(&lockfile))
            .expect("lockfile should roundtrip");

        assert_eq!(reparsed, lockfile);
    }

    #[test]
    fn package_lockfile_identity_hash_is_stable_for_identical_content() {
        let left = sample_lockfile();
        let right = sample_lockfile();

        assert_eq!(left.identity_hash(), right.identity_hash());
    }

    #[test]
    fn package_lockfile_rejects_incompatible_version() {
        let error = parse_package_lockfile("version: 99\n")
            .expect_err("incompatible lockfile version should fail");

        assert!(error
            .message()
            .contains("not compatible with supported version"));
    }

    #[test]
    fn a_damaged_lockfile_is_reported_with_its_line() {
        let cases = [
            ("version: 1\n- alias: a\n  source: gut\n", 3),
            ("version: 1\n\nnonsense\n", 3),
            ("version: 1\n- alias: a\n  source: git\n- alias: b\n", 4),
            ("version: 1\n- alias: a\n  source: git\n", 2),
            ("version: 1\nversion: 1\n", 2),
            ("- alias: a\nversion: 7\n", 2),
            ("  root: x\n", 1),
            ("", 1),
        ];
        for (text, line) in cases {
            let error = parse_package_lockfile(text).expect_err(text);
            assert_eq!(
                error.origin().map(|origin| origin.line),
                Some(line),
                "{text}"
            );
        }
    }

    #[test]
    fn package_lockfile_rejects_missing_fields() {
        let error = parse_package_lockfile(
            "version: 1\n- alias: logtiny\n  source: git\n  locator: https://github.com/bresilla/logtiny.git\n",
        )
        .expect_err("missing fields should fail");

        assert!(error
            .message()
            .contains("missing required field 'revision'"));
    }

    #[test]
    fn package_lockfile_keeps_structured_git_locator_strings() {
        let lockfile = PackageLockfile::new(vec![PackageLockEntry {
            alias: "logtiny".to_string(),
            source_kind: PackageDependencySourceKind::Git,
            locator: "git+https://github.com/bresilla/logtiny.git#tag:v0.1.2#hash:f49abfa1038f"
                .to_string(),
            selected_revision: "f49abfa1038f0f5a3a2e09b9b3dd533182551006".to_string(),
            selected_tag: Some("v0.1.2".to_string()),
            materialized_root: String::new(),
        }]);

        let rendered = render_package_lockfile(&lockfile);
        let reparsed = parse_package_lockfile(&rendered)
            .expect("structured git lockfile locator should roundtrip");

        assert!(rendered.contains("#tag:v0.1.2#hash:f49abfa1038f"));
        assert!(rendered.contains("  tag: v0.1.2\n"));
        assert!(!rendered.contains("root:"));
        assert_eq!(reparsed, lockfile);
    }

    #[test]
    fn package_lockfile_rejects_newlines_duplicate_keys_and_hashes_deterministically() {
        let bad = PackageLockfile::new(vec![PackageLockEntry {
            alias: "evil\n- alias: injected".to_string(),
            source_kind: PackageDependencySourceKind::Git,
            locator: "https://github.com/a/b.git".to_string(),
            selected_revision: "abc".to_string(),
            selected_tag: None,
            materialized_root: ".fol/pkg/b".to_string(),
        }]);
        assert!(super::try_render_package_lockfile(&bad).is_err());

        let dup_ver = "version: 1\nversion: 1\n";
        assert!(parse_package_lockfile(dup_ver).is_err());

        let dup_field = "version: 1\n- alias: a\n  source: git\n  source: loc\n  locator: x\n  revision: r\n  root: p\n";
        assert!(parse_package_lockfile(dup_field).is_err());

        let golden = sample_lockfile().identity_hash();
        assert_eq!(golden.len(), 16);
        assert_eq!(golden, sample_lockfile().identity_hash());
    }
}
