//! Turns what a build program says about its C surface into one export request
//! for each routine: whole modules, handles named once, and single routines.

use super::surface::find_exported_routine;
use super::AbiHandleDomain;
use crate::{LoweredPackage, LoweredRoutine, LoweredTypeId, LoweredWorkspace};
use fol_abi::{
    ConstantDeclaration, ExportRequest, HandleDeclaration, ModuleDeclaration, SurfaceDeclaration,
};
use fol_diagnostics::{Diagnostic, DiagnosticLocation, ToDiagnostic};
use fol_parser::ast::SyntaxOrigin;

/// Every routine that a build artifact offers to C.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportSet {
    pub major: u32,
    pub minor: u32,
    pub exports: Vec<ExportRequest>,
    pub handles: Vec<AbiHandleDomain>,
    pub constants: Vec<ConstantDeclaration>,
    /// What the names of generated routines start with.
    pub prefix: String,
}

/// One reason why a surface cannot be offered to C.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiProblem {
    pub code: &'static str,
    pub message: String,
    pub origin: Option<SyntaxOrigin>,
}

impl AbiProblem {
    pub(super) fn new(message: String) -> Self {
        Self {
            code: "A1001",
            message,
            origin: None,
        }
    }

    fn at(mut self, origin: &Option<SyntaxOrigin>) -> Self {
        self.origin.clone_from(origin);
        self
    }
}

impl std::fmt::Display for AbiProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)?;
        let Some(origin) = &self.origin else {
            return Ok(());
        };
        let file = origin.file.as_deref().unwrap_or("<source>");
        write!(f, " ({file}:{}:{})", origin.line, origin.column)
    }
}

impl ToDiagnostic for AbiProblem {
    fn to_diagnostic(&self) -> Diagnostic {
        let place = self.origin.as_ref().map(|origin| DiagnosticLocation {
            file: origin.file.as_deref().map(str::to_string),
            line: origin.line,
            column: origin.column,
            length: Some(origin.length),
        });
        Diagnostic::error(self.code, self.message.clone()).with_optional_primary_label(place)
    }
}

/// The folders between a package's root and a source unit.
fn folders<'a>(package: &'a LoweredPackage, routine: &LoweredRoutine) -> Vec<&'a str> {
    let unit = package
        .source_units
        .iter()
        .find(|unit| Some(unit.source_unit_id) == routine.source_unit_id);
    let namespace = unit.map_or("", |unit| unit.namespace.as_str());
    let mut folders: Vec<&str> = namespace
        .split("::")
        .filter(|one| !one.is_empty())
        .collect();
    if folders.first() == Some(&package.identity.display_name.as_str()) {
        folders.remove(0);
    }
    folders
}

/// The requests for every exported routine of one module of the program's own
/// package. What the module imports stays out.
fn module_requests(
    workspace: &LoweredWorkspace,
    module: &ModuleDeclaration,
    problems: &mut Vec<AbiProblem>,
) -> Vec<ExportRequest> {
    let package = workspace.entry_package();
    let wanted: Vec<&str> = module
        .module
        .as_deref()
        .map_or(Vec::new(), |path| path.split("::").collect());
    let inside = |routine: &&LoweredRoutine| {
        routine.exported && folders(package, routine).starts_with(&wanted)
    };
    let path_of = |routine: &LoweredRoutine| {
        let mut path = folders(package, routine);
        path.push(&routine.name);
        path.join("::")
    };
    let mut unused: Vec<&String> = module.exclude.iter().collect();
    let mut is_excluded = |routine: &LoweredRoutine| {
        let path = path_of(routine);
        let names = |one: &str| one == routine.name || one == path;
        unused.retain(|one| !names(one));
        module.exclude.iter().any(|one| names(one))
    };

    let is_generic = |routine: &&LoweredRoutine| {
        crate::mono::routine_is_generic(workspace.type_table(), routine)
    };
    let templates = package.routine_decls.values().filter(is_generic);
    for routine in package
        .generic_routines
        .values()
        .chain(templates)
        .filter(inside)
    {
        if !is_excluded(routine) {
            let text = format!(
                "'{}' is generic, and C has no generic routines; export one for each type",
                path_of(routine)
            );
            problems.push(AbiProblem::new(text).at(&routine.declared_at));
        }
    }
    let mut requests = Vec::new();
    for routine in package.routine_decls.values().filter(inside) {
        if is_excluded(routine) || is_generic(&routine) {
            continue;
        }
        if routine.receiver_type.is_some() {
            let text = format!(
                "'{}' is a method; export a routine that takes the value as its first parameter",
                path_of(routine)
            );
            problems.push(AbiProblem::new(text).at(&routine.declared_at));
            continue;
        }
        let mut name: Vec<&str> = folders(package, routine).split_off(wanted.len());
        name.push(&routine.name);
        requests.push(ExportRequest {
            routine: path_of(routine),
            symbol: format!("{}{}", module.prefix, name.join("_")),
            style: module.style,
            ..ExportRequest::default()
        });
    }
    for name in unused {
        let text = format!("export_abi_module excludes '{name}', which it does not export");
        problems.push(AbiProblem::new(text));
    }
    if requests.is_empty() && problems.is_empty() {
        let of = module.module.as_deref().unwrap_or("the root module");
        let text = format!("export_abi_module finds no [exp] routine in {of}");
        problems.push(AbiProblem::new(text));
    }
    requests
}

