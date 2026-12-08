//! Synthesizing a foreign namespace from a checked import manifest.
//!
//! Section 4.13 is explicit that V4 adds no `extern` grammar: FOL source calls
//! an imported C routine through ordinary namespace lookup, exactly as it
//! calls a routine from any other package. That means the routines have to
//! exist as resolver symbols without any declaration behind them, which is
//! what this module builds.
//!
//! The symbols carry no syntax origin, because there is no FOL source to point
//! at. Their real origin is the header, which the manifest records per routine
//! and which the typed layer surfaces for hover and navigation.

use std::collections::BTreeMap;

use fol_abi::ImportedInterface;
use fol_parser::ast::ParsedSourceUnitKind;

use crate::{
    model::{
        ForeignConstantBinding, ForeignHandleBinding, ForeignRecordBinding, ForeignRoutineBinding,
        ResolvedProgram, ResolvedScope, ResolvedSourceUnit, ResolvedSymbol, ScopeKind, SymbolKind,
    },
    ScopeId, SourceUnitId, SymbolId,
};

/// The synthetic source-unit path an import's namespace reports.
///
/// It is not a real file. It is spelled like one so every consumer that groups
/// diagnostics or symbols by source unit keeps working, and spelled distinctly
/// so nothing mistakes it for FOL source on disk.
pub fn synthetic_source_path(alias: &str) -> String {
    format!("<c-import:{alias}>")
}

/// Mount each checked import as a namespace of its routines, types, and enum
/// constants.
///
/// Idempotent: an alias already mounted *as this import* is left alone, so
/// repeated resolution of the same program does not accumulate duplicates.
///
/// An alias that collides with the package's own namespace still mounts, and
/// the import is what `alias::` reaches. A package is named after its
/// directory, so such a collision is an accident of where the source happens
/// to live, and an author who wrote `use alias: pkg = {"alias"}` meant the
/// import. The package keeps the scope its own namespace-scoped declarations
/// are collected into; only what the *name* resolves to differs.
///
/// This used to skip silently, which lost the whole import and reported
/// nothing: every call through it failed as "could not resolve", pointing at
/// the author's own code.
pub fn inject_c_import_namespaces(program: &mut ResolvedProgram, interfaces: &[ImportedInterface]) {
    for interface in interfaces {
        inject_one(program, interface);
    }
}

