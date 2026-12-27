//! Deterministic type, ABI, and stack-frame layout calculations for the direct backend.

use super::slots::SharedSlots;
use crate::{BackendError, BackendErrorKind, BackendResult};
use fol_lower::{
    LoweredBuiltinType, LoweredFieldLayout, LoweredLocalId, LoweredRoutine, LoweredRoutineType,
    LoweredType, LoweredTypeDeclKind, LoweredTypeId, LoweredVariantLayout, LoweredWorkspace,
};
use fol_resolver::{PackageIdentity, SymbolId};
use fol_types::{FloatWidth, IntWidth, TargetArch};
use std::collections::{HashMap, HashSet};

const CALLEE_SAVED_BYTES: u64 = 16;

pub fn checked_align_up(value: u64, align: u64) -> Option<u64> {
    let align = align.max(1);
    let rem = value % align;
    if rem == 0 {
        Some(value)
    } else {
        value.checked_add(align - rem)
    }
}

pub fn align_up(value: u64, align: u64) -> u64 {
    checked_align_up(value, align).unwrap_or(u64::MAX)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ValueClass {
    Void,
    Int { bits: u16, signed: bool },
    Float { bits: u16 },
    Bool,
    Char,
    Ptr,
    Aggregate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TypeLayout {
    pub size: u64,
    pub align: u64,
    pub class: ValueClass,
}

impl TypeLayout {
    pub const ZERO: Self = Self {
        size: 0,
        align: 1,
        class: ValueClass::Void,
    };

    pub const fn is_zero_sized(self) -> bool {
        self.size == 0
    }

    pub const fn is_aggregate(self) -> bool {
        matches!(self.class, ValueClass::Aggregate)
    }

    pub const fn is_float(self) -> bool {
        matches!(self.class, ValueClass::Float { .. })
    }

    pub fn stride(self) -> u64 {
        align_up(self.size, self.align.max(1))
    }

    pub fn checked_stride(self) -> Option<u64> {
        checked_align_up(self.size, self.align.max(1))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldOffset {
    pub name: String,
    pub offset: u64,
    pub type_id: LoweredTypeId,
    pub layout: TypeLayout,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowLayout {
    pub size: u64,
    pub align: u64,
    pub offsets: Vec<u64>,
    pub col_layouts: Vec<TypeLayout>,
}

pub fn column_type_layout(ty: fol_logic::ColumnType) -> TypeLayout {
    match ty {
        fol_logic::ColumnType::Int(int) => match int {
            fol_logic::IntType::I8 => TypeLayout {
                size: 1,
                align: 1,
                class: ValueClass::Int {
                    bits: 8,
                    signed: true,
                },
            },
            fol_logic::IntType::U8 => TypeLayout {
                size: 1,
                align: 1,
                class: ValueClass::Int {
                    bits: 8,
                    signed: false,
                },
            },
            fol_logic::IntType::I16 => TypeLayout {
                size: 2,
                align: 2,
                class: ValueClass::Int {
                    bits: 16,
                    signed: true,
                },
            },
            fol_logic::IntType::U16 => TypeLayout {
                size: 2,
                align: 2,
                class: ValueClass::Int {
                    bits: 16,
                    signed: false,
                },
            },
            fol_logic::IntType::I32 => TypeLayout {
                size: 4,
                align: 4,
                class: ValueClass::Int {
                    bits: 32,
                    signed: true,
                },
            },
            fol_logic::IntType::U32 => TypeLayout {
                size: 4,
                align: 4,
                class: ValueClass::Int {
                    bits: 32,
                    signed: false,
                },
            },
            fol_logic::IntType::I64 => TypeLayout {
                size: 8,
                align: 8,
                class: ValueClass::Int {
                    bits: 64,
                    signed: true,
                },
            },
            fol_logic::IntType::U64 => TypeLayout {
                size: 8,
                align: 8,
                class: ValueClass::Int {
                    bits: 64,
                    signed: false,
                },
            },
            fol_logic::IntType::I128 => TypeLayout {
                size: 16,
                align: 16,
                class: ValueClass::Aggregate,
            },
        },
        fol_logic::ColumnType::Bol => TypeLayout {
            size: 1,
            align: 1,
            class: ValueClass::Bool,
        },
        fol_logic::ColumnType::Chr => TypeLayout {
            size: 4,
            align: 4,
            class: ValueClass::Char,
        },
        fol_logic::ColumnType::Str => TypeLayout {
            size: 16,
            align: 8,
            class: ValueClass::Aggregate,
        },
    }
}

pub fn row_layout_from_type_layouts(col_layouts: Vec<TypeLayout>) -> BackendResult<RowLayout> {
    if col_layouts.is_empty() {
        return Ok(RowLayout {
            size: 0,
            align: 1,
            offsets: Vec::new(),
            col_layouts,
        });
    }
    if col_layouts.len() == 1 {
        let single = col_layouts[0];
        return Ok(RowLayout {
            size: single.size,
            align: single.align.max(1),
            offsets: vec![0],
            col_layouts,
        });
    }
    let mut offset = 0u64;
    let mut max_align = 1u64;
    let mut offsets = Vec::with_capacity(col_layouts.len());
    for layout in &col_layouts {
        let align = layout.align.max(1);
        offset = checked_align_up(offset, align).ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "row layout offset overflow")
        })?;
        max_align = max_align.max(align);
        offsets.push(offset);
        offset = offset.checked_add(layout.size).ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "row layout size overflow")
        })?;
    }
    let size = checked_align_up(offset, max_align).ok_or_else(|| {
        BackendError::new(BackendErrorKind::InvalidInput, "row layout size overflow")
    })?;
    Ok(RowLayout {
        size,
        align: max_align,
        offsets,
        col_layouts,
    })
}

