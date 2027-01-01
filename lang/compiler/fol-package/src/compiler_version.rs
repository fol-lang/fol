//! The versions of FOL that a package accepts: `build.require_fol({...})` in
//! its build.fol.

use crate::metadata::{
    canonical_build_body, is_ambient_build, is_build_receiver, resolve_string_value,
};
use crate::{PackageError, PackageErrorKind};
use fol_parser::ast::{AstNode, ParsedPackage, RecordInitField, SyntaxOrigin, WhenCase};
use std::collections::{BTreeMap, BTreeSet};

pub const COMPILER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// What `build.require_fol` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolVersions {
    /// This version, of one to three numbers, and everything newer.
    Minimum(String),
    Exact(String),
}

impl FolVersions {
    fn parse(field: &str, version: &str) -> Option<Self> {
        match field {
            "minimum" => numbers(version).map(|_| Self::Minimum(version.to_string())),
            "exact" => {
                let (release, preview) = match version.split_once('-') {
                    Some((release, preview)) => (release, Some(preview)),
                    None => (version, None),
                };
                let is_part = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'.';
                let is_exact = numbers(release).is_some_and(|parts| parts.len() == 3)
                    && preview.is_none_or(|name| !name.is_empty() && name.bytes().all(is_part));
                is_exact.then(|| Self::Exact(version.to_string()))
            }
            _ => None,
        }
    }

    /// Whether `compiler` is one of these versions.
    pub fn accepts(&self, compiler: &str) -> bool {
        match self {
            Self::Exact(version) => version == compiler,
            Self::Minimum(version) => {
                let release = compiler.split('-').next().and_then(numbers);
                release >= numbers(version)
            }
        }
    }

    /// The oldest version among these, with all three numbers.
    pub fn oldest(&self) -> String {
        match self {
            Self::Exact(version) => version.clone(),
            Self::Minimum(version) => {
                let missing = 2_usize.saturating_sub(version.matches('.').count());
                format!("{version}{}", ".0".repeat(missing))
            }
        }
    }
}

impl std::fmt::Display for FolVersions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Minimum(version) => write!(f, "FOL {version} or newer"),
            Self::Exact(version) => write!(f, "FOL {version} and no other version"),
        }
    }
}

/// The numbers of a version with one to three parts.
fn numbers(version: &str) -> Option<Vec<u64>> {
    let parts: Vec<&str> = version.split('.').collect();
    let is_number =
        |part: &&str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if parts.len() > 3 || !parts.iter().all(is_number) {
        return None;
    }
    parts.iter().map(|part| part.parse().ok()).collect()
}

/// One call of `require_fol`, and whether it stands in a condition or a loop.
struct Call<'a> {
    arguments: &'a [AstNode],
    is_nested: bool,
}

#[derive(Default, Clone)]
struct Names {
    builds: BTreeSet<String>,
    texts: BTreeMap<String, String>,
}

/// Collects the calls in `nodes`, and the names that they can use.
fn collect<'a>(
    nodes: &'a [AstNode],
    is_nested: bool,
    names: &mut Names,
    calls: &mut Vec<Call<'a>>,
) {
    let mut inside = |nodes: &'a [AstNode], names: &Names| {
        collect(nodes, true, &mut names.clone(), calls);
    };
    let mut direct = Vec::new();
    for node in nodes {
        match node {
            AstNode::VarDecl {
                name,
                value: Some(value),
                ..
            } => {
                if is_ambient_build(value) {
                    names.builds.insert(name.clone());
                } else if let Some(text) = resolve_string_value(value, &names.texts) {
                    names.texts.insert(name.clone(), text);
                }
            }
            AstNode::MethodCall { .. } => {
                let mut chain = Vec::new();
                let mut link = node;
                while let AstNode::MethodCall {
                    object,
                    method,
                    args,
                    ..
                } = link
                {
                    if method == "require_fol" {
                        chain.push(Call {
                            arguments: args,
                            is_nested,
                        });
                    }
                    link = object;
                }
                if is_build_receiver(link, &names.builds) {
                    direct.append(&mut chain);
                }
            }
            AstNode::When { cases, default, .. } => {
                for case in cases {
                    if let WhenCase::Case { body, .. } = case {
                        inside(body, names);
                    }
                }
                if let Some(body) = default {
                    inside(body, names);
                }
            }
            AstNode::Loop { body, .. } | AstNode::Dfr { body, .. } => inside(body, names),
            AstNode::Block { statements, .. } => inside(statements, names),
            _ => {}
        }
    }
    calls.append(&mut direct);
}

