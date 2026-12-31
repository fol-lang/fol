use crate::api::{
    BuildCImportRequest, DependencyOverrideRequest, DependencyRequest, PathHandleClass,
    PathHandleProvenance, SourceFileHandle,
};
use crate::eval::{
    BuildEvaluationError, BuildEvaluationOperation, BuildEvaluationOperationKind,
    BuildEvaluationRunArgKind,
};
use crate::runtime::{
    BuildRuntimeDependencyExport, BuildRuntimeDependencyExportKind, BuildRuntimeDependencyQuery,
    BuildRuntimeDependencyQueryKind, BuildRuntimeGeneratedFileKind,
};
use fol_parser::ast::AstNode;

use super::core::BuildBodyExecutor;
use super::types::ExecValue;

impl BuildBodyExecutor {
    fn validate_export_name(&self, method: &str, name: &str) -> Result<(), BuildEvaluationError> {
        if !super::core::is_valid_identifier(name) {
            return Err(self.invalid_config(
                method,
                format!("export name '{}' must match [a-z][a-z0-9_-]*", name),
            ));
        }
        Ok(())
    }

    /// The alias names the FOL namespace the foreign package mounts under, so
    /// it is validated here rather than at link time.
    fn resolve_c_import_alias(
        &self,
        method: &str,
        fields: &[fol_parser::ast::RecordInitField],
    ) -> Result<String, BuildEvaluationError> {
        let field = fields
            .iter()
            .find(|field| field.name == "alias")
            .ok_or_else(|| self.invalid_config(method, "missing required string field 'alias'"))?;
        let alias = self
            .resolve_string(&field.value)
            .ok_or_else(|| self.invalid_config(method, "'alias' must be a string"))?;
        Ok(alias)
    }

    fn resolve_optional_c_import_string(
        &self,
        method: &str,
        fields: &[fol_parser::ast::RecordInitField],
        field_name: &str,
    ) -> Result<Option<String>, BuildEvaluationError> {
        let Some(field) = fields.iter().find(|field| field.name == field_name) else {
            return Ok(None);
        };
        self.resolve_string(&field.value)
            .map(Some)
            .ok_or_else(|| self.invalid_config(method, format!("'{field_name}' must be a string")))
    }

    /// A repeated field is written `{ "a", "b" }`, the container literal the
    /// M0 fixture froze. Every element must be a plain string.
    fn resolve_c_import_strings(
        &self,
        method: &str,
        fields: &[fol_parser::ast::RecordInitField],
        field_name: &str,
    ) -> Result<Vec<String>, BuildEvaluationError> {
        let Some(field) = fields.iter().find(|field| field.name == field_name) else {
            return Ok(Vec::new());
        };
        let AstNode::ContainerLiteral { elements, .. } = &field.value else {
            return Err(self.invalid_config(
                method,
                format!("'{field_name}' must be a container literal of strings"),
            ));
        };
        elements
            .iter()
            .map(|element| {
                self.resolve_string(element).ok_or_else(|| {
                    self.invalid_config(
                        method,
                        format!("every '{field_name}' entry must be a string"),
                    )
                })
            })
            .collect()
    }

    fn resolve_local_c_import_file(
        &mut self,
        method: &str,
        fields: &[fol_parser::ast::RecordInitField],
        field_name: &str,
    ) -> Result<SourceFileHandle, BuildEvaluationError> {
        self.resolve_c_import_file(method, fields, field_name, false)
    }

    /// Resolves `provider` from either a local file handle or a dependency-exported file handle.
    fn resolve_c_import_provider_file(
        &mut self,
        method: &str,
        fields: &[fol_parser::ast::RecordInitField],
    ) -> Result<SourceFileHandle, BuildEvaluationError> {
        self.resolve_c_import_file(method, fields, "provider", true)
    }

    fn resolve_c_import_extra_headers(
        &mut self,
        method: &str,
        fields: &[fol_parser::ast::RecordInitField],
    ) -> Result<Vec<String>, BuildEvaluationError> {
        let Some(field) = fields.iter().find(|field| field.name == "extra_headers") else {
            return Ok(Vec::new());
        };
        let AstNode::ContainerLiteral { elements, .. } = &field.value else {
            return Err(self.invalid_config(
                method,
                "'extra_headers' must be a container literal of header file handles",
            ));
        };
        let mut out = Vec::with_capacity(elements.len());
        for element in elements {
            let evaluated = match element {
                AstNode::Identifier { name, .. } => self.scope.get(name.as_str()).cloned(),
                AstNode::MethodCall { .. } | AstNode::FunctionCall { .. } => {
                    self.eval_expr(element)?
                }
                _ => None,
            };
            match evaluated {
                Some(ExecValue::SourceFile {
                    path,
                    provenance: PathHandleProvenance::Source | PathHandleProvenance::PkgConfigHeader,
                }) => out.push(path),
                _ => {
                    return Err(self.invalid_config(
                        method,
                        "every 'extra_headers' entry must be a local source-file or pkg-config header handle",
                    ));
                }
            }
        }
        Ok(out)
    }

    fn resolve_c_import_file(
        &mut self,
        method: &str,
        fields: &[fol_parser::ast::RecordInitField],
        field_name: &str,
        dependency_file: bool,
    ) -> Result<SourceFileHandle, BuildEvaluationError> {
        let expected = if dependency_file {
            "a local source-file or dependency-file handle"
        } else {
            "a local source-file handle"
        };
        let field = fields
            .iter()
            .find(|field| field.name == field_name)
            .ok_or_else(|| {
                self.invalid_config(
                    method,
                    format!("missing required source-file field '{field_name}'"),
                )
            })?;
        let evaluated = match &field.value {
            AstNode::Identifier { name, .. } => self.scope.get(name.as_str()).cloned(),
            AstNode::MethodCall { .. } | AstNode::FunctionCall { .. } => {
                self.eval_expr(&field.value)?
            }
            _ => None,
        };
        match evaluated {
            Some(ExecValue::SourceFile {
                path,
                provenance: PathHandleProvenance::Source,
            }) => Ok(SourceFileHandle {
                relative_path: path,
            }),
            Some(ExecValue::SourceFile {
                path,
                provenance: PathHandleProvenance::PkgConfigHeader,
            }) if field_name == "header" => Ok(SourceFileHandle {
                relative_path: path,
            }),
            Some(ExecValue::SourceFile {
                path,
                provenance: PathHandleProvenance::PkgConfigLibrary,
            }) if field_name == "provider" => Ok(SourceFileHandle {
                relative_path: path,
            }),
            Some(ExecValue::SourceFile {
                path,
                provenance: PathHandleProvenance::DependencyFile,
            }) if dependency_file => Ok(SourceFileHandle {
                relative_path: path,
            }),
            Some(ExecValue::SourceFile {
                provenance: PathHandleProvenance::DependencyFile,
                ..
            }) => Err(self.invalid_config(
                method,
                format!("'{field_name}' must be {expected}, not a dependency-file handle"),
            )),
            Some(ExecValue::SourceFile {
                provenance: PathHandleProvenance::PkgConfigHeader,
                ..
            }) => Err(self.invalid_config(
                method,
                format!("'{field_name}' must be {expected}, not a pkg-config header handle"),
            )),
            Some(ExecValue::SourceFile {
                provenance: PathHandleProvenance::PkgConfigLibrary,
                ..
            }) => Err(self.invalid_config(
                method,
                format!("'{field_name}' must be {expected}, not a pkg-config library handle"),
            )),
            Some(ExecValue::SourceFile { .. }) => Err(self.invalid_config(
                method,
                format!("'{field_name}' must be {expected}, not a dependency-path handle"),
            )),
            Some(ExecValue::SourceDir { provenance, .. }) => {
                let actual = if provenance == PathHandleProvenance::DependencyDir {
                    "dependency-dir handle"
                } else {
                    "source-dir handle"
                };
                Err(self.invalid_config(
                    method,
                    format!("'{field_name}' must be {expected}, not a {actual}"),
                ))
            }
            Some(ExecValue::GeneratedFile { provenance, .. }) => {
                let actual = match provenance {
                    PathHandleProvenance::Generated => "generated-output handle",
                    PathHandleProvenance::DependencyGenerated => {
                        "dependency-generated-output handle"
                    }
                    PathHandleProvenance::DependencyPath => "dependency-path handle",
                    PathHandleProvenance::DependencyFile => "dependency-file handle",
                    PathHandleProvenance::DependencyDir => "dependency-dir handle",
                    PathHandleProvenance::Source => "source-path handle",
                    PathHandleProvenance::PkgConfigHeader => "pkg-config header handle",
                    PathHandleProvenance::PkgConfigLibrary => "pkg-config library handle",
                };
                Err(self.invalid_config(
                    method,
                    format!("'{field_name}' must be {expected}, not a {actual}"),
                ))
            }
            _ => Err(self.invalid_config(method, format!("'{field_name}' must be {expected}"))),
        }
    }