/// The type a handle domain stands for. The program's own types come first.
fn handle_type(
    workspace: &LoweredWorkspace,
    handle: &HandleDeclaration,
) -> Result<LoweredTypeId, AbiProblem> {
    let wanted = handle.type_name.as_str();
    let types_of = |package: &LoweredPackage| {
        let units = &package.source_units;
        let matching = package.type_decls.values().filter(|declared| {
            let unit = units
                .iter()
                .find(|unit| unit.source_unit_id == declared.source_unit_id);
            let namespace = unit.map_or("", |unit| unit.namespace.as_str());
            let path = format!("{namespace}::{}", declared.name);
            declared.name == wanted || path == wanted || path.ends_with(&format!("::{wanted}"))
        });
        matching.map(|declared| declared.runtime_type).collect()
    };
    let own: Vec<_> = types_of(workspace.entry_package());
    let found: std::collections::BTreeSet<_> = match own.is_empty() {
        false => own.into_iter().collect(),
        true => workspace.packages().flat_map(types_of).collect(),
    };
    let mut found = found.into_iter();
    match (found.next(), found.next()) {
        (Some(type_id), None) => Ok(type_id),
        (None, _) => Err(AbiProblem::new(format!(
            "handle '{}' names type '{wanted}', which is not declared here",
            handle.domain
        ))),
        _ => Err(AbiProblem::new(format!(
            "handle '{}' names type '{wanted}', which several modules declare; write its path",
            handle.domain
        ))),
    }
}

/// Lists every routine that the declared surface offers to C.
pub fn expand_exports(
    workspace: &LoweredWorkspace,
    artifact: &str,
    declared: &SurfaceDeclaration,
) -> Result<ExportSet, Vec<AbiProblem>> {
    let mut problems = Vec::new();
    let mut exports = declared.exports.clone();
    let routine_of =
        |path: &str| find_exported_routine(workspace, path).map(|(_, routine)| routine.id);
    for module in &declared.modules {
        for request in module_requests(workspace, module, &mut problems) {
            let id = routine_of(&request.routine);
            if !exports.iter().any(|one| routine_of(&one.routine) == id) {
                exports.push(request);
            }
        }
    }

    let mut handles: Vec<AbiHandleDomain> = Vec::new();
    for handle in &declared.handles {
        let destroy = routine_of(&handle.destroy);
        let destroy = exports
            .iter()
            .find(|one| destroy.is_some() && routine_of(&one.routine) == destroy);
        let Some(destroy) = destroy else {
            problems.push(AbiProblem::new(format!(
                "handle '{}' is released by '{}', which is not an exported routine",
                handle.domain, handle.destroy
            )));
            continue;
        };
        match handle_type(workspace, handle) {
            Ok(type_id) => {
                if let Some(other) = handles.iter().find(|other| other.type_id == type_id) {
                    problems.push(AbiProblem::new(format!(
                        "handles '{}' and '{}' name the same type",
                        other.domain, handle.domain
                    )));
                }
                handles.push(AbiHandleDomain {
                    domain: handle.domain.clone(),
                    type_id,
                    destroy: destroy.symbol.clone(),
                });
            }
            Err(problem) => problems.push(problem),
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    let prefix = match declared.modules.first() {
        Some(module) => module.prefix.clone(),
        None => format!("{}_", super::surface::c_name_part(artifact)),
    };
    let (major, minor) = declared.version.unwrap_or_default();
    // The order of the declarations does not reach the manifest.
    exports.sort_by(|left, right| left.symbol.cmp(&right.symbol));
    Ok(ExportSet {
        major,
        minor,
        exports,
        handles,
        constants: declared.constants.clone(),
        prefix,
    })
}