fn invalid(message: impl Into<String>, origin: Option<SyntaxOrigin>) -> PackageError {
    match origin {
        Some(origin) => PackageError::with_origin(PackageErrorKind::InvalidInput, message, origin),
        None => PackageError::new(PackageErrorKind::InvalidInput, message),
    }
}

/// Reads the versions that a parsed build file asks for, and where.
pub(crate) fn required_versions(
    parsed: &ParsedPackage,
) -> Result<Option<(FolVersions, Option<SyntaxOrigin>)>, PackageError> {
    let Some(body) = canonical_build_body(parsed) else {
        return Ok(None);
    };
    let (mut names, mut calls) = (Names::default(), Vec::new());
    collect(body, false, &mut names, &mut calls);
    let mut found = None;
    for call in calls {
        let (fields, origin): (&[RecordInitField], _) = match call.arguments {
            [AstNode::RecordInit {
                syntax_id, fields, ..
            }] => {
                let origin = syntax_id.and_then(|id| parsed.syntax_index.origin(id).cloned());
                (fields, origin)
            }
            _ => (&[], None),
        };
        if call.is_nested {
            let message = "build.require_fol must stand directly in `pro[] build()`, \
                           not in a condition or a loop";
            return Err(invalid(message, origin));
        }
        if found.is_some() {
            return Err(invalid(
                "build.require_fol is called more than once",
                origin,
            ));
        }
        let text = |field: &RecordInitField| resolve_string_value(&field.value, &names.texts);
        let (field, version) = match fields {
            [field] if ["minimum", "exact"].contains(&field.name.as_str()) => {
                (field.name.as_str(), text(field))
            }
            _ => ("", None),
        };
        let Some(version) = version else {
            let message = "build.require_fol takes one field: `minimum = \"0.11\"` for 0.11 \
                           and everything newer, or `exact = \"0.11.0\"` for that version only";
            return Err(invalid(message, origin));
        };
        let Some(versions) = FolVersions::parse(field, &version) else {
            let example = if field == "exact" { "0.11.0" } else { "0.11" };
            let message = format!(
                "'{version}' is not a version for `{field}`, which takes one such as \"{example}\""
            );
            return Err(invalid(message, origin));
        };
        found = Some((versions, origin));
    }
    Ok(found)
}