pub fn column_row_layout(columns: &[fol_logic::ColumnType]) -> BackendResult<RowLayout> {
    let col_layouts = columns.iter().map(|&c| column_type_layout(c)).collect();
    row_layout_from_type_layouts(col_layouts)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordLayout {
    pub size: u64,
    pub align: u64,
    pub fields: Vec<FieldOffset>,
}

impl RecordLayout {
    pub fn field(&self, name: &str) -> Option<&FieldOffset> {
        self.fields.iter().find(|field| field.name == name)
    }

    pub const fn as_type_layout(&self) -> TypeLayout {
        TypeLayout {
            size: self.size,
            align: self.align,
            class: ValueClass::Aggregate,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryVariantLayout {
    pub name: String,
    /// The stored tag: the discriminant, except that the default variant and the
    /// one with discriminant zero trade theirs, so zeroed storage is the default.
    pub tag: i64,
    /// The declared discriminant, as C sees it.
    pub discriminant: i64,
    pub payload_offset: u64,
    pub payload_type: Option<LoweredTypeId>,
    pub payload_layout: Option<TypeLayout>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryLayout {
    pub size: u64,
    pub align: u64,
    pub tag_offset: u64,
    pub payload_offset: u64,
    pub variants: Vec<EntryVariantLayout>,
}

impl EntryLayout {
    pub fn variant(&self, name: &str) -> Option<&EntryVariantLayout> {
        self.variants.iter().find(|variant| variant.name == name)
    }

    pub const fn as_type_layout(&self) -> TypeLayout {
        TypeLayout {
            size: self.size,
            align: self.align,
            class: ValueClass::Aggregate,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellLayout {
    pub size: u64,
    pub align: u64,
    pub payload_offset: u64,
    pub payload_layout: Option<TypeLayout>,
}

impl ShellLayout {
    pub const fn as_type_layout(&self) -> TypeLayout {
        TypeLayout {
            size: self.size,
            align: self.align,
            class: ValueClass::Aggregate,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoverLayout {
    pub size: u64,
    pub align: u64,
    pub payload_offset: u64,
    pub ok_layout: TypeLayout,
    pub err_layout: TypeLayout,
}

impl RecoverLayout {
    pub const fn as_type_layout(&self) -> TypeLayout {
        TypeLayout {
            size: self.size,
            align: self.align,
            class: ValueClass::Aggregate,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamLoc {
    None,
    RegGpr(u8),
    RegXmm(u8),
    StackArg(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnLoc {
    Void,
    GprRax,
    Xmm0,
    Sret,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamAbi {
    pub type_id: LoweredTypeId,
    pub layout: TypeLayout,
    pub loc: ParamLoc,
    pub by_ptr: bool,
    pub is_mutex: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineAbi {
    pub has_sret: bool,
    pub return_loc: ReturnLoc,
    pub return_layout: TypeLayout,
    pub recover_layout: Option<RecoverLayout>,
    pub params: Vec<ParamAbi>,
    pub stack_arg_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameLayout {
    pub abi: RoutineAbi,
    pub local_offsets: HashMap<LoweredLocalId, i64>,
    pub local_layouts: HashMap<LoweredLocalId, TypeLayout>,
    pub mutex_guard_offsets: HashMap<LoweredLocalId, i64>,
    pub frame_size: u64,
}

impl FrameLayout {
    /// Recomputes stack offsets and frame size excluding register-promoted and elided locals.
    pub fn compact_excluding(
        &mut self,
        routine: &LoweredRoutine,
        excluded: &HashSet<LoweredLocalId>,
    ) -> BackendResult<()> {
        let mut local_offsets = HashMap::with_capacity(routine.locals.len());
        let mut mutex_guard_offsets = HashMap::with_capacity(self.mutex_guard_offsets.len());
        let mut cursor = CALLEE_SAVED_BYTES;

        for local in routine.locals.iter() {
            let is_mutex = self.mutex_guard_offsets.contains_key(&local.id);
            let is_rec = routine.recoverable_error_type(local.id).is_some();
            if !is_mutex && !is_rec && excluded.contains(&local.id) {
                continue;
            }
            let layout = self
                .local_layouts
                .get(&local.id)
                .copied()
                .unwrap_or(TypeLayout::ZERO);
            let align = layout.align.max(1);
            let raw_end = cursor.checked_add(layout.size).ok_or_else(|| {
                BackendError::new(BackendErrorKind::InvalidInput, "stack frame size overflow")
            })?;
            let end = checked_align_up(raw_end, align).ok_or_else(|| {
                BackendError::new(BackendErrorKind::InvalidInput, "stack frame size overflow")
            })?;
            let offset = -(i64::try_from(end).map_err(|_| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "stack frame offset exceeded i64 range",
                )
            })?);
            local_offsets.insert(local.id, offset);
            cursor = end;

            if is_mutex {
                let guard_raw_end = cursor.checked_add(8).ok_or_else(|| {
                    BackendError::new(BackendErrorKind::InvalidInput, "stack frame size overflow")
                })?;
                let guard_end = checked_align_up(guard_raw_end, 8).ok_or_else(|| {
                    BackendError::new(BackendErrorKind::InvalidInput, "stack frame size overflow")
                })?;
                let guard_offset = -(i64::try_from(guard_end).map_err(|_| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "stack frame offset exceeded i64 range",
                    )
                })?);
                mutex_guard_offsets.insert(local.id, guard_offset);
                cursor = guard_end;
            }
        }

        let locals_bytes = cursor - CALLEE_SAVED_BYTES;
        self.frame_size = checked_align_up(locals_bytes, 16).ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "stack frame size overflow")
        })?;
        self.local_offsets = local_offsets;
        self.mutex_guard_offsets = mutex_guard_offsets;
        Ok(())
    }
}

#[derive(Clone)]
pub struct LayoutCache<'a> {
    workspace: &'a LoweredWorkspace,
    arch: TargetArch,
    record_decls_by_type: HashMap<LoweredTypeId, Vec<LoweredFieldLayout>>,
    entry_decls_by_type: HashMap<LoweredTypeId, Vec<LoweredVariantLayout>>,
    record_decls_by_symbol: HashMap<(PackageIdentity, SymbolId), Vec<LoweredFieldLayout>>,
    entry_decls_by_symbol: HashMap<(PackageIdentity, SymbolId), Vec<LoweredVariantLayout>>,
    record_names_by_type: HashMap<LoweredTypeId, String>,
    entry_names_by_type: HashMap<LoweredTypeId, String>,
    record_names_by_symbol: HashMap<(PackageIdentity, SymbolId), String>,
    entry_names_by_symbol: HashMap<(PackageIdentity, SymbolId), String>,
    types: HashMap<LoweredTypeId, TypeLayout>,
    records: HashMap<LoweredTypeId, RecordLayout>,
    entries: HashMap<LoweredTypeId, EntryLayout>,
    shells: HashMap<LoweredTypeId, ShellLayout>,
    /// Whether routine values hold their captures and handles their callback.
    self_contained: bool,
}

/// The bytes of captured scalars that a self-contained routine value holds.
pub const CAPTURE_BYTES: u64 = 32;

pub(crate) fn is_synthetic_entry_decl(decl: &fol_lower::LoweredTypeDecl) -> bool {
    decl.symbol_id.0 == usize::MAX - decl.runtime_type.0
}

impl<'a> LayoutCache<'a> {
    pub fn new(workspace: &'a LoweredWorkspace) -> Self {
        Self::new_for_arch(workspace, TargetArch::X86_64)
    }

    pub fn new_for_arch(workspace: &'a LoweredWorkspace, arch: TargetArch) -> Self {
        let mut record_decls_by_type = HashMap::new();
        let mut entry_decls_by_type = HashMap::new();
        let mut record_decls_by_symbol = HashMap::new();
        let mut entry_decls_by_symbol = HashMap::new();
        let mut record_names_by_type = HashMap::new();
        let mut entry_names_by_type = HashMap::new();
        let mut record_names_by_symbol = HashMap::new();
        let mut entry_names_by_symbol = HashMap::new();

        for package in workspace.packages() {
            for (&symbol_id, decl) in &package.type_decls {
                match &decl.kind {
                    LoweredTypeDeclKind::Record { fields } => {
                        record_decls_by_type
                            .entry(decl.runtime_type)
                            .or_insert_with(|| fields.clone());
                        record_decls_by_symbol
                            .insert((package.identity.clone(), symbol_id), fields.clone());
                        record_names_by_type
                            .entry(decl.runtime_type)
                            .or_insert_with(|| decl.name.clone());
                        record_names_by_symbol
                            .insert((package.identity.clone(), symbol_id), decl.name.clone());
                    }
                    LoweredTypeDeclKind::Entry { variants } => {
                        if is_synthetic_entry_decl(decl) {
                            entry_decls_by_type
                                .entry(decl.runtime_type)
                                .or_insert_with(|| variants.clone());
                            entry_names_by_type
                                .entry(decl.runtime_type)
                                .or_insert_with(|| decl.name.clone());
                        } else {
                            entry_decls_by_type.insert(decl.runtime_type, variants.clone());
                            entry_names_by_type.insert(decl.runtime_type, decl.name.clone());
                        }
                        entry_decls_by_symbol
                            .insert((package.identity.clone(), symbol_id), variants.clone());
                        entry_names_by_symbol
                            .insert((package.identity.clone(), symbol_id), decl.name.clone());
                    }
                    LoweredTypeDeclKind::Alias { .. } => {}
                }
            }
        }

        Self {
            workspace,
            arch,
            record_decls_by_type,
            entry_decls_by_type,
            record_decls_by_symbol,
            entry_decls_by_symbol,
            record_names_by_type,
            entry_names_by_type,
            record_names_by_symbol,
            entry_names_by_symbol,
            types: HashMap::new(),
            records: HashMap::new(),
            entries: HashMap::new(),
            shells: HashMap::new(),
            self_contained: false,
        }
    }

    /// Gives routine values and foreign handles layouts that need no heap.
    pub fn with_self_contained_values(mut self) -> Self {
        self.self_contained = true;
        self
    }

    pub fn arch(&self) -> TargetArch {
        self.arch
    }

    pub fn is_32bit_ptr(&self) -> bool {
        matches!(self.arch, TargetArch::Wasm32 | TargetArch::ThumbV7em)
    }

    pub fn pointer_size(&self) -> u64 {
        if self.is_32bit_ptr() {
            4
        } else {
            8
        }
    }

    pub fn record_name_of(&self, type_id: LoweredTypeId) -> Option<&str> {
        let target = self.resolve_preserve_decl(type_id).ok()?;
        if let Some(LoweredType::Named {
            package, symbol, ..
        }) = self.workspace.type_table().get(target)
        {
            if let Some(name) = self.record_names_by_symbol.get(&(package.clone(), *symbol)) {
                return Some(name.as_str());
            }
        }
        let resolved = self.resolve_type_id(target).ok()?;
        if let Some(LoweredType::ForeignRecord { name, .. }) =
            self.workspace.type_table().get(resolved)
        {
            return Some(name.as_str());
        }
        self.record_names_by_type.get(&resolved).map(String::as_str)
    }

    pub fn entry_name_of(&self, type_id: LoweredTypeId) -> Option<&str> {
        let target = self.resolve_preserve_decl(type_id).ok()?;
        if let Some(LoweredType::Named {
            package, symbol, ..
        }) = self.workspace.type_table().get(target)
        {
            if let Some(name) = self.entry_names_by_symbol.get(&(package.clone(), *symbol)) {
                return Some(name.as_str());
            }
        }
        let resolved = self.resolve_type_id(target).ok()?;
        self.entry_names_by_type.get(&resolved).map(String::as_str)
    }

    pub fn resolve_type_id(&self, mut type_id: LoweredTypeId) -> BackendResult<LoweredTypeId> {
        let mut visited = HashSet::new();
        loop {
            if !visited.insert(type_id) {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("cyclic named type alias involving {:?}", type_id),
                ));
            }
            match self.workspace.type_table().get(type_id) {
                Some(LoweredType::Named {
                    package,
                    symbol,
                    name,
                }) => {
                    let decl = self
                        .workspace
                        .package(package)
                        .and_then(|pkg| pkg.type_decls.get(symbol))
                        .ok_or_else(|| {
                            BackendError::new(
                                BackendErrorKind::InvalidInput,
                                format!("unresolved named type '{name}' ({:?})", type_id),
                            )
                        })?;
                    type_id = match decl.kind {
                        LoweredTypeDeclKind::Alias { target_type } => target_type,
                        LoweredTypeDeclKind::Record { .. } | LoweredTypeDeclKind::Entry { .. } => {
                            decl.runtime_type
                        }
                    };
                }
                Some(_) => return Ok(type_id),
                None => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("lowered type {:?} is missing from the type table", type_id),
                    ));
                }
            }
        }
    }

    pub fn layout_of(&mut self, type_id: LoweredTypeId) -> BackendResult<TypeLayout> {
        let mut visiting = HashSet::new();
        self.layout_of_inner(type_id, &mut visiting)
    }

    pub fn record_layout(&mut self, type_id: LoweredTypeId) -> BackendResult<RecordLayout> {
        let mut visiting = HashSet::new();
        self.record_layout_inner(type_id, &mut visiting)
    }

    pub fn entry_layout(&mut self, type_id: LoweredTypeId) -> BackendResult<EntryLayout> {
        let mut visiting = HashSet::new();
        self.entry_layout_inner(type_id, &mut visiting)
    }

    pub fn shell_layout(&mut self, type_id: LoweredTypeId) -> BackendResult<ShellLayout> {
        let mut visiting = HashSet::new();
        self.shell_layout_inner(type_id, &mut visiting)
    }

    pub fn relation_row_layout(&mut self, columns: &[LoweredTypeId]) -> BackendResult<RowLayout> {
        let mut col_layouts = Vec::with_capacity(columns.len());
        for &ty in columns {
            col_layouts.push(self.layout_of(ty)?);
        }
        row_layout_from_type_layouts(col_layouts)
    }

    pub fn lowered_type_to_column_type(
        &self,
        type_id: LoweredTypeId,
    ) -> BackendResult<fol_logic::ColumnType> {
        let resolved = self.resolve_type_id(type_id)?;
        match self.workspace.type_table().get(resolved) {
            Some(LoweredType::Builtin(LoweredBuiltinType::Int(width))) => {
                let int_ty = match width {
                    IntWidth::I8 => fol_logic::IntType::I8,
                    IntWidth::I16 => fol_logic::IntType::I16,
                    IntWidth::I32 => fol_logic::IntType::I32,
                    IntWidth::I64 | IntWidth::Arch => fol_logic::IntType::I64,
                    IntWidth::I128 => fol_logic::IntType::I128,
                    IntWidth::U8 => fol_logic::IntType::U8,
                    IntWidth::U16 => fol_logic::IntType::U16,
                    IntWidth::U32 => fol_logic::IntType::U32,
                    IntWidth::U64 | IntWidth::UArch => fol_logic::IntType::U64,
                    IntWidth::U128 => {
                        return Err(BackendError::new(
                            BackendErrorKind::Unsupported,
                            "u128 relation column is unsupported",
                        ));
                    }
                };
                Ok(fol_logic::ColumnType::Int(int_ty))
            }
            Some(LoweredType::Builtin(LoweredBuiltinType::Bool)) => Ok(fol_logic::ColumnType::Bol),
            Some(LoweredType::Builtin(LoweredBuiltinType::Char(_))) => {
                Ok(fol_logic::ColumnType::Chr)
            }
            Some(LoweredType::Builtin(LoweredBuiltinType::Str)) => Ok(fol_logic::ColumnType::Str),
            other => Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!("unsupported relation column type {other:?}"),
            )),
        }
    }

    pub fn lowered_columns_to_logic(
        &self,
        columns: &[LoweredTypeId],
    ) -> BackendResult<Vec<fol_logic::ColumnType>> {
        columns
            .iter()
            .map(|&col| self.lowered_type_to_column_type(col))
            .collect()
    }

    pub fn recover_layout(
        &mut self,
        ok_type: Option<LoweredTypeId>,
        err_type: LoweredTypeId,
    ) -> BackendResult<RecoverLayout> {
        let ok_layout = match ok_type {
            Some(ty) => self.layout_of(ty)?,
            None => TypeLayout::ZERO,
        };
        let err_layout = self.layout_of(err_type)?;
        let payload_align = ok_layout.align.max(err_layout.align).max(1);
        let payload_size = ok_layout.size.max(err_layout.size);
        let payload_offset = checked_align_up(1, payload_align).ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                "recoverable layout overflow",
            )
        })?;
        let raw_size = payload_offset.checked_add(payload_size).ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                "recoverable layout overflow",
            )
        })?;
        let size = checked_align_up(raw_size, payload_align).ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                "recoverable layout overflow",
            )
        })?;
        Ok(RecoverLayout {
            size,
            align: payload_align,
            payload_offset,
            ok_layout,
            err_layout,
        })
    }

    pub fn routine_abi(&mut self, routine: &LoweredRoutine) -> BackendResult<RoutineAbi> {
        let sig_id = routine.signature.ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("routine '{}' is missing a lowered signature", routine.name),
            )
        })?;
        let resolved_sig = self.resolve_type_id(sig_id)?;
        let sig = match self.workspace.type_table().get(resolved_sig) {
            Some(LoweredType::Routine(sig)) => sig.clone(),
            _ => {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("routine '{}' signature is not a routine type", routine.name),
                ));
            }
        };
        let mutex_param_indices: HashSet<usize> = routine
            .params
            .iter()
            .enumerate()
            .filter_map(|(idx, param_id)| routine.mutex_params.contains(param_id).then_some(idx))
            .collect();
        self.signature_abi_with_mutex(routine.receiver_type, &sig, &mutex_param_indices)
    }

    pub fn signature_abi(
        &mut self,
        receiver_type: Option<LoweredTypeId>,
        sig: &LoweredRoutineType,
    ) -> BackendResult<RoutineAbi> {
        self.signature_abi_with_mutex(receiver_type, sig, &HashSet::new())
    }

    fn signature_abi_with_mutex(
        &mut self,
        receiver_type: Option<LoweredTypeId>,
        sig: &LoweredRoutineType,
        mutex_param_indices: &HashSet<usize>,
    ) -> BackendResult<RoutineAbi> {
        let (has_sret, return_loc, return_layout, recover_layout) =
            if let Some(err_ty) = sig.error_type {
                let rec = self.recover_layout(sig.return_type, err_ty)?;
                (true, ReturnLoc::Sret, rec.as_type_layout(), Some(rec))
            } else if let Some(ret_ty) = sig.return_type {
                let layout = self.layout_of(ret_ty)?;
                if layout.is_zero_sized() {
                    (false, ReturnLoc::Void, layout, None)
                } else {
                    match layout.class {
                        ValueClass::Void => (false, ReturnLoc::Void, layout, None),
                        ValueClass::Float { .. } => (false, ReturnLoc::Xmm0, layout, None),
                        ValueClass::Int { .. }
                        | ValueClass::Bool
                        | ValueClass::Char
                        | ValueClass::Ptr => (false, ReturnLoc::GprRax, layout, None),
                        ValueClass::Aggregate => (true, ReturnLoc::Sret, layout, None),
                    }
                }
            } else {
                (false, ReturnLoc::Void, TypeLayout::ZERO, None)
            };

        let (max_gpr, sret_consumes_gpr, stack_arg_base) = match self.arch {
            TargetArch::Aarch64 => (8u8, false, 16i64),
            TargetArch::Riscv64Gc => (8u8, true, 0i64),
            _ => (6u8, true, 16i64),
        };
        let mut next_gpr: u8 = if has_sret && sret_consumes_gpr { 1 } else { 0 };
        let mut next_xmm: u8 = 0;
        let mut next_stack_offset: i64 = stack_arg_base;

        let param_types = receiver_type
            .into_iter()
            .chain(sig.params.iter().copied())
            .collect::<Vec<_>>();
        let mut params = Vec::with_capacity(param_types.len());

        for (idx, param_ty) in param_types.into_iter().enumerate() {
            let is_mutex = mutex_param_indices.contains(&idx);
            let layout = if is_mutex {
                TypeLayout {
                    size: 8,
                    align: 8,
                    class: ValueClass::Ptr,
                }
            } else {
                self.layout_of(param_ty)?
            };
            let (loc, by_ptr) = if layout.is_zero_sized() {
                (ParamLoc::None, false)
            } else {
                match layout.class {
                    ValueClass::Float { .. } => {
                        let loc = if next_xmm < 8 {
                            let reg = ParamLoc::RegXmm(next_xmm);
                            next_xmm += 1;
                            reg
                        } else {
                            let slot = ParamLoc::StackArg(next_stack_offset);
                            next_stack_offset += 8;
                            slot
                        };
                        (loc, false)
                    }
                    ValueClass::Aggregate => {
                        let loc = if next_gpr < max_gpr {
                            let reg = ParamLoc::RegGpr(next_gpr);
                            next_gpr += 1;
                            reg
                        } else {
                            let slot = ParamLoc::StackArg(next_stack_offset);
                            next_stack_offset += 8;
                            slot
                        };
                        (loc, true)
                    }
                    ValueClass::Void
                    | ValueClass::Int { .. }
                    | ValueClass::Bool
                    | ValueClass::Char
                    | ValueClass::Ptr => {
                        let loc = if next_gpr < max_gpr {
                            let reg = ParamLoc::RegGpr(next_gpr);
                            next_gpr += 1;
                            reg
                        } else {
                            let slot = ParamLoc::StackArg(next_stack_offset);
                            next_stack_offset += 8;
                            slot
                        };
                        (loc, false)
                    }
                }
            };
            params.push(ParamAbi {
                type_id: param_ty,
                layout,
                loc,
                by_ptr,
                is_mutex,
            });
        }

        Ok(RoutineAbi {
            has_sret,
            return_loc,
            return_layout,
            recover_layout,
            params,
            stack_arg_bytes: (next_stack_offset - stack_arg_base) as u64,
        })
    }

    pub fn frame_layout(&mut self, routine: &LoweredRoutine) -> BackendResult<FrameLayout> {
        let abi = self.routine_abi(routine)?;
        let mut local_offsets = HashMap::with_capacity(routine.locals.len());
        let mut local_layouts = HashMap::with_capacity(routine.locals.len());
        let mut mutex_guard_offsets = HashMap::with_capacity(routine.mutex_params.len());
        let callee_saved_bytes = match self.arch {
            TargetArch::Riscv64Gc => 32u64,
            _ => CALLEE_SAVED_BYTES,
        };
        let mut cursor = callee_saved_bytes;
        let mut shared = SharedSlots::default();
        if self.arch == TargetArch::Riscv64Gc {
            let mut layouts = HashMap::new();
            for local in routine.locals.iter() {
                if let Some(ty) = local.type_id {
                    layouts.insert(local.id, self.layout_of(ty)?);
                }
            }
            shared = SharedSlots::new(routine, self.workspace.type_table(), &layouts);
            for (&local, &offset) in &shared.offsets {
                let end = (cursor + shared.bytes - offset) as i64;
                local_offsets.insert(local, -end);
                local_layouts.insert(local, layouts[&local]);
            }
            cursor += shared.bytes;
        }

        for local in routine.locals.iter() {
            if shared.offsets.contains_key(&local.id) {
                continue;
            }
            let is_mutex = routine.mutex_params.contains(&local.id)
                && routine.recoverable_error_type(local.id).is_none();
            let layout = if is_mutex {
                TypeLayout {
                    size: 8,
                    align: 8,
                    class: ValueClass::Ptr,
                }
            } else if let Some(err_ty) = routine.recoverable_error_type(local.id) {
                self.recover_layout(local.type_id, err_ty)?.as_type_layout()
            } else if let Some(ty_id) = local.type_id {
                self.layout_of(ty_id)?
            } else {
                TypeLayout::ZERO
            };
            let align = layout.align.max(1);
            let raw_end = cursor.checked_add(layout.size).ok_or_else(|| {
                BackendError::new(BackendErrorKind::InvalidInput, "stack frame size overflow")
            })?;
            let end = checked_align_up(raw_end, align).ok_or_else(|| {
                BackendError::new(BackendErrorKind::InvalidInput, "stack frame size overflow")
            })?;
            let offset = -(i64::try_from(end).map_err(|_| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "stack frame offset exceeded i64 range",
                )
            })?);
            local_offsets.insert(local.id, offset);
            local_layouts.insert(local.id, layout);
            cursor = end;

            if is_mutex {
                let guard_raw_end = cursor.checked_add(8).ok_or_else(|| {
                    BackendError::new(BackendErrorKind::InvalidInput, "stack frame size overflow")
                })?;
                let guard_end = checked_align_up(guard_raw_end, 8).ok_or_else(|| {
                    BackendError::new(BackendErrorKind::InvalidInput, "stack frame size overflow")
                })?;
                let guard_offset = -(i64::try_from(guard_end).map_err(|_| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "stack frame offset exceeded i64 range",
                    )
                })?);
                mutex_guard_offsets.insert(local.id, guard_offset);
                cursor = guard_end;
            }
        }

        let locals_bytes = cursor - callee_saved_bytes;
        let frame_size = checked_align_up(locals_bytes, 16).ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "stack frame size overflow")
        })?;

        Ok(FrameLayout {
            abi,
            local_offsets,
            local_layouts,
            mutex_guard_offsets,
            frame_size,
        })
    }

    fn layout_of_inner(
        &mut self,
        type_id: LoweredTypeId,
        visiting: &mut HashSet<LoweredTypeId>,
    ) -> BackendResult<TypeLayout> {
        if let Some(&cached) = self.types.get(&type_id) {
            return Ok(cached);
        }
        if !visiting.insert(type_id) {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("infinite-size recursive type involving {:?}", type_id),
            ));
        }

        let ty = self
            .workspace
            .type_table()
            .get(type_id)
            .cloned()
            .ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("lowered type {:?} is missing from the type table", type_id),
                )
            })?;

        let result = match ty {
            LoweredType::Builtin(builtin) => match builtin {
                LoweredBuiltinType::Never => Ok(TypeLayout::ZERO),
                LoweredBuiltinType::Bool => Ok(TypeLayout {
                    size: 1,
                    align: 1,
                    class: ValueClass::Bool,
                }),
                LoweredBuiltinType::Char(_) => Ok(TypeLayout {
                    size: 4,
                    align: 4,
                    class: ValueClass::Char,
                }),
                LoweredBuiltinType::Str => Ok(TypeLayout {
                    size: 16,
                    align: 8,
                    class: ValueClass::Aggregate,
                }),
                LoweredBuiltinType::Int(width) => match width {
                    IntWidth::I8 => Ok(TypeLayout {
                        size: 1,
                        align: 1,
                        class: ValueClass::Int {
                            bits: 8,
                            signed: true,
                        },
                    }),
                    IntWidth::U8 => Ok(TypeLayout {
                        size: 1,
                        align: 1,
                        class: ValueClass::Int {
                            bits: 8,
                            signed: false,
                        },
                    }),
                    IntWidth::I16 => Ok(TypeLayout {
                        size: 2,
                        align: 2,
                        class: ValueClass::Int {
                            bits: 16,
                            signed: true,
                        },
                    }),
                    IntWidth::U16 => Ok(TypeLayout {
                        size: 2,
                        align: 2,
                        class: ValueClass::Int {
                            bits: 16,
                            signed: false,
                        },
                    }),
                    IntWidth::I32 => Ok(TypeLayout {
                        size: 4,
                        align: 4,
                        class: ValueClass::Int {
                            bits: 32,
                            signed: true,
                        },
                    }),
                    IntWidth::U32 => Ok(TypeLayout {
                        size: 4,
                        align: 4,
                        class: ValueClass::Int {
                            bits: 32,
                            signed: false,
                        },
                    }),
                    IntWidth::I64 => Ok(TypeLayout {
                        size: 8,
                        align: 8,
                        class: ValueClass::Int {
                            bits: 64,
                            signed: true,
                        },
                    }),
                    IntWidth::U64 => Ok(TypeLayout {
                        size: 8,
                        align: 8,
                        class: ValueClass::Int {
                            bits: 64,
                            signed: false,
                        },
                    }),
                    IntWidth::Arch => {
                        let ptr_bytes = self.pointer_size();
                        Ok(TypeLayout {
                            size: ptr_bytes,
                            align: ptr_bytes,
                            class: ValueClass::Int {
                                bits: (ptr_bytes * 8) as u16,
                                signed: true,
                            },
                        })
                    }
                    IntWidth::UArch => {
                        let ptr_bytes = self.pointer_size();
                        Ok(TypeLayout {
                            size: ptr_bytes,
                            align: ptr_bytes,
                            class: ValueClass::Int {
                                bits: (ptr_bytes * 8) as u16,
                                signed: false,
                            },
                        })
                    }
                    IntWidth::I128 | IntWidth::U128 => Ok(TypeLayout {
                        size: 16,
                        align: 16,
                        class: ValueClass::Aggregate,
                    }),
                },
                LoweredBuiltinType::Float(width) => match width {
                    FloatWidth::F32 => Ok(TypeLayout {
                        size: 4,
                        align: 4,
                        class: ValueClass::Float { bits: 32 },
                    }),
                    FloatWidth::F64 | FloatWidth::Arch => Ok(TypeLayout {
                        size: 8,
                        align: 8,
                        class: ValueClass::Float { bits: 64 },
                    }),
                },
            },
            LoweredType::Named {
                package,
                symbol,
                name,
            } => {
                let decl = self
                    .workspace
                    .package(&package)
                    .and_then(|pkg| pkg.type_decls.get(&symbol))
                    .ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!("unresolved named type '{name}' ({:?})", type_id),
                        )
                    })?;
                match decl.kind {
                    LoweredTypeDeclKind::Alias { target_type } => {
                        self.layout_of_inner(target_type, visiting)
                    }
                    LoweredTypeDeclKind::Record { .. } => {
                        let fields = self
                            .record_decls_by_symbol
                            .get(&(package, symbol))
                            .cloned()
                            .unwrap_or_default();
                        let layout = self.compute_record_layout(&fields, visiting)?;
                        let type_layout = layout.as_type_layout();
                        self.records.insert(type_id, layout);
                        Ok(type_layout)
                    }
                    LoweredTypeDeclKind::Entry { .. } => {
                        let variants = self
                            .entry_decls_by_symbol
                            .get(&(package, symbol))
                            .cloned()
                            .unwrap_or_default();
                        let layout = self.compute_entry_layout(type_id, &variants, visiting)?;
                        let type_layout = layout.as_type_layout();
                        self.entries.insert(type_id, layout);
                        Ok(type_layout)
                    }
                }
            }
            LoweredType::Owned { .. }
            | LoweredType::Borrowed { .. }
            | LoweredType::Pointer { .. }
            | LoweredType::Set { .. }
            | LoweredType::Map { .. }
            | LoweredType::Relation { .. }
            | LoweredType::Channel { .. }
            | LoweredType::ChannelSender { .. }
            | LoweredType::ChannelReceiver { .. }
            | LoweredType::Eventual { .. } => {
                let ptr_bytes = self.pointer_size();
                Ok(TypeLayout {
                    size: ptr_bytes,
                    align: ptr_bytes,
                    class: ValueClass::Ptr,
                })
            }
            LoweredType::Array {
                element_type,
                size: Some(count),
            } => {
                let elem = self.layout_of_inner(element_type, visiting)?;
                let stride = elem.checked_stride().ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("array element stride overflow for {:?}", type_id),
                    )
                })?;
                let size = stride.checked_mul(count as u64).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("array layout size overflow for {:?}", type_id),
                    )
                })?;
                Ok(TypeLayout {
                    size,
                    align: elem.align.max(1),
                    class: ValueClass::Aggregate,
                })
            }
            LoweredType::Array { size: None, .. } => Err(BackendError::new(
                BackendErrorKind::Unsupported,
                "unsized array type is unsupported",
            )),
            LoweredType::Vector { .. } | LoweredType::Sequence { .. } => Ok(TypeLayout {
                size: 24,
                align: 8,
                class: ValueClass::Aggregate,
            }),
            LoweredType::Routine(_) if self.self_contained => Ok(TypeLayout {
                size: 8 + CAPTURE_BYTES,
                align: 8,
                class: ValueClass::Aggregate,
            }),
            LoweredType::ForeignHandle { .. } if self.self_contained => Ok(TypeLayout {
                size: 8,
                align: 8,
                class: ValueClass::Int {
                    signed: false,
                    bits: 64,
                },
            }),
            LoweredType::Routine(_) => {
                let ptr_bytes = self.pointer_size();
                Ok(TypeLayout {
                    size: ptr_bytes * 2,
                    align: ptr_bytes,
                    class: ValueClass::Aggregate,
                })
            }
            LoweredType::Optional { inner } => {
                let shell = self.compute_shell_layout(Some(inner), visiting)?;
                let type_layout = shell.as_type_layout();
                self.shells.insert(type_id, shell);
                Ok(type_layout)
            }
            LoweredType::Error { inner } => {
                let shell = self.compute_shell_layout(inner, visiting)?;
                let type_layout = shell.as_type_layout();
                self.shells.insert(type_id, shell);
                Ok(type_layout)
            }
            LoweredType::Record { fields, .. } => {
                let ordered = self
                    .record_decls_by_type
                    .get(&type_id)
                    .cloned()
                    .unwrap_or_else(|| {
                        fields
                            .into_iter()
                            .map(|(name, field_ty)| LoweredFieldLayout {
                                name,
                                type_id: field_ty,
                            })
                            .collect()
                    });
                let layout = self.compute_record_layout(&ordered, visiting)?;
                let type_layout = layout.as_type_layout();
                self.records.insert(type_id, layout);
                Ok(type_layout)
            }
            LoweredType::Entry { variants, .. } => {
                let ordered = self
                    .entry_decls_by_type
                    .get(&type_id)
                    .cloned()
                    .unwrap_or_else(|| {
                        variants
                            .into_iter()
                            .enumerate()
                            .map(|(index, (name, payload_type))| LoweredVariantLayout {
                                name,
                                payload_type,
                                discriminant: index as i64,
                                explicit: false,
                            })
                            .collect()
                    });
                let layout = self.compute_entry_layout(type_id, &ordered, visiting)?;
                let type_layout = layout.as_type_layout();
                self.entries.insert(type_id, layout);
                Ok(type_layout)
            }
            LoweredType::ForeignHandle { .. } => {
                let ptr_bytes = self.pointer_size();
                Ok(TypeLayout {
                    size: ptr_bytes,
                    align: ptr_bytes,
                    class: ValueClass::Ptr,
                })
            }
            LoweredType::ForeignRecord { fields, align, .. } => {
                let ordered: Vec<LoweredFieldLayout> = fields
                    .into_iter()
                    .map(|(name, field_ty)| LoweredFieldLayout {
                        name,
                        type_id: field_ty,
                    })
                    .collect();
                let mut layout = self.compute_record_layout(&ordered, visiting)?;
                if let Some(min_align) = align {
                    let raised = min_align.max(1);
                    if raised > layout.align {
                        layout.align = raised;
                        layout.size =
                            checked_align_up(layout.size, layout.align).ok_or_else(|| {
                                BackendError::new(
                                    BackendErrorKind::InvalidInput,
                                    "foreign record layout size overflow",
                                )
                            })?;
                    }
                }
                let type_layout = layout.as_type_layout();
                self.records.insert(type_id, layout);
                Ok(type_layout)
            }
            LoweredType::GenericParameter { .. } => Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!("type {:?} is unsupported", ty),
            )),
        };

        visiting.remove(&type_id);
        let layout = result?;
        self.types.insert(type_id, layout);
        Ok(layout)
    }

    fn record_layout_inner(
        &mut self,
        type_id: LoweredTypeId,
        visiting: &mut HashSet<LoweredTypeId>,
    ) -> BackendResult<RecordLayout> {
        if let Some(cached) = self.records.get(&type_id) {
            return Ok(cached.clone());
        }
        let target = self.resolve_preserve_decl(type_id)?;
        if let Some(cached) = self.records.get(&target) {
            return Ok(cached.clone());
        }
        let _ = self.layout_of_inner(target, visiting)?;
        self.records.get(&target).cloned().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("type {:?} is not a record", type_id),
            )
        })
    }

    fn entry_layout_inner(
        &mut self,
        type_id: LoweredTypeId,
        visiting: &mut HashSet<LoweredTypeId>,
    ) -> BackendResult<EntryLayout> {
        if let Some(cached) = self.entries.get(&type_id) {
            return Ok(cached.clone());
        }
        let target = self.resolve_preserve_decl(type_id)?;
        if let Some(cached) = self.entries.get(&target) {
            return Ok(cached.clone());
        }
        let _ = self.layout_of_inner(target, visiting)?;
        self.entries.get(&target).cloned().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("type {:?} is not an entry", type_id),
            )
        })
    }

    fn shell_layout_inner(
        &mut self,
        type_id: LoweredTypeId,
        visiting: &mut HashSet<LoweredTypeId>,
    ) -> BackendResult<ShellLayout> {
        if let Some(cached) = self.shells.get(&type_id) {
            return Ok(cached.clone());
        }
        let target = self.resolve_type_id(type_id)?;
        if let Some(cached) = self.shells.get(&target) {
            return Ok(cached.clone());
        }
        let _ = self.layout_of_inner(target, visiting)?;
        self.shells.get(&target).cloned().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("type {:?} is not an optional or error shell", type_id),
            )
        })
    }

    pub fn resolve_preserve_decl(
        &self,
        mut type_id: LoweredTypeId,
    ) -> BackendResult<LoweredTypeId> {
        let mut visited = HashSet::new();
        loop {
            if !visited.insert(type_id) {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("cyclic type reference involving {:?}", type_id),
                ));
            }
            match self.workspace.type_table().get(type_id) {
                Some(LoweredType::Named {
                    package,
                    symbol,
                    name,
                }) => {
                    let decl = self
                        .workspace
                        .package(package)
                        .and_then(|pkg| pkg.type_decls.get(symbol))
                        .ok_or_else(|| {
                            BackendError::new(
                                BackendErrorKind::InvalidInput,
                                format!("unresolved named type '{name}' ({:?})", type_id),
                            )
                        })?;
                    match decl.kind {
                        LoweredTypeDeclKind::Alias { target_type } => type_id = target_type,
                        LoweredTypeDeclKind::Record { .. } | LoweredTypeDeclKind::Entry { .. } => {
                            return Ok(type_id);
                        }
                    }
                }
                Some(_) => return Ok(type_id),
                None => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("lowered type {:?} is missing from the type table", type_id),
                    ));
                }
            }
        }
    }

    fn compute_record_layout(
        &mut self,
        ordered_fields: &[LoweredFieldLayout],
        visiting: &mut HashSet<LoweredTypeId>,
    ) -> BackendResult<RecordLayout> {
        let mut offset = 0u64;
        let mut max_align = 1u64;
        let mut fields = Vec::with_capacity(ordered_fields.len());

        for field in ordered_fields {
            let layout = self.layout_of_inner(field.type_id, visiting)?;
            let field_align = layout.align.max(1);
            offset = checked_align_up(offset, field_align).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "record layout offset overflow",
                )
            })?;
            max_align = max_align.max(field_align);
            fields.push(FieldOffset {
                name: field.name.clone(),
                offset,
                type_id: field.type_id,
                layout,
            });
            offset = offset.checked_add(layout.size).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "record layout size overflow",
                )
            })?;
        }

        let size = checked_align_up(offset, max_align).ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                "record layout size overflow",
            )
        })?;
        Ok(RecordLayout {
            size,
            align: max_align,
            fields,
        })
    }

    /// The discriminant of an entry's default variant: the first without a
    /// payload, else the first whose payload does not hold the entry again.
    fn default_discriminant(
        &self,
        entry: LoweredTypeId,
        variants: &[LoweredVariantLayout],
    ) -> BackendResult<i64> {
        if let Some(plain) = variants.iter().find(|v| v.payload_type.is_none()) {
            return Ok(plain.discriminant);
        }
        let entry = self.resolve_type_id(entry)?;
        for variant in variants {
            if let Some(payload) = variant.payload_type {
                if !self.default_holds(payload, entry, &mut HashSet::new())? {
                    return Ok(variant.discriminant);
                }
            }
        }
        Ok(variants.first().map_or(0, |v| v.discriminant))
    }

    /// Whether the default value of `type_id` contains a value of `target`.
    fn default_holds(
        &self,
        type_id: LoweredTypeId,
        target: LoweredTypeId,
        seen: &mut HashSet<LoweredTypeId>,
    ) -> BackendResult<bool> {
        let resolved = self.resolve_type_id(type_id)?;
        if resolved == target {
            return Ok(true);
        }
        if !seen.insert(resolved) {
            return Ok(false);
        }
        match self.workspace.type_table().get(resolved) {
            Some(
                LoweredType::Owned { inner }
                | LoweredType::Pointer {
                    target: inner,
                    weak: false,
                    raw: false,
                    ..
                }
                | LoweredType::Array {
                    element_type: inner,
                    size: Some(1..),
                },
            ) => self.default_holds(*inner, target, seen),
            Some(LoweredType::Record { fields, .. }) => {
                for field in fields.values() {
                    if self.default_holds(*field, target, seen)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Some(LoweredType::Entry { variants, .. }) if !variants.is_empty() => {
                for payload in variants.values() {
                    match payload {
                        Some(payload) if self.default_holds(*payload, target, seen)? => {}
                        _ => return Ok(false),
                    }
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Whether the default value of `type_id` owns memory, so that zeroed storage
    /// is not that value.
    pub fn default_allocates(&mut self, type_id: LoweredTypeId) -> BackendResult<bool> {
        self.default_allocates_inner(type_id, &mut HashSet::new())
    }

    fn default_allocates_inner(
        &mut self,
        type_id: LoweredTypeId,
        seen: &mut HashSet<LoweredTypeId>,
    ) -> BackendResult<bool> {
        let resolved = self.resolve_type_id(type_id)?;
        if !seen.insert(resolved) {
            return Ok(false);
        }
        if matches!(
            self.workspace.type_table().get(resolved),
            Some(
                LoweredType::Owned { .. }
                    | LoweredType::Pointer {
                        weak: false,
                        raw: false,
                        ..
                    }
            )
        ) {
            return Ok(true);
        }
        for part in self.default_parts(type_id)? {
            if self.default_allocates_inner(part, seen)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The types of the values that the default value of `type_id` holds.
    fn default_parts(&mut self, type_id: LoweredTypeId) -> BackendResult<Vec<LoweredTypeId>> {
        let resolved = self.resolve_type_id(type_id)?;
        Ok(match self.workspace.type_table().get(resolved) {
            Some(
                LoweredType::Owned { inner }
                | LoweredType::Pointer {
                    target: inner,
                    weak: false,
                    raw: false,
                    ..
                }
                | LoweredType::Array {
                    element_type: inner,
                    size: Some(1..),
                },
            ) => vec![*inner],
            Some(LoweredType::Record { fields, .. }) => fields.values().copied().collect(),
            Some(LoweredType::Entry { .. }) => {
                let variants = self.entry_layout(type_id)?.variants;
                let default = variants.iter().find(|variant| variant.tag == 0);
                default.and_then(|v| v.payload_type).into_iter().collect()
            }
            _ => Vec::new(),
        })
    }

    /// Rejects a type whose default value would hold another one of its own.
    pub fn check_default_ends(&mut self, type_id: LoweredTypeId) -> BackendResult<()> {
        self.check_default_ends_inner(type_id, &mut HashSet::new(), &mut HashSet::new())
    }

    fn check_default_ends_inner(
        &mut self,
        type_id: LoweredTypeId,
        open: &mut HashSet<LoweredTypeId>,
        ended: &mut HashSet<LoweredTypeId>,
    ) -> BackendResult<()> {
        let resolved = self.resolve_type_id(type_id)?;
        if ended.contains(&resolved) {
            return Ok(());
        }
        if !open.insert(resolved) {
            let name = self
                .record_name_of(type_id)
                .or_else(|| self.entry_name_of(type_id))
                .unwrap_or("a recursive type");
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!("storage is read before it is set, and the default value of '{name}' never ends"),
            ));
        }
        for part in self.default_parts(type_id)? {
            self.check_default_ends_inner(part, open, ended)?;
        }
        open.remove(&resolved);
        ended.insert(resolved);
        Ok(())
    }

    fn compute_entry_layout(
        &mut self,
        entry: LoweredTypeId,
        ordered_variants: &[LoweredVariantLayout],
        visiting: &mut HashSet<LoweredTypeId>,
    ) -> BackendResult<EntryLayout> {
        let default = self.default_discriminant(entry, ordered_variants)?;
        let mut max_payload_size = 0u64;
        let mut max_payload_align = 1u64;
        let mut raw_variants = Vec::with_capacity(ordered_variants.len());

        for variant in ordered_variants {
            let payload_layout = match variant.payload_type {
                Some(payload_ty) => {
                    let layout = self.layout_of_inner(payload_ty, visiting)?;
                    max_payload_size = max_payload_size.max(layout.size);
                    max_payload_align = max_payload_align.max(layout.align.max(1));
                    Some(layout)
                }
                None => None,
            };
            raw_variants.push((variant, payload_layout));
        }

        let align = 8u64.max(max_payload_align);
        let payload_offset = checked_align_up(8, max_payload_align).ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "entry layout size overflow")
        })?;
        let raw_size = payload_offset
            .checked_add(max_payload_size)
            .ok_or_else(|| {
                BackendError::new(BackendErrorKind::InvalidInput, "entry layout size overflow")
            })?;
        let size = checked_align_up(raw_size, align).ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "entry layout size overflow")
        })?;

        let variants = raw_variants
            .into_iter()
            .map(|(variant, payload_layout)| EntryVariantLayout {
                name: variant.name.clone(),
                tag: match variant.discriminant {
                    0 => default,
                    own if own == default => 0,
                    own => own,
                },
                discriminant: variant.discriminant,
                payload_offset,
                payload_type: variant.payload_type,
                payload_layout,
            })
            .collect();

        Ok(EntryLayout {
            size,
            align,
            tag_offset: 0,
            payload_offset,
            variants,
        })
    }

    fn compute_shell_layout(
        &mut self,
        inner: Option<LoweredTypeId>,
        visiting: &mut HashSet<LoweredTypeId>,
    ) -> BackendResult<ShellLayout> {
        match inner {
            Some(inner_ty) => {
                let payload = self.layout_of_inner(inner_ty, visiting)?;
                let align = payload.align.max(1);
                let payload_offset = checked_align_up(1, align).ok_or_else(|| {
                    BackendError::new(BackendErrorKind::InvalidInput, "shell layout size overflow")
                })?;
                let raw_size = payload_offset.checked_add(payload.size).ok_or_else(|| {
                    BackendError::new(BackendErrorKind::InvalidInput, "shell layout size overflow")
                })?;
                let size = checked_align_up(raw_size, align).ok_or_else(|| {
                    BackendError::new(BackendErrorKind::InvalidInput, "shell layout size overflow")
                })?;
                Ok(ShellLayout {
                    size,
                    align,
                    payload_offset,
                    payload_layout: Some(payload),
                })
            }
            None => Ok(ShellLayout {
                size: 1,
                align: 1,
                payload_offset: 1,
                payload_layout: None,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        align_up, LayoutCache, ParamLoc, ReturnLoc, TypeLayout, ValueClass, CALLEE_SAVED_BYTES,
    };
    use crate::testing::package_identity;
    use fol_lower::{
        LoweredBlockId, LoweredBuiltinType, LoweredFieldLayout, LoweredInstr, LoweredInstrId,
        LoweredInstrKind, LoweredLocal, LoweredLocalId, LoweredPackage, LoweredPackageId,
        LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId, LoweredRoutineType,
        LoweredSourceMap, LoweredType, LoweredTypeDecl, LoweredTypeDeclKind, LoweredTypeId,
        LoweredTypeTable, LoweredVariantLayout, LoweredWorkspace,
    };
    use fol_resolver::{PackageSourceKind, SourceUnitId, SymbolId};
    use fol_types::{CharEncoding, FloatWidth, IntWidth};
    use std::collections::BTreeMap;

    fn empty_workspace_with_table(
        table: LoweredTypeTable,
        type_decls: BTreeMap<SymbolId, LoweredTypeDecl>,
    ) -> LoweredWorkspace {
        let entry_id = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
        pkg.type_decls = type_decls;
        let mut packages = BTreeMap::new();
        packages.insert(entry_id.clone(), pkg);
        let bool_ty = table
            .find(&LoweredType::Builtin(LoweredBuiltinType::Bool))
            .unwrap_or(LoweredTypeId(0));
        LoweredWorkspace::new(
            entry_id,
            packages,
            Vec::new(),
            table,
            LoweredSourceMap::new(),
            LoweredRecoverableAbi::v1(bool_ty),
        )
    }

    #[test]
    fn primitive_and_builtin_layouts_match_spec() {
        let mut table = LoweredTypeTable::new();
        let t_never = table.intern_builtin(LoweredBuiltinType::Never);
        let t_bool = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_i8 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I8));
        let t_u16 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::U16));
        let t_i32 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I32));
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_uarch = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::UArch));
        let t_i128 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I128));
        let t_f32 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F32));
        let t_f64 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F64));
        let t_chr = table.intern_builtin(LoweredBuiltinType::Char(CharEncoding::Utf32));
        let t_str = table.intern_builtin(LoweredBuiltinType::Str);
        let t_owned_str = table.intern(LoweredType::Owned { inner: t_str });
        let t_bor = table.intern(LoweredType::Borrowed {
            inner: t_str,
            mutable: false,
        });
        let t_ptr = table.intern(LoweredType::Pointer {
            target: t_i64,
            shared: true,
            weak: false,
            sync: false,
            raw: false,
            mutable: false,
        });
        let t_vec = table.intern(LoweredType::Vector {
            element_type: t_i64,
        });
        let t_seq = table.intern(LoweredType::Sequence { element_type: t_i8 });
        let t_fn = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![t_i64],
            return_type: Some(t_i64),
            error_type: None,
        }));

        let ws = empty_workspace_with_table(table, BTreeMap::new());
        let mut cache = LayoutCache::new(&ws);

        assert_eq!(cache.layout_of(t_never).unwrap(), TypeLayout::ZERO);
        assert_eq!(
            cache.layout_of(t_bool).unwrap(),
            TypeLayout {
                size: 1,
                align: 1,
                class: ValueClass::Bool,
            }
        );
        assert_eq!(
            cache.layout_of(t_i8).unwrap(),
            TypeLayout {
                size: 1,
                align: 1,
                class: ValueClass::Int {
                    bits: 8,
                    signed: true
                },
            }
        );
        assert_eq!(
            cache.layout_of(t_u16).unwrap(),
            TypeLayout {
                size: 2,
                align: 2,
                class: ValueClass::Int {
                    bits: 16,
                    signed: false
                },
            }
        );
        assert_eq!(
            cache.layout_of(t_i32).unwrap(),
            TypeLayout {
                size: 4,
                align: 4,
                class: ValueClass::Int {
                    bits: 32,
                    signed: true
                },
            }
        );
        assert_eq!(
            cache.layout_of(t_i64).unwrap(),
            TypeLayout {
                size: 8,
                align: 8,
                class: ValueClass::Int {
                    bits: 64,
                    signed: true
                },
            }
        );
        assert_eq!(
            cache.layout_of(t_uarch).unwrap(),
            TypeLayout {
                size: 8,
                align: 8,
                class: ValueClass::Int {
                    bits: 64,
                    signed: false
                },
            }
        );
        assert_eq!(
            cache.layout_of(t_i128).unwrap(),
            TypeLayout {
                size: 16,
                align: 16,
                class: ValueClass::Aggregate,
            }
        );
        assert_eq!(
            cache.layout_of(t_f32).unwrap(),
            TypeLayout {
                size: 4,
                align: 4,
                class: ValueClass::Float { bits: 32 },
            }
        );
        assert_eq!(
            cache.layout_of(t_f64).unwrap(),
            TypeLayout {
                size: 8,
                align: 8,
                class: ValueClass::Float { bits: 64 },
            }
        );
        assert_eq!(
            cache.layout_of(t_chr).unwrap(),
            TypeLayout {
                size: 4,
                align: 4,
                class: ValueClass::Char,
            }
        );
        assert_eq!(
            cache.layout_of(t_str).unwrap(),
            TypeLayout {
                size: 16,
                align: 8,
                class: ValueClass::Aggregate,
            }
        );
        assert_eq!(
            cache.layout_of(t_owned_str).unwrap(),
            TypeLayout {
                size: 8,
                align: 8,
                class: ValueClass::Ptr,
            }
        );
        assert_eq!(
            cache.layout_of(t_bor).unwrap(),
            TypeLayout {
                size: 8,
                align: 8,
                class: ValueClass::Ptr,
            }
        );
        assert_eq!(
            cache.layout_of(t_ptr).unwrap(),
            TypeLayout {
                size: 8,
                align: 8,
                class: ValueClass::Ptr,
            }
        );
        assert_eq!(
            cache.layout_of(t_vec).unwrap(),
            TypeLayout {
                size: 24,
                align: 8,
                class: ValueClass::Aggregate,
            }
        );
        assert_eq!(
            cache.layout_of(t_seq).unwrap(),
            TypeLayout {
                size: 24,
                align: 8,
                class: ValueClass::Aggregate,
            }
        );
        assert_eq!(
            cache.layout_of(t_fn).unwrap(),
            TypeLayout {
                size: 16,
                align: 8,
                class: ValueClass::Aggregate,
            }
        );
    }

    #[test]
    fn record_layout_preserves_declaration_order_and_padding() {
        let mut table = LoweredTypeTable::new();
        let t_bool = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_u16 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::U16));

        // BTreeMap order would be (a_flag, b_val, z_short); declaration order is (z_short, b_val, a_flag).
        let rec_ty = table.intern(LoweredType::Record {
            fields: BTreeMap::from([
                ("a_flag".to_string(), t_bool),
                ("b_val".to_string(), t_i64),
                ("z_short".to_string(), t_u16),
            ]),
            finalized: false,
            nominal: Some("app::Packet".to_string()),
        });
        let arr_ty = table.intern(LoweredType::Array {
            element_type: rec_ty,
            size: Some(3),
        });

        let mut decls = BTreeMap::new();
        decls.insert(
            SymbolId(1),
            LoweredTypeDecl {
                symbol_id: SymbolId(1),
                source_unit_id: SourceUnitId(0),
                name: "Packet".to_string(),
                runtime_type: rec_ty,
                kind: LoweredTypeDeclKind::Record {
                    fields: vec![
                        LoweredFieldLayout {
                            name: "z_short".to_string(),
                            type_id: t_u16,
                        },
                        LoweredFieldLayout {
                            name: "b_val".to_string(),
                            type_id: t_i64,
                        },
                        LoweredFieldLayout {
                            name: "a_flag".to_string(),
                            type_id: t_bool,
                        },
                    ],
                },
            },
        );

        let ws = empty_workspace_with_table(table, decls);
        let mut cache = LayoutCache::new(&ws);
        let layout = cache.record_layout(rec_ty).unwrap();

        assert_eq!(layout.align, 8);
        assert_eq!(layout.size, 24);
        assert_eq!(layout.fields[0].name, "z_short");
        assert_eq!(layout.fields[0].offset, 0);
        assert_eq!(layout.fields[1].name, "b_val");
        assert_eq!(layout.fields[1].offset, 8);
        assert_eq!(layout.fields[2].name, "a_flag");
        assert_eq!(layout.fields[2].offset, 16);

        let arr_layout = cache.layout_of(arr_ty).unwrap();
        assert_eq!(arr_layout.size, 72);
        assert_eq!(arr_layout.align, 8);
        assert_eq!(arr_layout.class, ValueClass::Aggregate);
    }

    #[test]
    fn entry_shell_recover_and_named_alias_layouts_are_exact() {
        let mut table = LoweredTypeTable::new();
        let entry_pkg = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let t_bool = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_str = table.intern_builtin(LoweredBuiltinType::Str);

        let ent_ty = table.intern(LoweredType::Entry {
            finalized: false,
            nominal: None,
            variants: BTreeMap::from([
                ("EMPTY".to_string(), None),
                ("NUM".to_string(), Some(t_i64)),
                ("TEXT".to_string(), Some(t_str)),
            ]),
        });
        let alias_ty = table.intern(LoweredType::Named {
            package: entry_pkg.clone(),
            symbol: SymbolId(2),
            name: "AliasEnt".to_string(),
        });
        let opt_i64 = table.intern(LoweredType::Optional { inner: t_i64 });
        let opt_bool = table.intern(LoweredType::Optional { inner: t_bool });
        let err_unit = table.intern(LoweredType::Error { inner: None });
        let err_str = table.intern(LoweredType::Error { inner: Some(t_str) });

        let mut decls = BTreeMap::new();
        decls.insert(
            SymbolId(1),
            LoweredTypeDecl {
                symbol_id: SymbolId(1),
                source_unit_id: SourceUnitId(0),
                name: "Token".to_string(),
                runtime_type: ent_ty,
                kind: LoweredTypeDeclKind::Entry {
                    variants: vec![
                        LoweredVariantLayout {
                            name: "TEXT".to_string(),
                            payload_type: Some(t_str),
                            discriminant: 100,
                            explicit: true,
                        },
                        LoweredVariantLayout {
                            name: "EMPTY".to_string(),
                            payload_type: None,
                            discriminant: 200,
                            explicit: true,
                        },
                        LoweredVariantLayout {
                            name: "NUM".to_string(),
                            payload_type: Some(t_i64),
                            discriminant: 300,
                            explicit: true,
                        },
                    ],
                },
            },
        );
        decls.insert(
            SymbolId(2),
            LoweredTypeDecl {
                symbol_id: SymbolId(2),
                source_unit_id: SourceUnitId(0),
                name: "AliasEnt".to_string(),
                runtime_type: ent_ty,
                kind: LoweredTypeDeclKind::Alias {
                    target_type: ent_ty,
                },
            },
        );

        let ws = empty_workspace_with_table(table, decls);
        let mut cache = LayoutCache::new(&ws);

        let ent = cache.entry_layout(alias_ty).unwrap();
        assert_eq!(ent.tag_offset, 0);
        assert_eq!(ent.payload_offset, 8);
        assert_eq!(ent.align, 8);
        assert_eq!(ent.size, 24);
        assert_eq!(ent.variants[0].name, "TEXT");
        assert_eq!(ent.variants[0].discriminant, 100);
        assert_eq!(ent.variants[1].name, "EMPTY");
        assert_eq!(ent.variants[1].discriminant, 200);
        assert_eq!(ent.variants[2].name, "NUM");
        assert_eq!(ent.variants[2].discriminant, 300);

        let s_opt_i64 = cache.shell_layout(opt_i64).unwrap();
        assert_eq!(s_opt_i64.size, 16);
        assert_eq!(s_opt_i64.align, 8);
        assert_eq!(s_opt_i64.payload_offset, 8);

        let s_opt_bool = cache.shell_layout(opt_bool).unwrap();
        assert_eq!(s_opt_bool.size, 2);
        assert_eq!(s_opt_bool.align, 1);
        assert_eq!(s_opt_bool.payload_offset, 1);

        let s_err_unit = cache.shell_layout(err_unit).unwrap();
        assert_eq!(s_err_unit.size, 1);
        assert_eq!(s_err_unit.align, 1);

        let s_err_str = cache.shell_layout(err_str).unwrap();
        assert_eq!(s_err_str.size, 24);
        assert_eq!(s_err_str.align, 8);
        assert_eq!(s_err_str.payload_offset, 8);

        let rec_int_str = cache.recover_layout(Some(t_i64), t_str).unwrap();
        assert_eq!(rec_int_str.size, 24);
        assert_eq!(rec_int_str.align, 8);
        assert_eq!(rec_int_str.payload_offset, 8);

        let rec_void_int = cache.recover_layout(None, t_i64).unwrap();
        assert_eq!(rec_void_int.size, 16);
        assert_eq!(rec_void_int.align, 8);
        assert_eq!(rec_void_int.payload_offset, 8);
    }

    #[test]
    fn named_alias_cycle_is_rejected_cleanly() {
        let mut table = LoweredTypeTable::new();
        let entry_pkg = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let a = table.intern(LoweredType::Named {
            package: entry_pkg.clone(),
            symbol: SymbolId(1),
            name: "A".to_string(),
        });
        let b = table.intern(LoweredType::Named {
            package: entry_pkg,
            symbol: SymbolId(2),
            name: "B".to_string(),
        });
        let mut decls = BTreeMap::new();
        decls.insert(
            SymbolId(1),
            LoweredTypeDecl {
                symbol_id: SymbolId(1),
                source_unit_id: SourceUnitId(0),
                name: "A".to_string(),
                runtime_type: b,
                kind: LoweredTypeDeclKind::Alias { target_type: b },
            },
        );
        decls.insert(
            SymbolId(2),
            LoweredTypeDecl {
                symbol_id: SymbolId(2),
                source_unit_id: SourceUnitId(0),
                name: "B".to_string(),
                runtime_type: a,
                kind: LoweredTypeDeclKind::Alias { target_type: a },
            },
        );
        let ws = empty_workspace_with_table(table, decls);
        let mut cache = LayoutCache::new(&ws);
        assert!(cache.layout_of(a).is_err());
    }

    #[test]
    fn recursive_record_through_pointer_has_finite_layout() {
        let mut table = LoweredTypeTable::new();
        let entry_pkg = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_named_node = table.intern(LoweredType::Named {
            package: entry_pkg,
            symbol: SymbolId(5),
            name: "Node".to_string(),
        });
        let t_ptr_node = table.intern(LoweredType::Pointer {
            target: t_named_node,
            shared: false,
            weak: false,
            sync: false,
            raw: false,
            mutable: true,
        });
        let t_opt_ptr = table.intern(LoweredType::Optional { inner: t_ptr_node });
        let t_node_rec = table.intern(LoweredType::Record {
            fields: BTreeMap::from([("val".to_string(), t_i64), ("next".to_string(), t_opt_ptr)]),
            finalized: false,
            nominal: Some("app::Node".to_string()),
        });
        let mut decls = BTreeMap::new();
        decls.insert(
            SymbolId(5),
            LoweredTypeDecl {
                symbol_id: SymbolId(5),
                source_unit_id: SourceUnitId(0),
                name: "Node".to_string(),
                runtime_type: t_node_rec,
                kind: LoweredTypeDeclKind::Record {
                    fields: vec![
                        LoweredFieldLayout {
                            name: "val".to_string(),
                            type_id: t_i64,
                        },
                        LoweredFieldLayout {
                            name: "next".to_string(),
                            type_id: t_opt_ptr,
                        },
                    ],
                },
            },
        );
        let ws = empty_workspace_with_table(table, decls);
        let mut cache = LayoutCache::new(&ws);
        let rec = cache.record_layout(t_named_node).unwrap();
        assert_eq!(rec.size, 24);
        assert_eq!(rec.align, 8);
        assert_eq!(rec.field("val").unwrap().offset, 0);
        assert_eq!(rec.field("next").unwrap().offset, 8);
    }

    #[test]
    fn routine_abi_and_frame_layout_enforce_alignment_and_sret_rules() {
        let mut table = LoweredTypeTable::new();
        let t_bool = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_f64 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F64));
        let t_str = table.intern_builtin(LoweredBuiltinType::Str);

        let sig_sret = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![t_i64, t_f64, t_str, t_i64, t_i64, t_i64, t_i64],
            return_type: Some(t_i64),
            error_type: Some(t_str),
        }));

        let ws = empty_workspace_with_table(table, BTreeMap::new());
        let mut cache = LayoutCache::new(&ws);

        let mut routine = LoweredRoutine::new(LoweredRoutineId(0), "work", LoweredBlockId(0));
        routine.signature = Some(sig_sret);
        let l_bool = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(t_bool),
            name: Some("flag".to_string()),
        });
        let l_i64 = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(t_i64),
            name: Some("count".to_string()),
        });
        let l_rec = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(t_i64),
            name: Some("res".to_string()),
        });
        let _ = routine.instructions.push(LoweredInstr {
            id: LoweredInstrId(0),
            result: Some(l_rec),
            kind: LoweredInstrKind::Call {
                callee: LoweredRoutineId(0),
                args: Vec::new(),
                error_type: Some(t_str),
            },
        });

        let frame = cache.frame_layout(&routine).unwrap();

        assert!(frame.abi.has_sret);
        assert_eq!(frame.abi.return_loc, ReturnLoc::Sret);
        assert_eq!(frame.abi.params.len(), 7);
        assert_eq!(frame.abi.params[0].loc, ParamLoc::RegGpr(1));
        assert!(!frame.abi.params[0].by_ptr);
        assert_eq!(frame.abi.params[1].loc, ParamLoc::RegXmm(0));
        assert_eq!(frame.abi.params[2].loc, ParamLoc::RegGpr(2));
        assert!(frame.abi.params[2].by_ptr);
        assert_eq!(frame.abi.params[3].loc, ParamLoc::RegGpr(3));
        assert_eq!(frame.abi.params[4].loc, ParamLoc::RegGpr(4));
        assert_eq!(frame.abi.params[5].loc, ParamLoc::RegGpr(5));
        assert_eq!(frame.abi.params[6].loc, ParamLoc::StackArg(16));
        assert_eq!(frame.abi.stack_arg_bytes, 8);

        assert_eq!(frame.frame_size % 16, 0);
        let off_bool = frame.local_offsets[&l_bool];
        let off_i64 = frame.local_offsets[&l_i64];
        let off_rec = frame.local_offsets[&l_rec];
        assert!(off_bool < -(CALLEE_SAVED_BYTES as i64));
        assert_eq!((-off_i64) % 8, 0);
        assert_eq!((-off_rec) % 8, 0);
        assert!(off_i64 + 8 <= off_bool);
        assert!(off_rec + 24 <= off_i64);
        assert!(off_rec >= -((CALLEE_SAVED_BYTES + frame.frame_size) as i64));
        assert_eq!(align_up(17, 16), 32);
        assert_eq!(super::checked_align_up(u64::MAX, 16), None);
    }

    #[test]
    fn zero_sized_param_uses_param_loc_none_and_preserves_registers() {
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_never = table.intern_builtin(LoweredBuiltinType::Never);
        let t_empty_rec = table.intern(LoweredType::Record {
            fields: BTreeMap::new(),
            finalized: false,
            nominal: Some("app::Empty".to_string()),
        });
        let sig = LoweredRoutineType {
            params: vec![t_empty_rec, t_i64, t_never, t_i64],
            return_type: Some(t_empty_rec),
            error_type: None,
        };
        let ws = empty_workspace_with_table(table, BTreeMap::new());
        let mut cache = LayoutCache::new(&ws);
        let abi = cache.signature_abi(None, &sig).unwrap();

        assert!(!abi.has_sret);
        assert_eq!(abi.return_loc, ReturnLoc::Void);
        assert_eq!(abi.params[0].loc, ParamLoc::None);
        assert!(!abi.params[0].by_ptr);
        assert_eq!(abi.params[1].loc, ParamLoc::RegGpr(0));
        assert_eq!(abi.params[2].loc, ParamLoc::None);
        assert_eq!(abi.params[3].loc, ParamLoc::RegGpr(1));
        assert_eq!(abi.stack_arg_bytes, 0);
    }

    #[test]
    fn aapcs64_abi_uses_eight_gprs_x8_sret_eight_fp_regs_and_16b_frame_alignment() {
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_f64 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F64));
        let t_bool = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_rec = table.intern(LoweredType::Record {
            fields: BTreeMap::from([("a".to_string(), t_i64), ("b".to_string(), t_i64)]),
            finalized: false,
            nominal: Some("app::Pair".to_string()),
        });

        // 10 GPR args + sret return: x8 holds sret, so x0..x7 hold args 0..7 and stack holds 8..9.
        let sig_gpr = LoweredRoutineType {
            params: vec![
                t_i64, t_i64, t_i64, t_i64, t_i64, t_i64, t_i64, t_i64, t_i64, t_i64,
            ],
            return_type: Some(t_rec),
            error_type: None,
        };
        let ws = empty_workspace_with_table(table.clone(), BTreeMap::new());
        let mut cache = LayoutCache::new_for_arch(&ws, fol_types::TargetArch::Aarch64);
        assert_eq!(cache.arch(), fol_types::TargetArch::Aarch64);

        let abi_gpr = cache.signature_abi(None, &sig_gpr).unwrap();
        assert!(abi_gpr.has_sret);
        assert_eq!(abi_gpr.return_loc, ReturnLoc::Sret);
        for i in 0..8 {
            assert_eq!(abi_gpr.params[i].loc, ParamLoc::RegGpr(i as u8));
        }
        assert_eq!(abi_gpr.params[8].loc, ParamLoc::StackArg(16));
        assert_eq!(abi_gpr.params[9].loc, ParamLoc::StackArg(24));
        assert_eq!(abi_gpr.stack_arg_bytes, 16);

        // 10 FP args: d0..d7 hold args 0..7 and stack holds 8..9 at +16, +24.
        let sig_fp = LoweredRoutineType {
            params: vec![
                t_f64, t_f64, t_f64, t_f64, t_f64, t_f64, t_f64, t_f64, t_f64, t_f64,
            ],
            return_type: Some(t_f64),
            error_type: None,
        };
        let abi_fp = cache.signature_abi(None, &sig_fp).unwrap();
        assert!(!abi_fp.has_sret);
        assert_eq!(abi_fp.return_loc, ReturnLoc::Xmm0);
        for i in 0..8 {
            assert_eq!(abi_fp.params[i].loc, ParamLoc::RegXmm(i as u8));
        }
        assert_eq!(abi_fp.params[8].loc, ParamLoc::StackArg(16));
        assert_eq!(abi_fp.params[9].loc, ParamLoc::StackArg(24));
        assert_eq!(abi_fp.stack_arg_bytes, 16);

        // Frame alignment check on AArch64.
        let sig_id = table.intern(LoweredType::Routine(sig_gpr));
        let ws2 = empty_workspace_with_table(table, BTreeMap::new());
        let mut cache2 = LayoutCache::new_for_arch(&ws2, fol_types::TargetArch::Aarch64);
        let mut routine = LoweredRoutine::new(LoweredRoutineId(0), "arm_fn", LoweredBlockId(0));
        routine.signature = Some(sig_id);
        let l0 = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(t_bool),
            name: Some("flag".to_string()),
        });
        let frame = cache2.frame_layout(&routine).unwrap();
        assert_eq!(frame.frame_size % 16, 0);
        assert!(frame.local_offsets[&l0] < -(CALLEE_SAVED_BYTES as i64));
    }

    #[test]
    fn lp64d_abi_uses_a0_sret_eight_gprs_eight_fp_regs_and_16b_frame_alignment() {
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_f64 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F64));
        let t_bool = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_rec = table.intern(LoweredType::Record {
            fields: BTreeMap::from([("a".to_string(), t_i64), ("b".to_string(), t_i64)]),
            finalized: false,
            nominal: Some("app::Pair".to_string()),
        });

        // 10 GPR args + sret: a0 holds sret, a1..a7 hold args 0..6, stack holds 7..9 at +0/+8/+16.
        let sig_sret = LoweredRoutineType {
            params: vec![
                t_i64, t_i64, t_i64, t_i64, t_i64, t_i64, t_i64, t_i64, t_i64, t_i64,
            ],
            return_type: Some(t_rec),
            error_type: None,
        };
        let ws = empty_workspace_with_table(table.clone(), BTreeMap::new());
        let mut cache = LayoutCache::new_for_arch(&ws, fol_types::TargetArch::Riscv64Gc);
        assert_eq!(cache.arch(), fol_types::TargetArch::Riscv64Gc);

        let abi_sret = cache.signature_abi(None, &sig_sret).unwrap();
        assert!(abi_sret.has_sret);
        assert_eq!(abi_sret.return_loc, ReturnLoc::Sret);
        for i in 0..7 {
            assert_eq!(abi_sret.params[i].loc, ParamLoc::RegGpr((i + 1) as u8));
        }
        assert_eq!(abi_sret.params[7].loc, ParamLoc::StackArg(0));
        assert_eq!(abi_sret.params[8].loc, ParamLoc::StackArg(8));
        assert_eq!(abi_sret.params[9].loc, ParamLoc::StackArg(16));
        assert_eq!(abi_sret.stack_arg_bytes, 24);

        // 9 GPR args without sret: a0..a7 hold args 0..7, 9th spills to stack +0.
        let sig_no_sret = LoweredRoutineType {
            params: vec![
                t_i64, t_i64, t_i64, t_i64, t_i64, t_i64, t_i64, t_i64, t_i64,
            ],
            return_type: Some(t_i64),
            error_type: None,
        };
        let abi_no_sret = cache.signature_abi(None, &sig_no_sret).unwrap();
        assert!(!abi_no_sret.has_sret);
        assert_eq!(abi_no_sret.return_loc, ReturnLoc::GprRax);
        for i in 0..8 {
            assert_eq!(abi_no_sret.params[i].loc, ParamLoc::RegGpr(i as u8));
        }
        assert_eq!(abi_no_sret.params[8].loc, ParamLoc::StackArg(0));
        assert_eq!(abi_no_sret.stack_arg_bytes, 8);

        // 10 FP args: fa0..fa7 hold args 0..7, stack holds 8..9 at +0, +8.
        let sig_fp = LoweredRoutineType {
            params: vec![
                t_f64, t_f64, t_f64, t_f64, t_f64, t_f64, t_f64, t_f64, t_f64, t_f64,
            ],
            return_type: Some(t_f64),
            error_type: None,
        };
        let abi_fp = cache.signature_abi(None, &sig_fp).unwrap();
        assert!(!abi_fp.has_sret);
        assert_eq!(abi_fp.return_loc, ReturnLoc::Xmm0);
        for i in 0..8 {
            assert_eq!(abi_fp.params[i].loc, ParamLoc::RegXmm(i as u8));
        }
        assert_eq!(abi_fp.params[8].loc, ParamLoc::StackArg(0));
        assert_eq!(abi_fp.params[9].loc, ParamLoc::StackArg(8));
        assert_eq!(abi_fp.stack_arg_bytes, 16);

        // Frame alignment check on RISC-V 64 (callee-saved area = 32 bytes).
        let sig_id = table.intern(LoweredType::Routine(sig_sret));
        let ws2 = empty_workspace_with_table(table, BTreeMap::new());
        let mut cache2 = LayoutCache::new_for_arch(&ws2, fol_types::TargetArch::Riscv64Gc);
        let mut routine = LoweredRoutine::new(LoweredRoutineId(0), "rv_fn", LoweredBlockId(0));
        routine.signature = Some(sig_id);
        let l0 = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(t_bool),
            name: Some("flag".to_string()),
        });
        let frame = cache2.frame_layout(&routine).unwrap();
        assert_eq!(frame.frame_size % 16, 0);
        assert!(frame.local_offsets[&l0] < -32);
    }

    #[test]
    fn wasm32_pointer_and_routine_layouts_use_32bit_addresses() {
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_arch = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::Arch));
        let t_uarch = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::UArch));
        let t_bor = table.intern(LoweredType::Borrowed {
            inner: t_i64,
            mutable: false,
        });
        let t_ptr = table.intern(LoweredType::Pointer {
            target: t_i64,
            shared: false,
            weak: false,
            sync: false,
            raw: true,
            mutable: true,
        });
        let t_fn = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![t_i64],
            return_type: Some(t_i64),
            error_type: None,
        }));

        let ws = empty_workspace_with_table(table, BTreeMap::new());
        let mut cache = LayoutCache::new_for_arch(&ws, fol_types::TargetArch::Wasm32);
        assert_eq!(cache.arch(), fol_types::TargetArch::Wasm32);
        assert_eq!(
            cache.layout_of(t_i64).unwrap(),
            TypeLayout {
                size: 8,
                align: 8,
                class: ValueClass::Int {
                    bits: 64,
                    signed: true
                },
            }
        );
        assert_eq!(
            cache.layout_of(t_arch).unwrap(),
            TypeLayout {
                size: 4,
                align: 4,
                class: ValueClass::Int {
                    bits: 32,
                    signed: true
                },
            }
        );
        assert_eq!(
            cache.layout_of(t_uarch).unwrap(),
            TypeLayout {
                size: 4,
                align: 4,
                class: ValueClass::Int {
                    bits: 32,
                    signed: false
                },
            }
        );
        assert_eq!(
            cache.layout_of(t_bor).unwrap(),
            TypeLayout {
                size: 4,
                align: 4,
                class: ValueClass::Ptr,
            }
        );
        assert_eq!(
            cache.layout_of(t_ptr).unwrap(),
            TypeLayout {
                size: 4,
                align: 4,
                class: ValueClass::Ptr,
            }
        );
        assert_eq!(
            cache.layout_of(t_fn).unwrap(),
            TypeLayout {
                size: 8,
                align: 4,
                class: ValueClass::Aggregate,
            }
        );
    }
}