    fn resolve_i64_node(node: &AstNode) -> Option<i64> {
        match node {
            AstNode::Literal(fol_parser::ast::Literal::Integer(value)) => {
                i64::try_from(*value).ok()
            }
            AstNode::UnaryOp {
                op: fol_parser::ast::UnaryOperator::Neg,
                operand,
            } => {
                if let AstNode::Literal(fol_parser::ast::Literal::Integer(value)) = operand.as_ref()
                {
                    if *value == (i64::MIN as i128).unsigned_abs() {
                        return Some(i64::MIN);
                    }
                }
                Self::resolve_i64_node(operand)?.checked_neg()
            }
            AstNode::BinaryOp {
                op: fol_parser::ast::BinaryOperator::Sub,
                left,
                right,
            } => Self::resolve_i64_node(left)?.checked_sub(Self::resolve_i64_node(right)?),
            _ => None,
        }
    }

    fn resolve_bool_node(&self, node: &AstNode) -> Option<bool> {
        match node {
            AstNode::Literal(fol_parser::ast::Literal::Boolean(value)) => Some(*value),
            _ => None,
        }
    }

    fn resolve_string_list_node(
        &self,
        method: &str,
        node: &AstNode,
        field_name: &str,
    ) -> Result<Vec<String>, BuildEvaluationError> {
        let AstNode::ContainerLiteral { elements, .. } = node else {
            return Err(self.invalid_config(
                method,
                format!("'{field_name}' must be a container literal of strings"),
            ));
        };
        elements
            .iter()
            .map(|element| {
                self.resolve_string(element).ok_or_else(|| {
                    self.invalid_config(
                        method,
                        format!("every '{field_name}' entry must be a string"),
                    )
                })
            })
            .collect()
    }

    fn resolve_string_or_list_node(
        &self,
        method: &str,
        node: &AstNode,
        field_name: &str,
    ) -> Result<Vec<String>, BuildEvaluationError> {
        if let Some(single) = self.resolve_string(node) {
            return Ok(vec![single]);
        }
        self.resolve_string_list_node(method, node, field_name)
    }

    fn resolve_i64_list_node(
        &self,
        method: &str,
        node: &AstNode,
        field_name: &str,
    ) -> Result<Vec<i64>, BuildEvaluationError> {
        let AstNode::ContainerLiteral { elements, .. } = node else {
            return Err(self.invalid_config(
                method,
                format!("'{field_name}' must be a container literal of integers"),
            ));
        };
        elements
            .iter()
            .map(|element| {
                Self::resolve_i64_node(element).ok_or_else(|| {
                    self.invalid_config(
                        method,
                        format!("every '{field_name}' entry must be an integer"),
                    )
                })
            })
            .collect()
    }

