use crate::{
    PackageSourceKind, ResolvedImport, ResolvedProgram, ResolverError, ResolverErrorKind,
    ResolverSession, ScopeId,
};
use asma::ir::AbiType;
use fol_package::{
    PackageIdentity as PkgIdentity, PackageSourceKind as PkgSourceKind, PreparedPackage,
};
use fol_parser::ast::{
    AsmOption, AstNode, FloatSize, FolType, IntSize, Parameter, ParsedDeclScope,
    ParsedDeclVisibility, ParsedPackage, ParsedSourceUnit, ParsedSourceUnitKind, ParsedTopLevel,
    ParsedTopLevelMeta, SyntaxIndex, SyntaxOrigin,
};
use std::path::Path;

const _: () = assert!(
    asma::contract::ASMA_SCHEMA_VERSION == 1,
    "fol-resolver expects asma contract schema version 1"
);

/// Loads a standalone `.asm` module file and mounts its exported routines as a FOL package namespace.
pub(crate) fn resolve_asm_import_from_disk(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    import: &ResolvedImport,
) -> Result<ScopeId, ResolverError> {
    let source_unit = program
        .source_unit(import.source_unit)
        .expect("import source unit should exist");
    let source_dir = Path::new(&source_unit.path)
        .parent()
        .unwrap_or_else(|| Path::new("."));
    let candidate = source_dir.join(&import.import_target);
    let canonical = candidate.canonicalize().map_err(|e| {
        ResolverError::new(
            ResolverErrorKind::InvalidInput,
            format!(
                "could not locate .asm module '{}' (resolved to '{}'): {e}",
                import.import_target,
                candidate.display()
            ),
        )
    })?;
    let abs_path = canonical.display().to_string();
    let src = std::fs::read_to_string(&canonical).map_err(|e| {
        ResolverError::new(
            ResolverErrorKind::InvalidInput,
            format!("failed to read .asm module '{abs_path}': {e}"),
        )
    })?;

    let module = asma::syntax::parse_module(&src).map_err(|e| {
        ResolverError::new(
            ResolverErrorKind::InvalidInput,
            format!("failed to parse .asm module '{abs_path}': {e}"),
        )
    })?;

    let pkg_name = canonical
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&import.alias_name)
        .to_string();

    let mut syntax_index = SyntaxIndex::default();
    let mut items = Vec::new();
    let file_arc: std::sync::Arc<str> = std::sync::Arc::from(abs_path.as_str());

    for func in module.functions().filter(|f| f.export) {
        let line = func.span.map(|s| s.line as usize).unwrap_or(1);
        let col = func.span.map(|s| s.column as usize).unwrap_or(1);
        let node_id = syntax_index.insert(SyntaxOrigin {
            file: Some(std::sync::Arc::clone(&file_arc)),
            line,
            column: col,
            length: func.name.len().max(1),
        });
        let params: Vec<Parameter> = func
            .sig
            .params
            .iter()
            .map(|p| Parameter {
                syntax_id: None,
                name: p.name.clone(),
                param_type: asma_type_to_fol(p.ty),
                is_borrowable: false,
                is_mutable_borrow: false,
                is_mutex: false,
                is_variadic: false,
                default: None,
            })
            .collect();
        let return_type = if func.sig.ret.is_void() {
            Some(FolType::None)
        } else {
            Some(asma_type_to_fol(func.sig.ret))
        };
        let node = AstNode::AsmDecl {
            syntax_id: Some(node_id),
            options: vec![AsmOption::Export],
            name: func.name.clone(),
            params,
            return_type,
            arms: Vec::new(),
            fallback: None,
            external_file: Some(abs_path.clone()),
            external_symbol: Some(func.name.clone()),
        };
        items.push(ParsedTopLevel {
            node_id,
            node,
            meta: ParsedTopLevelMeta {
                visibility: Some(ParsedDeclVisibility::Exported),
                scope: Some(ParsedDeclScope::Package),
            },
        });
    }

    let parsed = ParsedPackage {
        package: pkg_name.clone(),
        source_units: vec![ParsedSourceUnit {
            path: abs_path.clone(),
            package: pkg_name.clone(),
            namespace: pkg_name.clone(),
            kind: ParsedSourceUnitKind::Ordinary,
            items,
        }],
        syntax_index,
    };

    let identity = PkgIdentity {
        source_kind: PkgSourceKind::Local,
        canonical_root: abs_path,
        display_name: pkg_name,
    };
    let prepared = PreparedPackage::new(identity, parsed);
    let _ = PackageSourceKind::Local;
    let loaded = session.load_prepared_package_pub(prepared)?;
    program.mount_loaded_package(&loaded)
}

fn asma_type_to_fol(ty: AbiType) -> FolType {
    match ty {
        AbiType::Void => FolType::None,
        AbiType::Bool => FolType::Bool,
        AbiType::I8 => FolType::Int {
            size: Some(IntSize::I8),
            signed: true,
        },
        AbiType::I16 => FolType::Int {
            size: Some(IntSize::I16),
            signed: true,
        },
        AbiType::I32 => FolType::Int {
            size: Some(IntSize::I32),
            signed: true,
        },
        AbiType::I64 => FolType::Int {
            size: Some(IntSize::I64),
            signed: true,
        },
        AbiType::U8 => FolType::Int {
            size: Some(IntSize::I8),
            signed: false,
        },
        AbiType::U16 => FolType::Int {
            size: Some(IntSize::I16),
            signed: false,
        },
        AbiType::U32 => FolType::Int {
            size: Some(IntSize::I32),
            signed: false,
        },
        AbiType::U64 => FolType::Int {
            size: Some(IntSize::I64),
            signed: false,
        },
        AbiType::F32 => FolType::Float {
            size: Some(FloatSize::F32),
        },
        AbiType::F64 => FolType::Float {
            size: Some(FloatSize::F64),
        },
        AbiType::Ptr => FolType::Pointer {
            qualifier: fol_parser::ast::PointerQualifier::RawMut,
            target: Box::new(FolType::Never),
        },
    }
}