fn inject_one(program: &mut ResolvedProgram, interface: &ImportedInterface) {
    // Idempotent for *this* import, so repeated resolution does not duplicate
    // its routines. A package namespace of the same name is not this import
    // and does not stop it mounting.
    if program.c_import_scope(&interface.alias).is_some() {
        return;
    }

    let source_unit_id = program.source_units.push(ResolvedSourceUnit {
        id: SourceUnitId(0),
        path: synthetic_source_path(&interface.alias),
        package: interface.alias.clone(),
        namespace: interface.alias.clone(),
        kind: ParsedSourceUnitKind::Ordinary,
        scope_id: ScopeId(0),
        top_level_nodes: Vec::new(),
    });
    if let Some(unit) = program.source_units.get_mut(source_unit_id) {
        unit.id = source_unit_id;
    }

    let root_scope = program.scopes.push(ResolvedScope {
        id: ScopeId(0),
        kind: ScopeKind::ProgramRoot {
            package: interface.alias.clone(),
        },
        parent: None,
        source_unit: Some(source_unit_id),
        symbols: Vec::new(),
        symbol_keys: BTreeMap::new(),
    });
    if let Some(scope) = program.scopes.get_mut(root_scope) {
        scope.id = root_scope;
    }
    if let Some(unit) = program.source_units.get_mut(source_unit_id) {
        unit.scope_id = root_scope;
    }
    program.register_namespace_scope(interface.alias.clone(), root_scope);

    // Handle domains first: a routine's signature names one, and a FOL author
    // writes `alias::Widget` in type position, so the type has to exist as a
    // symbol before anything refers to it.
    for domain in interface.handle_domains() {
        let canonical_name = fol_types::canonical_identifier_key(domain);
        let symbol_id = program.symbols.push(ResolvedSymbol {
            id: SymbolId(0),
            name: domain.to_string(),
            canonical_name: canonical_name.clone(),
            duplicate_key: format!("type#{canonical_name}"),
            kind: SymbolKind::Type,
            scope: root_scope,
            source_unit: source_unit_id,
            origin: None,
            visibility: Some(fol_parser::ast::ParsedDeclVisibility::Exported),
            declaration_scope: None,
            mounted_from: None,
            is_mutable: false,
        });
        if let Some(symbol) = program.symbols.get_mut(symbol_id) {
            symbol.id = symbol_id;
        }
        if let Some(scope) = program.scopes.get_mut(root_scope) {
            scope.symbols.push(symbol_id);
            scope
                .symbol_keys
                .entry(canonical_name)
                .or_default()
                .push(symbol_id);
        }
        program.register_foreign_handle(
            symbol_id,
            ForeignHandleBinding {
                alias: interface.alias.clone(),
                domain: domain.to_string(),
                released: interface.releases_handle(domain),
            },
        );
    }

    // Records next, for the same reason handle domains come first: a routine's
    // signature names one, and a FOL author writes `alias::point` in type
    // position, so the symbol has to exist before anything refers to it.
    let mut record_symbols = BTreeMap::new();
    for (name, fields) in interface.record_shapes() {
        let canonical_name = fol_types::canonical_identifier_key(name);
        let symbol_id = program.symbols.push(ResolvedSymbol {
            id: SymbolId(0),
            name: name.to_string(),
            canonical_name: canonical_name.clone(),
            duplicate_key: format!("type#{canonical_name}"),
            kind: SymbolKind::Type,
            scope: root_scope,
            source_unit: source_unit_id,
            origin: None,
            visibility: Some(fol_parser::ast::ParsedDeclVisibility::Exported),
            declaration_scope: None,
            mounted_from: None,
            is_mutable: false,
        });
        if let Some(symbol) = program.symbols.get_mut(symbol_id) {
            symbol.id = symbol_id;
        }
        if let Some(scope) = program.scopes.get_mut(root_scope) {
            scope.symbols.push(symbol_id);
            scope
                .symbol_keys
                .entry(canonical_name)
                .or_default()
                .push(symbol_id);
        }
        program.register_foreign_record(
            symbol_id,
            ForeignRecordBinding {
                alias: interface.alias.clone(),
                name: name.to_string(),
                field_order: fields.iter().map(|field| field.name.clone()).collect(),
                align: interface.record_alignment(name),
            },
        );
        record_symbols.insert(name.to_string(), symbol_id);
    }

    // A typedef is a second key for the record's own symbol, not a second
    // symbol: a value written as `yaml_parser_t` must be the same nominal type
    // a routine taking `yaml_parser_s *` expects. A name already taken keeps
    // its owner.
    for (alias, record) in interface.record_aliases() {
        let Some(symbol_id) = record_symbols.get(record).copied() else {
            continue;
        };
        if let Some(scope) = program.scopes.get_mut(root_scope) {
            scope
                .symbol_keys
                .entry(fol_types::canonical_identifier_key(alias))
                .or_insert_with(|| vec![symbol_id]);
        }
    }

    for routine in &interface.routines {
        // A buffer domain's release is not mounted: FOL never holds the
        // provider's memory, so there is nothing for a program to release.
        if !routine.is_mountable() {
            continue;
        }
        let canonical_name = fol_types::canonical_identifier_key(&routine.fol_name);
        let symbol_id = program.symbols.push(ResolvedSymbol {
            id: SymbolId(0),
            name: routine.fol_name.clone(),
            canonical_name: canonical_name.clone(),
            duplicate_key: format!("routine#{canonical_name}"),
            kind: SymbolKind::Routine,
            scope: root_scope,
            source_unit: source_unit_id,
            // No FOL declaration exists, so there is no syntax to anchor to.
            origin: None,
            // Exported, or an importing package could not call it -- which is
            // the entire point of synthesizing the namespace.
            visibility: Some(fol_parser::ast::ParsedDeclVisibility::Exported),
            declaration_scope: None,
            mounted_from: None,
            is_mutable: false,
        });
        if let Some(symbol) = program.symbols.get_mut(symbol_id) {
            symbol.id = symbol_id;
        }
        if let Some(scope) = program.scopes.get_mut(root_scope) {
            scope.symbols.push(symbol_id);
            scope
                .symbol_keys
                .entry(canonical_name)
                .or_default()
                .push(symbol_id);
        }
        program.register_foreign_routine(
            symbol_id,
            ForeignRoutineBinding {
                alias: interface.alias.clone(),
                symbol: routine.symbol.clone(),
                fol_name: routine.fol_name.clone(),
                callback_has_context: routine.callback_context_index().is_some(),
                callback_context_last: routine.parameters.iter().any(|parameter| {
                    matches!(
                        interface.types.get(parameter.type_id),
                        Some(fol_abi::AbiType::Callback {
                            context: fol_abi::CallbackContextSlot::Last,
                            ..
                        })
                    )
                }),
                callback_keeper_record: routine.parameters.iter().find_map(|parameter| {
                    match interface.types.get(parameter.type_id) {
                        Some(fol_abi::AbiType::Callback { keeper_record, .. }) => {
                            keeper_record.clone()
                        }
                        _ => None,
                    }
                }),
                callback_keeper_context: routine.callback_context_is_keeper(),
                callback_context_setter: routine
                    .callback
                    .as_ref()
                    .and_then(|use_| use_.context_setter.clone()),
                // The keeper's position among the arguments FOL passes, which
                // is what the call site indexes; the manifest's index counts
                // the hidden context too.
                callback_kept_by: routine.callback_keeper_index().and_then(|index| {
                    routine
                        .call_parameters()
                        .iter()
                        .position(|parameter| std::ptr::eq(*parameter, &routine.parameters[index]))
                }),
                callback_kept_by_return: routine.callback_kept_by_return(),
                callback_table_kept: routine.callback_table.is_some()
                    && routine
                        .callback
                        .as_ref()
                        .and_then(|use_| use_.kept_by.as_deref())
                        .is_some(),
                releases_kept: routine.releases_kept.as_ref().and_then(|released| {
                    routine
                        .call_parameters()
                        .iter()
                        .position(|parameter| &parameter.name == released)
                }),
                written_arg: routine.written.as_ref().and_then(|written| {
                    routine
                        .call_parameters()
                        .iter()
                        .position(|parameter| parameter.name == written.parameter)
                }),
                raw_bytes_args: routine
                    .call_parameters()
                    .iter()
                    .enumerate()
                    .filter(|(_, parameter)| {
                        matches!(
                            interface.types.get(parameter.type_id),
                            Some(
                                fol_abi::AbiType::RawBytes { .. }
                                    | fol_abi::AbiType::RawSlice { .. }
                            )
                        )
                    })
                    .map(|(position, _)| position)
                    .collect(),
                string_list_args: routine
                    .call_parameters()
                    .iter()
                    .enumerate()
                    .filter_map(|(position, parameter)| {
                        match interface.types.get(parameter.type_id) {
                            Some(fol_abi::AbiType::CStringList { counted }) => {
                                Some((position, *counted))
                            }
                            _ => None,
                        }
                    })
                    .collect(),
            },
        );
    }

    // Enumerators last, as values. One whose folded name a routine already
    // holds (`JSON_OBJECT` beside `json_object()`) is not mounted.
    for (name, constant) in &interface.constants {
        let canonical_name = fol_types::canonical_identifier_key(name);
        let names_a_routine = program.scopes.get(root_scope).is_some_and(|scope| {
            scope
                .symbol_keys
                .get(&canonical_name)
                .into_iter()
                .flatten()
                .any(|id| program.foreign_routine(*id).is_some())
        });
        if names_a_routine {
            continue;
        }
        let symbol_id = program.symbols.push(ResolvedSymbol {
            id: SymbolId(0),
            name: name.clone(),
            canonical_name: canonical_name.clone(),
            duplicate_key: format!("value#{canonical_name}"),
            kind: SymbolKind::ValueBinding,
            scope: root_scope,
            source_unit: source_unit_id,
            origin: None,
            visibility: Some(fol_parser::ast::ParsedDeclVisibility::Exported),
            declaration_scope: None,
            mounted_from: None,
            is_mutable: false,
        });
        if let Some(symbol) = program.symbols.get_mut(symbol_id) {
            symbol.id = symbol_id;
        }
        if let Some(scope) = program.scopes.get_mut(root_scope) {
            scope.symbols.push(symbol_id);
            scope
                .symbol_keys
                .entry(canonical_name)
                .or_default()
                .push(symbol_id);
        }
        program.register_foreign_constant(
            symbol_id,
            ForeignConstantBinding {
                alias: interface.alias.clone(),
                name: name.clone(),
                value: constant.value,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fol_abi::{
        AbiCallingConvention, AbiSourceOrigin, AbiTypeTable, ImportEffects, ImportErrorConvention,
        ImportedRoutine,
    };

    fn interface(alias: &str, names: &[&str]) -> ImportedInterface {
        let mut types = AbiTypeTable::new();
        let int_id = types.intern_int(fol_types::IntWidth::I32);
        ImportedInterface {
            alias: alias.to_string(),
            type_aliases: Default::default(),
            constants: Default::default(),
            target: fol_types::ResolvedTarget::resolve("x86_64-unknown-linux-gnu")
                .expect("certified target"),
            types,
            routines: names
                .iter()
                .map(|name| ImportedRoutine {
                    symbol: format!("c_{name}"),
                    fol_name: (*name).to_string(),
                    convention: AbiCallingConvention::C,
                    parameters: Vec::new(),
                    result: int_id,
                    error: ImportErrorConvention::Infallible,
                    effects: ImportEffects::default(),
                    handle: None,
                    callback: None,
                    buffers: Vec::new(),
                    strings: Default::default(),
                    string_lists: Default::default(),
                    loader: None,
                    nullable_result: false,
                    borrowed_array_length: None,
                    out_string: false,
                    handle_borrows: Default::default(),
                    pass_null: Default::default(),
                    owned_buffer: None,
                    owned_destroy: None,
                    context_setter_for: None,
                    result_is_function_pointer: false,
                    releases_kept: None,
                    field_read: None,
                    written: None,
                    upcasts: Default::default(),
                    callback_table: None,
                    origin: AbiSourceOrigin::default(),
                })
                .collect(),
        }
    }

    fn empty_program() -> ResolvedProgram {
        ResolvedProgram::new(fol_parser::ast::ParsedPackage {
            package: "demo".to_string(),
            source_units: vec![fol_parser::ast::ParsedSourceUnit {
                path: "lib.fol".to_string(),
                package: "demo".to_string(),
                namespace: "demo".to_string(),
                kind: ParsedSourceUnitKind::Ordinary,
                items: Vec::new(),
            }],
            syntax_index: Default::default(),
        })
    }

    #[test]
    fn an_import_becomes_a_namespace_of_routine_symbols() {
        let mut program = empty_program();
        inject_c_import_namespaces(&mut program, &[interface("c_math", &["add_one", "square"])]);

        let scope = program
            .namespace_scope("c_math")
            .expect("the alias should become a namespace");
        let names: Vec<&str> = program
            .symbols_in_scope(scope)
            .iter()
            .map(|symbol| symbol.name.as_str())
            .collect();
        assert_eq!(names, vec!["add_one", "square"]);
        assert!(program
            .symbols_in_scope(scope)
            .iter()
            .all(|symbol| symbol.kind == SymbolKind::Routine));
    }

    /// An alias the package already owns still mounts, and the import wins it.
    ///
    /// A package is named after its directory, so a directory called `demo`
    /// beside an import aliased `demo` collides by accident of layout. This
    /// used to skip the import silently, losing the whole namespace: every
    /// call through it failed as "could not resolve", pointing at the author's
    /// own code rather than at the import that had not mounted.
    #[test]
    fn an_alias_the_package_already_owns_still_mounts() {
        let mut program = empty_program();
        let package_scope = program
            .namespace_scope("demo")
            .expect("the package owns its own name first");

        inject_c_import_namespaces(&mut program, &[interface("demo", &["add_one"])]);

        let import_scope = program
            .c_import_scope("demo")
            .expect("the import mounts despite the collision");
        assert_ne!(
            import_scope, package_scope,
            "the import gets its own scope rather than joining the package's"
        );
        assert_eq!(
            program.namespace_scope("demo"),
            Some(package_scope),
            "the package keeps the scope its own declarations are collected into"
        );
        assert!(program
            .source_units
            .iter()
            .any(|unit| unit.path == synthetic_source_path("demo")));
    }

    #[test]
    fn injection_is_idempotent() {
        let mut program = empty_program();
        let interfaces = [interface("c_math", &["add_one"])];
        inject_c_import_namespaces(&mut program, &interfaces);
        let after_first = program.symbols.len();
        inject_c_import_namespaces(&mut program, &interfaces);

        assert_eq!(
            program.symbols.len(),
            after_first,
            "re-injecting the same alias must not duplicate its routines"
        );
    }

    #[test]
    fn two_imports_get_separate_namespaces() {
        let mut program = empty_program();
        inject_c_import_namespaces(
            &mut program,
            &[interface("c_math", &["add"]), interface("c_str", &["add"])],
        );

        let math = program.namespace_scope("c_math").expect("c_math");
        let string = program.namespace_scope("c_str").expect("c_str");
        assert_ne!(math, string, "distinct aliases are distinct namespaces");
        // The same FOL name in two imports is two symbols, not a collision.
        assert_eq!(program.symbols_in_scope(math).len(), 1);
        assert_eq!(program.symbols_in_scope(string).len(), 1);
    }

    #[test]
    fn enumerators_mount_as_values_and_a_routine_keeps_a_folded_name() {
        let mut program = empty_program();
        let mut import = interface("jsn", &["json_object"]);
        let int_id = fol_abi::AbiTypeId(0);
        for (name, value) in [("JSON_OBJECT", 0), ("JSON_ARRAY", 1), ("DOWN", -2)] {
            import.constants.insert(
                name.to_string(),
                fol_abi::ImportedConstant {
                    type_id: int_id,
                    value,
                },
            );
        }
        inject_c_import_namespaces(&mut program, &[import]);

        let scope = program.c_import_scope("jsn").expect("namespace");
        let constants: Vec<(&str, i128)> = program
            .symbols_in_scope(scope)
            .iter()
            .filter(|symbol| symbol.kind == SymbolKind::ValueBinding)
            .map(|symbol| {
                let binding = program
                    .foreign_constant(symbol.id)
                    .expect("every mounted value is a foreign constant");
                assert_eq!(binding.name, symbol.name);
                (symbol.name.as_str(), binding.value)
            })
            .collect();
        assert_eq!(constants, vec![("DOWN", -2), ("JSON_ARRAY", 1)]);
        let routine = program.symbols_named_in_scope(scope, "jsonobject");
        assert_eq!(routine.len(), 1, "the routine keeps the folded name");
        assert_eq!(routine[0].kind, SymbolKind::Routine);
    }

    #[test]
    fn a_foreign_routine_carries_no_syntax_origin() {
        let mut program = empty_program();
        inject_c_import_namespaces(&mut program, &[interface("c_math", &["add_one"])]);

        let scope = program.namespace_scope("c_math").expect("namespace");
        let symbol = program.symbols_in_scope(scope)[0].clone();
        // There is no FOL source for a C declaration; pointing at one would be
        // a lie the editor would then try to open.
        assert!(symbol.origin.is_none());
        assert_eq!(
            program
                .source_unit(symbol.source_unit)
                .map(|unit| unit.path.as_str()),
            Some("<c-import:c_math>")
        );
    }
}