    fn resolve_record_entries<'a>(
        &self,
        method: &str,
        node: &'a AstNode,
        field_name: &str,
    ) -> Result<&'a [fol_parser::ast::RecordInitField], BuildEvaluationError> {
        match node {
            AstNode::RecordInit { fields, .. } => Ok(fields.as_slice()),
            AstNode::ContainerLiteral { elements, .. } if elements.is_empty() => Ok(&[]),
            _ => Err(self.invalid_config(method, format!("'{field_name}' must be a record"))),
        }
    }

    fn resolve_c_import_overlay(
        &self,
        method: &str,
        fields: &[fol_parser::ast::RecordInitField],
    ) -> Result<Option<fol_abi::AnnotationOverlay>, BuildEvaluationError> {
        let default_error =
            self.resolve_optional_c_import_string(method, fields, "default_error")?;
        let handles_field = fields.iter().find(|field| field.name == "handles");
        let buffers_field = fields.iter().find(|field| field.name == "buffers");
        let routines_field = fields.iter().find(|field| field.name == "routines");
        if default_error.is_none()
            && handles_field.is_none()
            && buffers_field.is_none()
            && routines_field.is_none()
        {
            return Ok(None);
        }

        let mut builder = fol_abi::AnnotationOverlayBuilder::new();
        let map_ann_err = |error: fol_abi::AnnotationError| {
            self.invalid_config(method, format!("[{}] {error}", error.diagnostic_code()))
        };

        if let Some(convention) = default_error {
            builder.set_default_error(convention).map_err(map_ann_err)?;
        }

        let mut shorthand_routines: std::collections::BTreeMap<
            String,
            (String, &'static str, bool),
        > = std::collections::BTreeMap::new();

        if let Some(field) = handles_field {
            for entry in self.resolve_record_entries(method, &field.value, "handles")? {
                let mut spec = fol_abi::HandleDomainSpec::default();
                let domain_fields =
                    self.resolve_record_entries(method, &entry.value, &entry.name)?;
                for prop in domain_fields {
                    match prop.name.as_str() {
                        "destroy" => {
                            spec.destroy =
                                Some(self.resolve_string(&prop.value).ok_or_else(|| {
                                    self.invalid_config(
                                        method,
                                        format!(
                                            "handle '{}' field 'destroy' must be a string",
                                            entry.name
                                        ),
                                    )
                                })?);
                        }
                        "record" => {
                            spec.record =
                                Some(self.resolve_string(&prop.value).ok_or_else(|| {
                                    self.invalid_config(
                                        method,
                                        format!(
                                            "handle '{}' field 'record' must be a string",
                                            entry.name
                                        ),
                                    )
                                })?);
                        }
                        "context_setter" => {
                            spec.context_setter =
                                Some(self.resolve_string(&prop.value).ok_or_else(|| {
                                    self.invalid_config(
                                        method,
                                        format!(
                                            "handle '{}' field 'context_setter' must be a string",
                                            entry.name
                                        ),
                                    )
                                })?);
                        }
                        "fields" => {
                            spec.fields =
                                self.resolve_string_list_node(method, &prop.value, "fields")?;
                        }
                        "string_fields" => {
                            spec.string_fields = self.resolve_string_list_node(
                                method,
                                &prop.value,
                                "string_fields",
                            )?;
                        }
                        "byte_fields" => {
                            spec.byte_fields =
                                self.resolve_string_list_node(method, &prop.value, "byte_fields")?;
                        }
                        "array_fields" => {
                            spec.array_fields =
                                self.resolve_string_list_node(method, &prop.value, "array_fields")?;
                        }
                        "void_handle" => {
                            spec.void_handle =
                                self.resolve_bool_node(&prop.value).ok_or_else(|| {
                                    self.invalid_config(
                                        method,
                                        format!(
                                            "handle '{}' field 'void_handle' must be a bol",
                                            entry.name
                                        ),
                                    )
                                })?;
                        }
                        "borrows" | "produces" | "produces_nullable" | "consumes" => {
                            let (role, nullable) = match prop.name.as_str() {
                                "borrows" => ("borrows", false),
                                "produces" => ("produces", false),
                                "produces_nullable" => ("produces", true),
                                _ => ("consumes", false),
                            };
                            let names = self.resolve_string_list_node(
                                method,
                                &prop.value,
                                prop.name.as_str(),
                            )?;
                            for routine_name in names {
                                if let Some((prev_domain, prev_role, _)) = shorthand_routines
                                    .insert(
                                        routine_name.clone(),
                                        (entry.name.clone(), role, nullable),
                                    )
                                {
                                    return Err(self.invalid_config(
                                        method,
                                        format!(
                                            "routine '{routine_name}' is declared multiple times in handle shorthands ('{prev_domain}.{prev_role}' and '{}.{role}')",
                                            entry.name
                                        ),
                                    ));
                                }
                            }
                        }
                        other => {
                            return Err(self.invalid_config(
                                method,
                                format!(
                                    "unknown handle key '{other}' on handle domain '{}'",
                                    entry.name
                                ),
                            ));
                        }
                    }
                }
                builder
                    .add_handle(entry.name.clone(), spec)
                    .map_err(map_ann_err)?;
            }
        }

        if let Some(field) = buffers_field {
            for entry in self.resolve_record_entries(method, &field.value, "buffers")? {
                let mut destroy = None;
                let domain_fields =
                    self.resolve_record_entries(method, &entry.value, &entry.name)?;
                for prop in domain_fields {
                    match prop.name.as_str() {
                        "destroy" => {
                            destroy = Some(self.resolve_string(&prop.value).ok_or_else(|| {
                                self.invalid_config(
                                    method,
                                    format!(
                                        "buffer '{}' field 'destroy' must be a string",
                                        entry.name
                                    ),
                                )
                            })?);
                        }
                        other => {
                            return Err(self.invalid_config(
                                method,
                                format!(
                                    "unknown buffer key '{other}' on buffer domain '{}'",
                                    entry.name
                                ),
                            ));
                        }
                    }
                }
                let destroy = destroy.ok_or_else(|| {
                    self.invalid_config(
                        method,
                        format!(
                            "buffer domain '{}' is missing required key 'destroy'",
                            entry.name
                        ),
                    )
                })?;
                builder
                    .add_buffer(entry.name.clone(), destroy)
                    .map_err(map_ann_err)?;
            }
        }

        if let Some(field) = routines_field {
            for entry in self.resolve_record_entries(method, &field.value, "routines")? {
                let mut spec = fol_abi::RoutineSpec::default();
                let routine_fields =
                    self.resolve_record_entries(method, &entry.value, &entry.name)?;
                for prop in routine_fields {
                    let key = prop.name.as_str();
                    let expect_str = || {
                        self.resolve_string(&prop.value).ok_or_else(|| {
                            self.invalid_config(
                                method,
                                format!("routine '{}' field '{key}' must be a string", entry.name),
                            )
                        })
                    };
                    match key {
                        "fol_name" => spec.fol_name = Some(expect_str()?),
                        "error" => spec.error = Some(expect_str()?),
                        "status_ok" => {
                            spec.status_ok =
                                Some(self.resolve_i64_list_node(method, &prop.value, key)?);
                        }
                        "status_error" => {
                            spec.status_error =
                                Some(self.resolve_i64_list_node(method, &prop.value, key)?);
                        }
                        "out" => spec.out = Some(expect_str()?),
                        "effects" => {
                            spec.effects =
                                self.resolve_string_list_node(method, &prop.value, key)?;
                        }
                        "handle" => spec.handle = Some(expect_str()?),
                        "handle_role" => spec.handle_role = Some(expect_str()?),
                        "handle_borrows" => match &prop.value {
                            AstNode::RecordInit { fields, .. } => {
                                for pair in fields {
                                    let domain = self.resolve_string(&pair.value).ok_or_else(|| {
                                        self.invalid_config(
                                            method,
                                            format!(
                                                "routine '{}' handle_borrows '{}' must map to a handle domain string",
                                                entry.name, pair.name
                                            ),
                                        )
                                    })?;
                                    spec.handle_borrows.insert(pair.name.clone());
                                    spec.handle_borrow_domains.insert(pair.name.clone(), domain);
                                }
                            }
                            _ => {
                                spec.handle_borrows.extend(self.resolve_string_list_node(
                                    method,
                                    &prop.value,
                                    key,
                                )?);
                            }
                        },
                        "callback" => {
                            spec.callback =
                                Some(self.resolve_string_or_list_node(method, &prop.value, key)?);
                        }
                        "callback_context" => spec.callback_context = Some(expect_str()?),
                        "callback_context_slot" => {
                            spec.callback_context_slot = Some(expect_str()?);
                        }
                        "callback_kept_by" => spec.callback_kept_by = Some(expect_str()?),
                        "callback_strings" => {
                            spec.callback_strings =
                                self.resolve_i64_list_node(method, &prop.value, key)?;
                        }
                        "callback_string_lists" => {
                            spec.callback_string_lists =
                                self.resolve_i64_list_node(method, &prop.value, key)?;
                        }
                        "callback_table" => spec.callback_table = Some(expect_str()?),
                        "releases_kept" => spec.releases_kept = Some(expect_str()?),
                        "buffer" => {
                            spec.buffer =
                                Some(self.resolve_string_or_list_node(method, &prop.value, key)?);
                        }
                        "buffer_length" => {
                            spec.buffer_length =
                                Some(self.resolve_string_or_list_node(method, &prop.value, key)?);
                        }
                        "buffer_domain" => spec.buffer_domain = Some(expect_str()?),
                        "buffer_role" => spec.buffer_role = Some(expect_str()?),
                        "buffer_capacity" => spec.buffer_capacity = Some(expect_str()?),
                        "written_buffer" => spec.written_buffer = Some(expect_str()?),
                        "written_length" => spec.written_length = Some(expect_str()?),
                        "written_length_in" => spec.written_length_in = Some(expect_str()?),
                        "written_capacity" => {
                            let cap = Self::resolve_i64_node(&prop.value).ok_or_else(|| {
                                self.invalid_config(
                                    method,
                                    format!(
                                        "routine '{}' field 'written_capacity' must be an integer",
                                        entry.name
                                    ),
                                )
                            })?;
                            spec.written_capacity = Some(cap);
                        }
                        "bytes" => {
                            spec.bytes.extend(self.resolve_string_list_node(
                                method,
                                &prop.value,
                                key,
                            )?);
                        }
                        "slice" => {
                            spec.slices.extend(self.resolve_string_list_node(
                                method,
                                &prop.value,
                                key,
                            )?);
                        }
                        "offset_ptr" => {
                            spec.offset_ptrs.extend(self.resolve_string_list_node(
                                method,
                                &prop.value,
                                key,
                            )?);
                        }
                        "borrowed_array_length" => {
                            spec.borrowed_array_length = Some(expect_str()?);
                        }
                        "nullable_result" => {
                            spec.nullable_result =
                                self.resolve_bool_node(&prop.value).ok_or_else(|| {
                                    self.invalid_config(
                                        method,
                                        format!(
                                            "routine '{}' field 'nullable_result' must be a boolean",
                                            entry.name
                                        ),
                                    )
                                })?;
                        }
                        "out_string" => {
                            spec.out_string =
                                self.resolve_bool_node(&prop.value).ok_or_else(|| {
                                    self.invalid_config(
                                        method,
                                        format!(
                                            "routine '{}' field 'out_string' must be a boolean",
                                            entry.name
                                        ),
                                    )
                                })?;
                        }
                        "string" => {
                            spec.strings.extend(self.resolve_string_list_node(
                                method,
                                &prop.value,
                                key,
                            )?);
                        }
                        "string_list" => {
                            spec.string_list =
                                Some(self.resolve_string_or_list_node(method, &prop.value, key)?);
                        }
                        "string_list_length" => {
                            spec.string_list_length =
                                Some(self.resolve_string_or_list_node(method, &prop.value, key)?);
                        }
                        "loader" => spec.loader = Some(expect_str()?),
                        "string_result" => {
                            spec.string_result =
                                self.resolve_bool_node(&prop.value).ok_or_else(|| {
                                    self.invalid_config(
                                        method,
                                        format!(
                                            "routine '{}' field 'string_result' must be a boolean",
                                            entry.name
                                        ),
                                    )
                                })?;
                        }
                        "pass_null" => {
                            spec.pass_null.extend(self.resolve_string_list_node(
                                method,
                                &prop.value,
                                key,
                            )?);
                        }
                        "nullable" | "transferred" | "retained" | "reads" | "writes"
                        | "reads_writes" => {
                            let names = self.resolve_string_list_node(method, &prop.value, key)?;
                            for name in names {
                                let contract = spec.pointers.entry(name).or_default();
                                match key {
                                    "nullable" => contract.nullable = true,
                                    "transferred" => contract.transferred = true,
                                    "retained" => contract.retained = true,
                                    "reads" => {
                                        contract.direction = Some(fol_abi::AbiDirection::In);
                                    }
                                    "writes" => {
                                        contract.direction = Some(fol_abi::AbiDirection::Out);
                                    }
                                    _ => {
                                        contract.direction = Some(fol_abi::AbiDirection::InOut);
                                    }
                                }
                            }
                        }
                        "upcast" => {
                            spec.upcast =
                                Some(self.resolve_string_list_node(method, &prop.value, key)?);
                        }
                        "upcast_from" => {
                            spec.upcast_from =
                                Some(self.resolve_string_list_node(method, &prop.value, key)?);
                        }
                        other => {
                            return Err(self.invalid_config(
                                method,
                                format!(
                                    "unknown routine key '{other}' on routine '{}'",
                                    entry.name
                                ),
                            ));
                        }
                    }
                }
                if let Some((domain, role, nullable)) = shorthand_routines.remove(&entry.name) {
                    if let Some(explicit_handle) = &spec.handle {
                        if explicit_handle != &domain {
                            return Err(self.invalid_config(
                                method,
                                format!(
                                    "routine '{}' specifies handle '{explicit_handle}' which conflicts with handle shorthand '{domain}'",
                                    entry.name
                                ),
                            ));
                        }
                    } else {
                        spec.handle = Some(domain);
                    }
                    if let Some(explicit_role) = &spec.handle_role {
                        if explicit_role != role {
                            return Err(self.invalid_config(
                                method,
                                format!(
                                    "routine '{}' specifies handle_role '{explicit_role}' which conflicts with handle shorthand '{role}'",
                                    entry.name
                                ),
                            ));
                        }
                    } else {
                        spec.handle_role = Some(role.to_string());
                    }
                    if nullable {
                        spec.nullable_result = true;
                    }
                }
                builder
                    .add_routine(entry.name.clone(), spec)
                    .map_err(map_ann_err)?;
            }
        }

        for (routine_name, (domain, role, nullable)) in shorthand_routines {
            let spec = fol_abi::RoutineSpec {
                handle: Some(domain),
                handle_role: Some(role.to_string()),
                nullable_result: nullable,
                ..fol_abi::RoutineSpec::default()
            };
            builder
                .add_routine(routine_name, spec)
                .map_err(map_ann_err)?;
        }

        let overlay = builder.build().map_err(map_ann_err)?;
        Ok(Some(overlay))
    }

    fn record_dependency_export(
        &mut self,
        method: &str,
        export: BuildRuntimeDependencyExport,
    ) -> Result<(), BuildEvaluationError> {
        if self
            .output
            .dependency_exports
            .iter()
            .any(|existing| existing.kind == export.kind && existing.name == export.name)
        {
            let kind = match export.kind {
                BuildRuntimeDependencyExportKind::Module => "module",
                BuildRuntimeDependencyExportKind::Artifact => "artifact",
                BuildRuntimeDependencyExportKind::Step => "step",
                BuildRuntimeDependencyExportKind::File => "file",
                BuildRuntimeDependencyExportKind::Dir => "dir",
                BuildRuntimeDependencyExportKind::Path => "path",
                BuildRuntimeDependencyExportKind::GeneratedOutput => "output",
                BuildRuntimeDependencyExportKind::CImport => "c_import",
            };
            return Err(self.invalid_config(
                method,
                format!("duplicate exported {kind} name '{}'", export.name),
            ));
        }
        self.output.dependency_exports.push(export);
        Ok(())
    }

    fn parse_c_import_request(
        &mut self,
        method: &str,
        fields: &[fol_parser::ast::RecordInitField],
        allow_name_field: bool,
    ) -> Result<BuildCImportRequest, BuildEvaluationError> {
        if allow_name_field {
            let filtered: Vec<fol_parser::ast::RecordInitField> = fields
                .iter()
                .filter(|field| field.name != "name")
                .cloned()
                .collect();
            self.reject_unknown_config_fields("add_c_import", &filtered)?;
        } else {
            self.reject_unknown_config_fields(method, fields)?;
        }
        let alias = self.resolve_c_import_alias(method, fields)?;
        let header = self.resolve_local_c_import_file(method, fields, "header")?;
        let extra_headers = self.resolve_c_import_extra_headers(method, fields)?;
        let provider = self.resolve_c_import_provider_file(method, fields)?;
        let overlay = self.resolve_c_import_overlay(method, fields)?;
        let provider_kind = match fields.iter().find(|field| field.name == "provider_kind") {
            Some(provider_kind_field) => {
                let raw = self
                    .resolve_string(&provider_kind_field.value)
                    .ok_or_else(|| {
                        self.invalid_config(method, "'provider_kind' must be a string")
                    })?;
                crate::graph::BuildCImportProviderKind::parse(&raw).ok_or_else(|| {
                    self.invalid_config(
                        method,
                        format!(
                            "'provider_kind' must be one of {}, got '{raw}'",
                            crate::graph::BuildCImportProviderKind::ACCEPTED.join(", ")
                        ),
                    )
                })?
            }
            None if crate::graph::pkg_config_library_reference(&provider.relative_path)
                .is_some() =>
            {
                crate::graph::BuildCImportProviderKind::Shared
            }
            None => {
                return Err(
                    self.invalid_config(method, "missing required string field 'provider_kind'")
                )
            }
        };
        let target = self.resolve_field_string(fields, "target");
        if target.is_none() && fields.iter().any(|field| field.name == "target") {
            return Err(self.invalid_config(
                method,
                "'target' must be a string or a target option handle",
            ));
        }
        let dialect = self.resolve_optional_c_import_string(method, fields, "dialect")?;
        let compiler = self.resolve_optional_c_import_string(method, fields, "compiler")?;
        let sysroot = self.resolve_optional_c_import_string(method, fields, "sysroot")?;
        let include_roots = self.resolve_c_import_strings(method, fields, "include_roots")?;
        let system_include_roots =
            self.resolve_c_import_strings(method, fields, "system_include_roots")?;
        let library_paths = self.resolve_c_import_strings(method, fields, "library_paths")?;
        let provider_dependencies =
            self.resolve_c_import_strings(method, fields, "provider_dependencies")?;
        let defines = self.resolve_c_import_strings(method, fields, "defines")?;
        let system_headers =
            match self.resolve_optional_c_import_string(method, fields, "system_headers")? {
                Some(value) => Some(value),
                None if crate::graph::pkg_config_header_reference(&header.relative_path)
                    .is_some()
                    || extra_headers.iter().any(|extra| {
                        crate::graph::pkg_config_header_reference(extra).is_some()
                    }) =>
                {
                    Some("host".to_string())
                }
                None => None,
            };
        Ok(BuildCImportRequest {
            alias,
            header,
            extra_headers,
            provider,
            provider_kind,
            overlay,
            target,
            dialect,
            compiler,
            sysroot,
            include_roots,
            system_include_roots,
            defines,
            system_headers,
            library_paths,
            provider_dependencies,
        })
    }

    pub(super) fn eval_handle_method(
        &mut self,
        receiver: ExecValue,
        method: &str,
        args: &[AstNode],
    ) -> Result<Option<ExecValue>, BuildEvaluationError> {
        match &receiver {
            ExecValue::Build if method == "meta" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.unsupported(method));
                };
                self.resolve_field_string(fields, "name").ok_or_else(|| {
                    self.invalid_config(method, "build.meta requires string field 'name'")
                })?;
                self.resolve_field_string(fields, "version")
                    .ok_or_else(|| {
                        self.invalid_config(method, "build.meta requires string field 'version'")
                    })?;
                Ok(Some(receiver))
            }
            ExecValue::Build if method == "add_dep" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.unsupported(method));
                };
                self.reject_unknown_config_fields(method, fields)?;
                let alias = self.resolve_field_string(fields, "alias").ok_or_else(|| {
                    self.invalid_config(method, "build.add_dep requires string field 'alias'")
                })?;
                if !super::core::is_valid_identifier(&alias) {
                    return Err(self.invalid_config(
                        method,
                        format!("dependency alias '{}' must match [a-z][a-z0-9_-]*", alias),
                    ));
                }
                let source = self.resolve_field_string(fields, "source").ok_or_else(|| {
                    self.invalid_config(method, "build.add_dep requires string field 'source'")
                })?;
                if !matches!(source.as_str(), "loc" | "pkg" | "git" | "internal") {
                    return Err(self.invalid_config(
                        method,
                        format!(
                            "dependency source must be one of: loc, pkg, git, internal (got '{}')",
                            source
                        ),
                    ));
                }
                let package = self.resolve_field_string(fields, "target").ok_or_else(|| {
                    self.invalid_config(method, "build.add_dep requires string field 'target'")
                })?;
                if package.trim().is_empty() {
                    return Err(
                        self.invalid_config(method, "dependency 'target' must not be empty")
                    );
                }
                if source == "internal" && package != "standard" {
                    return Err(self.invalid_config(
                        method,
                        format!(
                            "dependency source 'internal' currently requires target = 'standard' (got '{}')",
                            package
                        ),
                    ));
                }
                let git_version = match self.resolve_field_string(fields, "version") {
                    Some(version) => {
                        if source != "git" {
                            return Err(self.invalid_config(
                                method,
                                "dependency field 'version' is only valid for git dependencies",
                            ));
                        }
                        Some(
                            crate::GitDependencyVersionSelector::parse(version.as_str()).ok_or_else(
                                || {
                                    self.invalid_config(
                                        method,
                                        format!(
                                            "dependency 'version' must be one of: branch:<name>, tag:<name>, commit:<sha>, semver:<constraint> (got '{}')",
                                            version
                                        ),
                                    )
                                },
                            )?,
                        )
                    }
                    None => None,
                };
                let git_hash = match self.resolve_field_string(fields, "hash") {
                    Some(hash) => {
                        if source != "git" {
                            return Err(self.invalid_config(
                                method,
                                "dependency field 'hash' is only valid for git dependencies",
                            ));
                        }
                        if hash.trim().is_empty() {
                            return Err(
                                self.invalid_config(method, "dependency 'hash' must not be empty")
                            );
                        }
                        Some(hash)
                    }
                    None => None,
                };
                let evaluation_mode = match self.resolve_field_string(fields, "mode") {
                    Some(mode) => crate::DependencyBuildEvaluationMode::parse(mode.as_str())
                        .ok_or_else(|| {
                            self.invalid_config(
                                method,
                                format!(
                                    "dependency mode must be one of: eager, lazy, on-demand (got '{}')",
                                    mode
                                ),
                            )
                        })?,
                    None => crate::DependencyBuildEvaluationMode::Eager,
                };
                let args = self.resolve_dependency_args(fields)?.unwrap_or_default();
                let mut follows = std::collections::BTreeMap::new();
                if let Some(follows_field) = fields.iter().find(|field| field.name == "follows") {
                    for entry in
                        self.resolve_record_entries(method, &follows_field.value, "follows")?
                    {
                        if !super::core::is_valid_identifier(&entry.name) {
                            return Err(self.invalid_config(
                                method,
                                format!(
                                    "dependency follows key '{}' must match [a-z][a-z0-9_-]*",
                                    entry.name
                                ),
                            ));
                        }
                        let target_alias = self.resolve_string(&entry.value).ok_or_else(|| {
                            self.invalid_config(
                                method,
                                format!(
                                    "dependency follows '{}' value must be a string",
                                    entry.name
                                ),
                            )
                        })?;
                        if !super::core::is_valid_identifier(&target_alias) {
                            return Err(self.invalid_config(
                                method,
                                format!(
                                    "dependency follows target '{}' must match [a-z][a-z0-9_-]*",
                                    target_alias
                                ),
                            ));
                        }
                        follows.insert(entry.name.clone(), target_alias);
                    }
                }
                self.output.operations.push(BuildEvaluationOperation {
                    origin: self.current_origin.clone(),
                    kind: BuildEvaluationOperationKind::Dependency(DependencyRequest {
                        alias: alias.clone(),
                        source_kind: match source.as_str() {
                            "loc" => crate::api::DependencySourceKind::Local,
                            "pkg" => crate::api::DependencySourceKind::PackageStore,
                            "git" => crate::api::DependencySourceKind::Git,
                            "internal" => crate::api::DependencySourceKind::Internal,
                            _ => unreachable!("validated dependency source"),
                        },
                        package,
                        args,
                        evaluation_mode: Some(evaluation_mode),
                        git_version,
                        git_hash,
                        follows,
                        surface: None,
                    }),
                });
                Ok(Some(ExecValue::Dependency { alias }))
            }
            ExecValue::Build if method == "override_dep" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.unsupported(method));
                };
                self.reject_unknown_config_fields(method, fields)?;
                let match_target = self
                    .resolve_field_string(fields, "match_target")
                    .ok_or_else(|| {
                        self.invalid_config(
                            method,
                            "build.override_dep requires string field 'match_target'",
                        )
                    })?;
                if match_target.trim().is_empty() {
                    return Err(self.invalid_config(
                        method,
                        "build.override_dep 'match_target' must not be empty",
                    ));
                }
                let source = self.resolve_field_string(fields, "source").ok_or_else(|| {
                    self.invalid_config(method, "build.override_dep requires string field 'source'")
                })?;
                if !matches!(source.as_str(), "loc" | "pkg" | "git" | "internal") {
                    return Err(self.invalid_config(
                        method,
                        format!(
                            "override_dep source must be one of: loc, pkg, git, internal (got '{}')",
                            source
                        ),
                    ));
                }
                let target = self.resolve_field_string(fields, "target").ok_or_else(|| {
                    self.invalid_config(method, "build.override_dep requires string field 'target'")
                })?;
                if target.trim().is_empty() {
                    return Err(
                        self.invalid_config(method, "override_dep 'target' must not be empty")
                    );
                }
                if source == "internal" && target != "standard" {
                    return Err(self.invalid_config(
                        method,
                        format!(
                            "override_dep source 'internal' requires target = 'standard' (got '{}')",
                            target
                        ),
                    ));
                }
                let git_version = match self.resolve_field_string(fields, "version") {
                    Some(version) => {
                        if source != "git" {
                            return Err(self.invalid_config(
                                method,
                                "override_dep field 'version' is only valid for git sources",
                            ));
                        }
                        Some(
                            crate::GitDependencyVersionSelector::parse(version.as_str()).ok_or_else(
                                || {
                                    self.invalid_config(
                                        method,
                                        format!(
                                            "override_dep 'version' must be one of: branch:<name>, tag:<name>, commit:<sha>, semver:<constraint> (got '{}')",
                                            version
                                        ),
                                    )
                                },
                            )?,
                        )
                    }
                    None => None,
                };
                let git_hash = match self.resolve_field_string(fields, "hash") {
                    Some(hash) => {
                        if source != "git" {
                            return Err(self.invalid_config(
                                method,
                                "override_dep field 'hash' is only valid for git sources",
                            ));
                        }
                        if hash.trim().is_empty() {
                            return Err(self
                                .invalid_config(method, "override_dep 'hash' must not be empty"));
                        }
                        Some(hash)
                    }
                    None => None,
                };
                self.output.operations.push(BuildEvaluationOperation {
                    origin: self.current_origin.clone(),
                    kind: BuildEvaluationOperationKind::DependencyOverride(
                        DependencyOverrideRequest {
                            match_target,
                            source_kind: match source.as_str() {
                                "loc" => crate::api::DependencySourceKind::Local,
                                "pkg" => crate::api::DependencySourceKind::PackageStore,
                                "git" => crate::api::DependencySourceKind::Git,
                                "internal" => crate::api::DependencySourceKind::Internal,
                                _ => unreachable!("validated override source"),
                            },
                            target,
                            git_version,
                            git_hash,
                        },
                    ),
                });
                Ok(Some(receiver))
            }
            ExecValue::Build
                if matches!(
                    method,
                    "export_module"
                        | "export_artifact"
                        | "export_step"
                        | "export_file"
                        | "export_dir"
                        | "export_path"
                        | "export_output"
                ) =>
            {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.unsupported(method));
                };
                let export_name = self.resolve_field_string(fields, "name").ok_or_else(|| {
                    self.invalid_config(method, "export requires string field 'name'")
                })?;
                self.validate_export_name(method, &export_name)?;
                let export = match method {
                    "export_module" => {
                        let target_name = match fields.iter().find(|field| field.name == "module") {
                            Some(field) => match &field.value {
                                AstNode::Identifier { name, .. } => {
                                    match self.scope.get(name.as_str()) {
                                        Some(ExecValue::Module { name }) => name.clone(),
                                        _ => return Err(self.invalid_config(
                                            method,
                                            "build.export_module requires handle field 'module'",
                                        )),
                                    }
                                }
                                _ => {
                                    return Err(self.invalid_config(
                                        method,
                                        "build.export_module requires handle field 'module'",
                                    ))
                                }
                            },
                            None => {
                                return Err(self.invalid_config(
                                    method,
                                    "build.export_module requires handle field 'module'",
                                ))
                            }
                        };
                        BuildRuntimeDependencyExport {
                            name: export_name,
                            target_name,
                            kind: BuildRuntimeDependencyExportKind::Module,
                            artifact: None,
                        }
                    }
                    "export_artifact" => {
                        let target = match fields.iter().find(|field| field.name == "artifact") {
                            Some(field) => match &field.value {
                                AstNode::Identifier { name, .. } => match self
                                    .scope
                                    .get(name.as_str())
                                {
                                    Some(ExecValue::Artifact(artifact)) => artifact.reference(),
                                    _ => return Err(self.invalid_config(
                                        method,
                                        "build.export_artifact requires handle field 'artifact'",
                                    )),
                                },
                                _ => {
                                    return Err(self.invalid_config(
                                        method,
                                        "build.export_artifact requires handle field 'artifact'",
                                    ))
                                }
                            },
                            None => {
                                return Err(self.invalid_config(
                                    method,
                                    "build.export_artifact requires handle field 'artifact'",
                                ))
                            }
                        };
                        BuildRuntimeDependencyExport {
                            name: export_name,
                            target_name: target.name,
                            kind: BuildRuntimeDependencyExportKind::Artifact,
                            artifact: target.kind,
                        }
                    }
                    "export_step" => {
                        let target_name =
                            match fields.iter().find(|field| field.name == "step") {
                                Some(field) => match &field.value {
                                    AstNode::Identifier { name, .. } => {
                                        match self.scope.get(name.as_str()) {
                                            Some(ExecValue::Step { name })
                                            | Some(ExecValue::Run { name })
                                            | Some(ExecValue::Install { name }) => name.clone(),
                                            _ => return Err(self.invalid_config(
                                                method,
                                                "build.export_step requires handle field 'step'",
                                            )),
                                        }
                                    }
                                    _ => {
                                        return Err(self.invalid_config(
                                            method,
                                            "build.export_step requires handle field 'step'",
                                        ))
                                    }
                                },
                                None => {
                                    return Err(self.invalid_config(
                                        method,
                                        "build.export_step requires handle field 'step'",
                                    ))
                                }
                            };
                        BuildRuntimeDependencyExport {
                            name: export_name,
                            target_name,
                            kind: BuildRuntimeDependencyExportKind::Step,
                            artifact: None,
                        }
                    }
                    "export_file" => {
                        let target_name = match fields.iter().find(|field| field.name == "file") {
                            Some(field) => match &field.value {
                                AstNode::Identifier { name, .. } => {
                                    match self.scope.get(name.as_str()) {
                                        Some(ExecValue::SourceFile { path, .. }) => path.clone(),
                                        _ => {
                                            return Err(self.invalid_config(
                                                method,
                                                "build.export_file requires handle field 'file'",
                                            ))
                                        }
                                    }
                                }
                                _ => {
                                    return Err(self.invalid_config(
                                        method,
                                        "build.export_file requires handle field 'file'",
                                    ))
                                }
                            },
                            None => {
                                return Err(self.invalid_config(
                                    method,
                                    "build.export_file requires handle field 'file'",
                                ))
                            }
                        };
                        BuildRuntimeDependencyExport {
                            name: export_name,
                            target_name,
                            kind: BuildRuntimeDependencyExportKind::File,
                            artifact: None,
                        }
                    }
                    "export_dir" => {
                        let target_name = match fields.iter().find(|field| field.name == "dir") {
                            Some(field) => match &field.value {
                                AstNode::Identifier { name, .. } => {
                                    match self.scope.get(name.as_str()) {
                                        Some(ExecValue::SourceDir { path, .. }) => path.clone(),
                                        Some(ExecValue::GeneratedFile {
                                            path,
                                            kind: BuildRuntimeGeneratedFileKind::GeneratedDir,
                                            ..
                                        }) => path.clone(),
                                        _ => {
                                            return Err(self.invalid_config(
                                                method,
                                                "build.export_dir requires handle field 'dir'",
                                            ))
                                        }
                                    }
                                }
                                _ => {
                                    return Err(self.invalid_config(
                                        method,
                                        "build.export_dir requires handle field 'dir'",
                                    ))
                                }
                            },
                            None => {
                                return Err(self.invalid_config(
                                    method,
                                    "build.export_dir requires handle field 'dir'",
                                ))
                            }
                        };
                        BuildRuntimeDependencyExport {
                            name: export_name,
                            target_name,
                            kind: BuildRuntimeDependencyExportKind::Dir,
                            artifact: None,
                        }
                    }
                    "export_path" => {
                        let target_name = match fields.iter().find(|field| field.name == "path") {
                            Some(field) => match &field.value {
                                AstNode::Identifier { name, .. } => {
                                    match self.scope.get(name.as_str()) {
                                        Some(ExecValue::GeneratedFile { name, .. }) => name.clone(),
                                        _ => {
                                            return Err(self.invalid_config(
                                                method,
                                                "build.export_path requires handle field 'path'",
                                            ))
                                        }
                                    }
                                }
                                _ => {
                                    return Err(self.invalid_config(
                                        method,
                                        "build.export_path requires handle field 'path'",
                                    ))
                                }
                            },
                            None => {
                                return Err(self.invalid_config(
                                    method,
                                    "build.export_path requires handle field 'path'",
                                ))
                            }
                        };
                        BuildRuntimeDependencyExport {
                            name: export_name,
                            target_name,
                            kind: BuildRuntimeDependencyExportKind::Path,
                            artifact: None,
                        }
                    }
                    "export_output" => {
                        let target_name = match fields.iter().find(|field| field.name == "output") {
                            Some(field) => match &field.value {
                                AstNode::Identifier { name, .. } => {
                                    match self.scope.get(name.as_str()) {
                                        Some(ExecValue::GeneratedFile { name, .. }) => name.clone(),
                                        _ => return Err(self.invalid_config(
                                            method,
                                            "build.export_output requires handle field 'output'",
                                        )),
                                    }
                                }
                                _ => {
                                    return Err(self.invalid_config(
                                        method,
                                        "build.export_output requires handle field 'output'",
                                    ))
                                }
                            },
                            None => {
                                return Err(self.invalid_config(
                                    method,
                                    "build.export_output requires handle field 'output'",
                                ))
                            }
                        };
                        BuildRuntimeDependencyExport {
                            name: export_name,
                            target_name,
                            kind: BuildRuntimeDependencyExportKind::GeneratedOutput,
                            artifact: None,
                        }
                    }
                    _ => return Err(self.unsupported(method)),
                };
                self.record_dependency_export(method, export)?;
                Ok(Some(receiver))
            }
            ExecValue::Build if method == "export_c_import" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.invalid_config(method, "expected one config record"));
                };
                let request = self.parse_c_import_request(method, fields, true)?;
                let export_name = self
                    .resolve_field_string(fields, "name")
                    .unwrap_or_else(|| request.alias.clone());
                self.validate_export_name(method, &export_name)?;
                self.record_dependency_export(
                    method,
                    BuildRuntimeDependencyExport {
                        name: export_name.clone(),
                        target_name: request.alias.clone(),
                        kind: BuildRuntimeDependencyExportKind::CImport,
                        artifact: None,
                    },
                )?;
                let declaration = crate::graph::BuildCImportDeclaration {
                    alias: request.alias,
                    header: request.header.relative_path,
                    extra_headers: request.extra_headers,
                    provider: request.provider.relative_path,
                    provider_kind: Some(request.provider_kind),
                    overlay: request.overlay,
                    target: request.target,
                    dialect: request.dialect,
                    compiler: request.compiler,
                    sysroot: request.sysroot,
                    include_roots: request.include_roots,
                    system_include_roots: request.system_include_roots,
                    system_headers: request.system_headers,
                    library_paths: request.library_paths,
                    provider_dependencies: request.provider_dependencies,
                    defines: request.defines,
                    source_package_root: None,
                };
                self.output
                    .exported_c_imports
                    .push(crate::runtime::BuildRuntimeExportedCImport {
                        name: export_name,
                        declaration,
                    });
                Ok(Some(receiver))
            }
            ExecValue::Build if method == "graph" => {
                let [] = args else {
                    return Err(self.unsupported(method));
                };
                Ok(Some(ExecValue::Graph))
            }
            ExecValue::Build => Err(self.unsupported(method)),
            ExecValue::Dependency { alias }
                if matches!(
                    method,
                    "module"
                        | "artifact"
                        | "step"
                        | "file"
                        | "dir"
                        | "path"
                        | "generated"
                        | "c_import"
                ) =>
            {
                let alias = alias.clone();
                let [name_arg] = args else {
                    return Err(self.unsupported(method));
                };
                let query_name = self
                    .resolve_string(name_arg)
                    .ok_or_else(|| self.unsupported(method))?;
                let kind = match method {
                    "module" => BuildRuntimeDependencyQueryKind::Module,
                    "artifact" => BuildRuntimeDependencyQueryKind::Artifact,
                    "step" => BuildRuntimeDependencyQueryKind::Step,
                    "file" => BuildRuntimeDependencyQueryKind::File,
                    "dir" => BuildRuntimeDependencyQueryKind::Dir,
                    "path" => BuildRuntimeDependencyQueryKind::Path,
                    "generated" => BuildRuntimeDependencyQueryKind::GeneratedOutput,
                    "c_import" => BuildRuntimeDependencyQueryKind::CImport,
                    _ => return Err(self.unsupported(method)),
                };
                self.output
                    .dependency_queries
                    .push(BuildRuntimeDependencyQuery {
                        dependency_alias: alias.clone(),
                        query_name: query_name.clone(),
                        kind,
                    });
                let result = match method {
                    "module" => ExecValue::DependencyModule { alias, query_name },
                    "artifact" => ExecValue::DependencyArtifact { alias, query_name },
                    "step" => ExecValue::DependencyStep { alias, query_name },
                    "c_import" => ExecValue::DependencyCImport { alias, query_name },
                    "file" => ExecValue::SourceFile {
                        path: format!("$dep/{alias}/{query_name}"),
                        provenance: PathHandleProvenance::DependencyFile,
                    },
                    "dir" => ExecValue::SourceDir {
                        path: format!("$dep/{alias}/{query_name}"),
                        provenance: PathHandleProvenance::DependencyDir,
                    },
                    "path" => ExecValue::GeneratedFile {
                        name: format!("dep::{alias}::path::{query_name}"),
                        path: format!("$dep/{alias}/{query_name}"),
                        kind: BuildRuntimeGeneratedFileKind::ToolOutput,
                        provenance: PathHandleProvenance::DependencyPath,
                    },
                    "generated" => ExecValue::GeneratedFile {
                        name: format!("dep::{alias}::generated::{query_name}"),
                        path: format!("$dep/{alias}/{query_name}"),
                        kind: BuildRuntimeGeneratedFileKind::ToolOutput,
                        provenance: PathHandleProvenance::DependencyGenerated,
                    },
                    _ => return Err(self.unsupported(method)),
                };
                Ok(Some(result))
            }

            ExecValue::PkgConfig { package } if method == "header" => {
                let rel = match args {
                    [arg] => self.resolve_string(arg).ok_or_else(|| {
                        self.invalid_config(
                            "pkg_config.header",
                            "requires one string header path argument",
                        )
                    })?,
                    _ => {
                        return Err(self.invalid_config(
                            "pkg_config.header",
                            "requires one string header path argument",
                        ))
                    }
                };
                if rel.trim().is_empty()
                    || rel.starts_with('/')
                    || rel.starts_with('\\')
                    || rel.split(['/', '\\']).any(|segment| segment == "..")
                {
                    return Err(self.invalid_config(
                        "pkg_config.header",
                        format!("requires a relative header path, got '{rel}'"),
                    ));
                }
                Ok(Some(ExecValue::SourceFile {
                    path: format!("$pkg_config/{package}/header/{rel}"),
                    provenance: PathHandleProvenance::PkgConfigHeader,
                }))
            }

            ExecValue::PkgConfig { package } if method == "library" => {
                let path = match args {
                    [] => format!("$pkg_config/{package}/lib"),
                    [arg] => {
                        let name = self.resolve_string(arg).ok_or_else(|| {
                            self.invalid_config(
                                "pkg_config.library",
                                "takes zero arguments or one string library name",
                            )
                        })?;
                        if name.trim().is_empty()
                            || name.starts_with('-')
                            || name == "."
                            || name == ".."
                            || name.contains('/')
                            || name.contains('\\')
                            || name.chars().any(char::is_whitespace)
                        {
                            return Err(self.invalid_config(
                                "pkg_config.library",
                                format!("requires a valid library name, got '{name}'"),
                            ));
                        }
                        format!("$pkg_config/{package}/lib/{name}")
                    }
                    _ => {
                        return Err(self.invalid_config(
                            "pkg_config.library",
                            "takes zero arguments or one string library name",
                        ))
                    }
                };
                Ok(Some(ExecValue::SourceFile {
                    path,
                    provenance: PathHandleProvenance::PkgConfigLibrary,
                }))
            }

            ExecValue::Step { name } | ExecValue::Run { name } | ExecValue::Install { name }
                if method == "depend_on" =>
            {
                let step_name = name.clone();
                let receiver_clone = receiver.clone();
                let depends_on = args
                    .iter()
                    .filter_map(|a| self.resolve_step_ref(a))
                    .collect::<Vec<_>>();
                if depends_on.is_empty() || depends_on.len() != args.len() {
                    return Err(self.unsupported(method));
                }
                self.append_step_dependencies(&step_name, &depends_on)?;
                Ok(Some(receiver_clone))
            }

            // Artifact handle methods
            ExecValue::Artifact(artifact) if method == "link" => {
                let artifact_name = artifact.reference();
                let [arg] = args else {
                    return Err(self.unsupported(method));
                };
                match arg {
                    AstNode::Identifier { name, .. } => match self.scope.get(name.as_str()) {
                        Some(ExecValue::Artifact(a)) => {
                            self.output.operations.push(BuildEvaluationOperation {
                                origin: self.current_origin.clone(),
                                kind: BuildEvaluationOperationKind::ArtifactLink {
                                    artifact: artifact_name,
                                    linked: a.reference(),
                                },
                            });
                        }
                        Some(ExecValue::SystemLibrary { request }) => {
                            self.output.operations.push(BuildEvaluationOperation {
                                origin: self.current_origin.clone(),
                                kind: BuildEvaluationOperationKind::ArtifactLinkSystemLibrary {
                                    artifact: artifact_name,
                                    request: request.clone(),
                                },
                            });
                        }
                        _ => return Err(self.unsupported(method)),
                    },
                    _ => return Err(self.unsupported(method)),
                };
                Ok(Some(receiver))
            }

            ExecValue::Artifact(artifact) if method == "import" => {
                let artifact_name = artifact.reference();
                let [arg] = args else {
                    return Err(self.unsupported(method));
                };
                let module_name = match arg {
                    AstNode::Identifier { name, .. } => match self.scope.get(name.as_str()) {
                        Some(ExecValue::Module { name }) => name.clone(),
                        Some(ExecValue::DependencyModule { alias, query_name }) => {
                            format!("dep::{alias}::module::{query_name}")
                        }
                        _ => return Err(self.unsupported(method)),
                    },
                    _ => return Err(self.unsupported(method)),
                };
                self.output.operations.push(BuildEvaluationOperation {
                    origin: self.current_origin.clone(),
                    kind: BuildEvaluationOperationKind::ArtifactImport {
                        artifact: artifact_name,
                        module_name,
                    },
                });
                Ok(Some(receiver))
            }

            ExecValue::Artifact(artifact) if method == "add_asm" => {
                let artifact_name = artifact.reference();
                let [arg] = args else {
                    return Err(self.invalid_config(
                        method,
                        "artifact.add_asm expects a single .asm path string",
                    ));
                };
                let relative_path = self.resolve_string(arg).ok_or_else(|| {
                    self.invalid_config(method, "artifact.add_asm expects a string path")
                })?;
                if relative_path.split(['/', '\\']).any(|part| part == "..") {
                    return Err(self.invalid_config(
                        method,
                        format!("artifact.add_asm path '{relative_path}' escapes the package root"),
                    ));
                }
                let normalized = crate::action_graph::canonical_relative_path(&relative_path)
                    .map_err(|reason| {
                        self.invalid_config(
                            method,
                            format!("invalid artifact.add_asm path '{relative_path}': {reason}"),
                        )
                    })?;
                let package_root = std::path::Path::new(&self.package_root_str);
                if let Ok(canonical_root) = package_root.canonicalize() {
                    let candidate = package_root.join(&normalized);
                    if let Ok(meta) = std::fs::symlink_metadata(&candidate) {
                        let resolved = candidate.canonicalize().map_err(|_| {
                            self.invalid_config(
                                method,
                                format!(
                                    "artifact.add_asm path '{relative_path}' is a broken symlink"
                                ),
                            )
                        })?;
                        if !resolved.starts_with(&canonical_root)
                            || (meta.file_type().is_symlink() && !resolved.is_file())
                        {
                            return Err(self.invalid_config(
                                method,
                                format!(
                                    "artifact.add_asm path '{relative_path}' escapes the package root"
                                ),
                            ));
                        }
                    } else if let Some(parent) = candidate.parent() {
                        let mut existing = parent.to_path_buf();
                        while !existing.exists() {
                            if std::fs::symlink_metadata(&existing).is_ok() {
                                return Err(self.invalid_config(
                                    method,
                                    format!(
                                        "artifact.add_asm path '{relative_path}' crosses a broken symlink"
                                    ),
                                ));
                            }
                            match existing.parent() {
                                Some(next) => existing = next.to_path_buf(),
                                None => break,
                            }
                        }
                        if let Ok(resolved_parent) = existing.canonicalize() {
                            if !resolved_parent.starts_with(&canonical_root) {
                                return Err(self.invalid_config(
                                    method,
                                    format!(
                                        "artifact.add_asm path '{relative_path}' escapes the package root"
                                    ),
                                ));
                            }
                        }
                    }
                }
                self.output.operations.push(BuildEvaluationOperation {
                    origin: self.current_origin.clone(),
                    kind: BuildEvaluationOperationKind::ArtifactAddAsm {
                        artifact: artifact_name,
                        relative_path: normalized,
                    },
                });
                Ok(Some(receiver))
            }

            ExecValue::Artifact(artifact) if method == "add_generated" => {
                let artifact_name = artifact.reference();
                let [arg] = args else {
                    return Err(self.unsupported(method));
                };
                let resolved = self.resolve_path_handle(arg).ok_or_else(|| {
                    self.invalid_config(
                        method,
                        "artifact.add_generated requires a local generated-output handle",
                    )
                })?;
                let generated_name = match (
                    resolved.descriptor.class,
                    resolved.descriptor.provenance,
                    resolved.generated_name,
                ) {
                    (PathHandleClass::File, PathHandleProvenance::Generated, Some(name)) => name,
                    (PathHandleClass::File, PathHandleProvenance::Source, _) => {
                        return Err(self.invalid_config(
                            method,
                            "artifact.add_generated requires a local generated-output handle, not a source-file handle",
                        ))
                    }
                    (PathHandleClass::Dir, PathHandleProvenance::Source, _) => {
                        return Err(self.invalid_config(
                            method,
                            "artifact.add_generated requires a local generated-output handle, not a source-dir handle",
                        ))
                    }
                    (
                        PathHandleClass::File,
                        PathHandleProvenance::DependencyGenerated
                            | PathHandleProvenance::DependencyPath,
                        _,
                    ) => {
                        return Err(self.invalid_config(
                            method,
                            "artifact.add_generated requires a local generated-output handle, not a dependency path handle",
                        ))
                    }
                    _ => {
                        return Err(self.invalid_config(
                            method,
                            "artifact.add_generated requires a local generated-output handle",
                        ))
                    }
                };
                self.output.operations.push(BuildEvaluationOperation {
                    origin: self.current_origin.clone(),
                    kind: BuildEvaluationOperationKind::ArtifactAddGenerated {
                        artifact: artifact_name,
                        generated_name,
                    },
                });
                Ok(Some(receiver))
            }

            ExecValue::Artifact(artifact) if method == "add_c_import" => {
                if let [single] = args {
                    if !matches!(single, AstNode::RecordInit { .. }) {
                        if let Some(ExecValue::DependencyCImport { alias, query_name }) =
                            self.eval_expr(single)?
                        {
                            self.output.artifact_dependency_c_imports.push(
                                crate::runtime::BuildRuntimeArtifactDependencyCImport {
                                    artifact: artifact.reference(),
                                    dependency_alias: alias,
                                    export_name: query_name,
                                    alias_override: None,
                                },
                            );
                            return Ok(Some(receiver));
                        }
                    }
                }
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.invalid_config(method, "expected one config record"));
                };
                let request = self.parse_c_import_request(method, fields, false)?;
                self.output.operations.push(BuildEvaluationOperation {
                    origin: self.current_origin.clone(),
                    kind: BuildEvaluationOperationKind::ArtifactAddCImport {
                        artifact: artifact.reference(),
                        request,
                    },
                });
                Ok(Some(receiver))
            }

            ExecValue::Artifact(artifact) if method == "use_c_import" => {
                let (dependency_alias, export_name, alias_override) = match args {
                    [dep_arg, name_arg] => {
                        let Some(ExecValue::Dependency { alias }) = self.eval_expr(dep_arg)? else {
                            return Err(self.invalid_config(
                                method,
                                "first argument must be a dependency handle from graph.dependency(...)",
                            ));
                        };
                        let name = self.resolve_string(name_arg).ok_or_else(|| {
                            self.invalid_config(
                                method,
                                "second argument must be an exported C-import name string",
                            )
                        })?;
                        self.output
                            .dependency_queries
                            .push(BuildRuntimeDependencyQuery {
                                dependency_alias: alias.clone(),
                                query_name: name.clone(),
                                kind: BuildRuntimeDependencyQueryKind::CImport,
                            });
                        (alias, name, None)
                    }
                    [AstNode::RecordInit { fields, .. }] => {
                        let dep_field = fields
                            .iter()
                            .find(|field| field.name == "dep")
                            .ok_or_else(|| {
                                self.invalid_config(
                                    method,
                                    "missing required dependency handle field 'dep'",
                                )
                            })?;
                        let Some(ExecValue::Dependency { alias }) =
                            self.eval_expr(&dep_field.value)?
                        else {
                            return Err(self.invalid_config(
                                method,
                                "field 'dep' must be a dependency handle from graph.dependency(...)",
                            ));
                        };
                        let name = self.resolve_field_string(fields, "name").ok_or_else(|| {
                            self.invalid_config(method, "missing required string field 'name'")
                        })?;
                        let alias_override = self.resolve_field_string(fields, "alias");
                        for field in fields {
                            if !matches!(field.name.as_str(), "dep" | "name" | "alias") {
                                return Err(self.invalid_config(
                                    method,
                                    format!("unknown field '{}' in use_c_import", field.name),
                                ));
                            }
                        }
                        self.output
                            .dependency_queries
                            .push(BuildRuntimeDependencyQuery {
                                dependency_alias: alias.clone(),
                                query_name: name.clone(),
                                kind: BuildRuntimeDependencyQueryKind::CImport,
                            });
                        (alias, name, alias_override)
                    }
                    [single] => {
                        let Some(ExecValue::DependencyCImport { alias, query_name }) =
                            self.eval_expr(single)?
                        else {
                            return Err(self.invalid_config(
                                method,
                                "expected (dep, name), dep.c_import(name), or { dep = ..., name = ... }",
                            ));
                        };
                        (alias, query_name, None)
                    }
                    _ => {
                        return Err(self.invalid_config(
                            method,
                            "expected (dep, name), dep.c_import(name), or { dep = ..., name = ... }",
                        ));
                    }
                };
                self.output.artifact_dependency_c_imports.push(
                    crate::runtime::BuildRuntimeArtifactDependencyCImport {
                        artifact: artifact.reference(),
                        dependency_alias,
                        export_name,
                        alias_override,
                    },
                );
                Ok(Some(receiver))
            }

            ExecValue::Artifact(artifact) if method == "set_abi_version" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.invalid_config(method, "expected one config record"));
                };
                self.reject_unknown_config_fields(method, fields)?;
                let major = self.resolve_field_u32(method, fields, "major")?;
                let minor = self.resolve_field_u32(method, fields, "minor")?;
                self.output.operations.push(BuildEvaluationOperation {
                    origin: self.current_origin.clone(),
                    kind: BuildEvaluationOperationKind::ArtifactSetAbiVersion {
                        artifact: artifact.reference(),
                        major,
                        minor,
                    },
                });
                Ok(Some(receiver))
            }

            ExecValue::Artifact(artifact) if method == "add_abi_export" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.invalid_config(method, "expected one config record"));
                };
                self.reject_unknown_config_fields(method, fields)?;
                let routine = self
                    .resolve_field_string(fields, "routine")
                    .ok_or_else(|| self.invalid_config(method, "missing string field 'routine'"))?;
                let symbol = self
                    .resolve_field_string(fields, "symbol")
                    .ok_or_else(|| self.invalid_config(method, "missing string field 'symbol'"))?;
                let handle = self.resolve_field_string(fields, "handle");
                let handle_role = self.resolve_field_string(fields, "handle_role");
                let destroy = self.resolve_field_string(fields, "destroy");
                self.output.operations.push(BuildEvaluationOperation {
                    origin: self.current_origin.clone(),
                    kind: BuildEvaluationOperationKind::ArtifactAddAbiExport {
                        artifact: artifact.reference(),
                        routine,
                        symbol,
                        handle,
                        handle_role,
                        destroy,
                    },
                });
                Ok(Some(receiver))
            }

            ExecValue::Artifact { .. } => Err(self.unsupported(method)),

            // Run handle methods
            ExecValue::Run { name } if matches!(method, "add_arg" | "add_dir_arg") => {
                let run_name = name.clone();
                let [arg] = args else {
                    return Err(self.unsupported(method));
                };
                let value = self
                    .resolve_string(arg)
                    .ok_or_else(|| self.unsupported(method))?;
                self.output.operations.push(BuildEvaluationOperation {
                    origin: self.current_origin.clone(),
                    kind: BuildEvaluationOperationKind::RunAddArg {
                        run_name,
                        kind: BuildEvaluationRunArgKind::Literal,
                        value,
                    },
                });
                Ok(Some(receiver))
            }

            ExecValue::Run { name } if method == "add_file_arg" => {
                let run_name = name.clone();
                let [arg] = args else {
                    return Err(self.unsupported(method));
                };
                let resolved = self.resolve_path_handle(arg).ok_or_else(|| {
                    self.invalid_config(
                        method,
                        "run.add_file_arg requires a source-file handle or generated-output handle",
                    )
                })?;
                let (kind, value) = match (resolved.descriptor.class, resolved.generated_name) {
                    (PathHandleClass::File, Some(generated_name)) => {
                        (BuildEvaluationRunArgKind::GeneratedFile, generated_name)
                    }
                    (PathHandleClass::File, None) => (
                        BuildEvaluationRunArgKind::Path,
                        resolved.descriptor.relative_path.clone(),
                    ),
                    (PathHandleClass::Dir, _) => {
                        return Err(self.invalid_config(
                            method,
                            "run.add_file_arg requires a source-file handle or generated-output handle, not a source-dir handle",
                        ))
                    }
                };
                self.output.operations.push(BuildEvaluationOperation {
                    origin: self.current_origin.clone(),
                    kind: BuildEvaluationOperationKind::RunAddArg {
                        run_name,
                        kind,
                        value,
                    },
                });
                Ok(Some(receiver))
            }

            ExecValue::Run { name } if method == "capture_stdout" => {
                let run_name = name.clone();
                let output_name = format!("{run_name}-stdout");
                self.output.operations.push(BuildEvaluationOperation {
                    origin: self.current_origin.clone(),
                    kind: BuildEvaluationOperationKind::RunCapture {
                        run_name,
                        output_name: output_name.clone(),
                    },
                });
                Ok(Some(ExecValue::GeneratedFile {
                    name: output_name.clone(),
                    path: output_name,
                    kind: BuildRuntimeGeneratedFileKind::ToolOutput,
                    provenance: PathHandleProvenance::Generated,
                }))
            }

            ExecValue::Run { name } if method == "set_env" => {
                let run_name = name.clone();
                let (key, value) = match args {
                    [key_arg, val_arg] => {
                        let k = self
                            .resolve_string(key_arg)
                            .ok_or_else(|| self.unsupported(method))?;
                        let v = self
                            .resolve_string(val_arg)
                            .ok_or_else(|| self.unsupported(method))?;
                        (k, v)
                    }
                    _ => return Err(self.unsupported(method)),
                };
                self.output.operations.push(BuildEvaluationOperation {
                    origin: self.current_origin.clone(),
                    kind: BuildEvaluationOperationKind::RunSetEnv {
                        run_name,
                        key,
                        value,
                    },
                });
                Ok(Some(receiver))
            }

            ExecValue::Run { .. } => Err(self.unsupported(method)),

            // Step handle method: attach
            ExecValue::Step { name } if method == "attach" => {
                let step_name = name.clone();
                let [arg] = args else {
                    return Err(self.unsupported(method));
                };
                let generated_name = match arg {
                    AstNode::Identifier { name, .. } => match self.scope.get(name.as_str()) {
                        Some(ExecValue::GeneratedFile { name, .. }) => name.clone(),
                        _ => return Err(self.unsupported(method)),
                    },
                    _ => return Err(self.unsupported(method)),
                };
                self.output.operations.push(BuildEvaluationOperation {
                    origin: self.current_origin.clone(),
                    kind: BuildEvaluationOperationKind::StepAttach {
                        step_name,
                        generated_name,
                    },
                });
                Ok(Some(receiver))
            }

            ExecValue::Step { .. } | ExecValue::Install { .. } | ExecValue::Dependency { .. } => {
                Err(self.unsupported(method))
            }

            _ => Ok(None),
        }
    }
}
