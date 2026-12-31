//! The calls of a build program that say what an artifact offers to C.

use super::BuildBodyExecutor;
use crate::eval::BuildEvaluationError;
use fol_abi::{
    BufferMode, ConstantDeclaration, ExportHandle, ExportRequest, ExportStyle, HandleDeclaration,
    HandleRole, ModuleDeclaration, SurfaceDeclaration,
};
use fol_parser::ast::{AstNode, RecordInitField};

impl BuildBodyExecutor {
    /// The part of the C surface that one call declares.
    pub(super) fn resolve_c_surface_part(
        &self,
        method: &str,
        config: &AstNode,
    ) -> Result<SurfaceDeclaration, BuildEvaluationError> {
        let fields = match config {
            AstNode::RecordInit { fields, .. } => fields.as_slice(),
            _ => return Err(self.invalid_config(method, "expected one config record")),
        };
        self.reject_unknown_config_fields(method, fields)?;
        let mut part = SurfaceDeclaration::default();
        match method {
            "set_abi_version" => {
                let major = self.resolve_field_u32(method, fields, "major")?;
                let minor = self.resolve_field_u32(method, fields, "minor")?;
                part.version = Some((major, minor));
            }
            "add_abi_const" => part.constants.push(ConstantDeclaration {
                constant: self.required_text(method, fields, "constant")?,
                symbol: self.required_text(method, fields, "symbol")?,
            }),
            "add_abi_export" => part.exports.push(self.resolve_export(method, fields)?),
            "add_abi_handles" => {
                for entry in fields {
                    part.handles.push(self.resolve_c_handle(method, entry)?);
                }
            }
            _ => part.modules.push(ModuleDeclaration {
                prefix: self.required_text(method, fields, "prefix")?,
                module: self.resolve_field_string(fields, "module"),
                exclude: self.resolve_field_string_list(fields, "exclude")?,
                style: self.resolve_style(method, fields)?,
            }),
        }
        Ok(part)
    }

    fn required_text(
        &self,
        method: &str,
        fields: &[RecordInitField],
        name: &str,
    ) -> Result<String, BuildEvaluationError> {
        self.resolve_field_string(fields, name)
            .ok_or_else(|| self.invalid_config(method, format!("missing string field '{name}'")))
    }

    fn resolve_style(
        &self,
        method: &str,
        fields: &[RecordInitField],
    ) -> Result<ExportStyle, BuildEvaluationError> {
        let Some(word) = self.resolve_field_string(fields, "style") else {
            return Ok(ExportStyle::default());
        };
        ExportStyle::from_keyword(&word).ok_or_else(|| {
            let wrong = "a style is status or direct";
            self.invalid_config(method, format!("{wrong}, not '{word}'"))
        })
    }

    fn resolve_export(
        &self,
        method: &str,
        fields: &[RecordInitField],
    ) -> Result<ExportRequest, BuildEvaluationError> {
        let role = self.resolve_field_string(fields, "handle_role");
        let role = role.as_deref().unwrap_or("produces");
        let handle = match self.resolve_field_string(fields, "handle") {
            Some(domain) => Some(ExportHandle {
                role: HandleRole::from_keyword(role).ok_or_else(|| {
                    let wrong = "a handle_role is produces, borrows or consumes";
                    self.invalid_config(method, format!("{wrong}, not '{role}'"))
                })?,
                destroy: self.resolve_field_string(fields, "destroy"),
                domain,
            }),
            None => None,
        };
        let buffer = match self.resolve_field_string(fields, "buffer_mode") {
            Some(word) => BufferMode::from_keyword(&word).ok_or_else(|| {
                let wrong = "a buffer_mode is library or caller";
                self.invalid_config(method, format!("{wrong}, not '{word}'"))
            })?,
            None => BufferMode::default(),
        };
        Ok(ExportRequest {
            routine: self.required_text(method, fields, "routine")?,
            symbol: self.required_text(method, fields, "symbol")?,
            handle,
            style: self.resolve_style(method, fields)?,
            buffer,
            c_strings: self.resolve_field_string_list(fields, "c_string")?,
        })
    }

    fn resolve_c_handle(
        &self,
        method: &str,
        entry: &RecordInitField,
    ) -> Result<HandleDeclaration, BuildEvaluationError> {
        let fields = self.resolve_record_entries(method, &entry.value, &entry.name)?;
        let is_known = |field: &&RecordInitField| matches!(&*field.name, "type" | "destroy");
        if let Some(other) = fields.iter().find(|field| !is_known(field)) {
            let unknown = format!(
                "unknown field '{}' of handle '{}'; a handle accepts type, destroy",
                other.name, entry.name
            );
            return Err(self.invalid_config(method, unknown));
        }
        let text = |name: &str| {
            let missing = format!("handle '{}' needs a string '{name}'", entry.name);
            self.resolve_field_string(fields, name)
                .ok_or_else(|| self.invalid_config(method, missing))
        };
        Ok(HandleDeclaration {
            domain: entry.name.clone(),
            type_name: text("type")?,
            destroy: text("destroy")?,
        })
    }
}