/// Checks that the package accepts `compiler`. `name` gives its name.
pub(crate) fn check_compiler_version(
    parsed: &ParsedPackage,
    compiler: &str,
    name: impl FnOnce() -> Option<String>,
) -> Result<(), PackageError> {
    match required_versions(parsed)? {
        Some((versions, origin)) if !versions.accepts(compiler) => {
            let package = name().map_or("this package".to_string(), |name| format!("'{name}'"));
            let message = format!("{package} needs {versions}, and this is FOL {compiler}");
            Err(invalid(message, origin))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(body: &str) -> std::sync::Arc<ParsedPackage> {
        let fixture = fol_testkit::TempFixture::new("fol_require");
        let path = fixture.path().join("build.fol");
        std::fs::create_dir_all(fixture.path()).unwrap();
        let source = format!("pro[] build(): non = {{\n    var build = .build();\n{body}}};\n");
        std::fs::write(&path, source).unwrap();
        crate::metadata::parse_build_file(&path).unwrap()
    }

    fn check(body: &str, compiler: &str) -> Result<(), String> {
        let name = || Some("colors".to_string());
        check_compiler_version(&parse(body), compiler, name)
            .map_err(|error| error.message().to_string())
    }

    fn require(field: &str, version: &str) -> String {
        format!("    build.require_fol({{ {field} = \"{version}\" }});\n")
    }

    #[test]
    fn a_minimum_accepts_its_version_and_newer_ones() {
        for (minimum, compiler) in [
            ("0.11", "0.11.0"),
            ("0.11", "0.11.3"),
            ("0.9", "0.10.0"),
            ("0.11.2", "0.11.2"),
            ("1", "1.0.0"),
            ("0.11", "0.11.0-rc1"),
        ] {
            assert_eq!(check(&require("minimum", minimum), compiler), Ok(()));
        }
    }

    #[test]
    fn other_compilers_are_refused() {
        for (field, version, compiler, needed) in [
            ("minimum", "0.11", "0.10.1", "0.11 or newer"),
            ("minimum", "0.11.2", "0.11.1", "0.11.2 or newer"),
            ("minimum", "1", "0.99.0", "1 or newer"),
            ("exact", "0.11.0", "0.11.1", "0.11.0 and no other version"),
            (
                "exact",
                "0.11.0",
                "0.11.0-rc1",
                "0.11.0 and no other version",
            ),
        ] {
            assert_eq!(
                check(&require(field, version), compiler),
                Err(format!(
                    "'colors' needs FOL {needed}, and this is FOL {compiler}"
                ))
            );
        }
        for version in ["0.11.0", "0.12.0-rc1"] {
            assert_eq!(check(&require("exact", version), version), Ok(()));
        }
    }

    #[test]
    fn a_build_file_without_the_call_accepts_every_compiler() {
        let body = "    build.meta({ name = \"colors\", version = \"99.0.0\" });\n";
        assert_eq!(check(body, "0.11.0"), Ok(()));
    }

    #[test]
    fn the_call_may_use_a_name_and_follow_another_call() {
        let body = "    var oldest = \"99\";\n\
                    \x20   build.meta({ name = \"colors\", version = \"1.0.0\" })\
                    .require_fol({ minimum = oldest });\n";
        assert!(check(body, "0.11.0")
            .unwrap_err()
            .contains("FOL 99 or newer"));
    }

    #[test]
    fn a_mistake_in_the_call_is_an_error() {
        let twice = require("minimum", "0.1") + &require("minimum", "0.2");
        let nested = format!("    {{\n{}    }};\n", require("minimum", "0.1"));
        for (body, expected) in [
            (
                require("minimum", ">=0.11"),
                "is not a version for `minimum`",
            ),
            (
                require("minimum", "0.11+"),
                "is not a version for `minimum`",
            ),
            (
                require("minimum", "v0.11"),
                "is not a version for `minimum`",
            ),
            (
                require("minimum", "0.11.0.1"),
                "is not a version for `minimum`",
            ),
            (require("exact", "0.11"), "is not a version for `exact`"),
            (require("exact", "../evil"), "is not a version for `exact`"),
            (require("newest", "0.11"), "takes one field"),
            (
                "    build.require_fol({ minimum = 11 });\n".into(),
                "takes one field",
            ),
            (
                "    build.require_fol(\"0.11\");\n".into(),
                "takes one field",
            ),
            (twice, "more than once"),
            (nested, "must stand directly"),
        ] {
            let error = check(&body, "0.11.0").unwrap_err();
            assert!(error.contains(expected), "{body}: {error}");
        }
    }

    #[test]
    fn the_oldest_version_has_three_numbers() {
        for (minimum, oldest) in [("1", "1.0.0"), ("0.11", "0.11.0"), ("0.11.2", "0.11.2")] {
            assert_eq!(FolVersions::Minimum(minimum.into()).oldest(), oldest);
        }
    }
}
