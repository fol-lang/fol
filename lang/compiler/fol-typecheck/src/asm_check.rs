use crate::{
    BuiltinType, CheckedType, CheckedTypeId, TypecheckError, TypecheckErrorKind, TypedProgram,
};
use asma::diag::AsmaDiag;
use asma::ir::{
    AbiParam, AbiSignature, AbiType, Function, FunctionItem, Instruction, Operand, RegClass,
};
use asma::syntax::BodyParseContext;
use asma::target::{Arch, CallingConv};
use fol_parser::ast::{
    asm_options_abi, asm_options_allow_unsaved, AsmOption, AsmTargetArm, SyntaxOrigin,
};
use fol_types::{FloatWidth, IntWidth};
use std::collections::{BTreeMap, HashSet};

const _: () = assert!(
    asma::contract::ASMA_SCHEMA_VERSION == 1,
    "fol-typecheck expects asma contract schema version 1"
);

/// Maps a FOL checked parameter type to an `asma` ABI scalar or pointer type.
pub fn checked_param_to_asma_abi(typed: &TypedProgram, id: CheckedTypeId) -> Option<AbiType> {
    if let Some(CheckedType::Borrowed { inner, .. }) = typed.type_table().get(id) {
        return checked_borrowed_pointee_is_abi_safe(typed, *inner).then_some(AbiType::Ptr);
    }
    checked_type_to_asma_abi(typed, id)
}

pub(crate) fn checked_borrowed_pointee_is_abi_safe(
    typed: &TypedProgram,
    id: CheckedTypeId,
) -> bool {
    checked_borrowed_pointee_is_abi_safe_inner(typed, id, &mut HashSet::new())
}

fn checked_borrowed_pointee_is_abi_safe_inner(
    typed: &TypedProgram,
    id: CheckedTypeId,
    visiting: &mut HashSet<CheckedTypeId>,
) -> bool {
    if !visiting.insert(id) {
        return false;
    }
    let ok = match typed.type_table().get(id) {
        Some(CheckedType::Vector { element_type })
        | Some(CheckedType::Array { element_type, .. }) => {
            checked_type_to_asma_abi(typed, *element_type).is_some()
                || checked_record_is_abi_safe(typed, *element_type, visiting)
        }
        Some(CheckedType::Record { .. }) => checked_record_is_abi_safe(typed, id, visiting),
        Some(CheckedType::Declared { symbol, .. }) => {
            let Some(target) = typed.typed_symbol(*symbol).and_then(|s| s.declared_type) else {
                visiting.remove(&id);
                return false;
            };
            target != id && checked_borrowed_pointee_is_abi_safe_inner(typed, target, visiting)
        }
        _ => checked_type_to_asma_abi(typed, id).is_some(),
    };
    visiting.remove(&id);
    ok
}

fn checked_record_is_abi_safe(
    typed: &TypedProgram,
    id: CheckedTypeId,
    visiting: &mut HashSet<CheckedTypeId>,
) -> bool {
    match typed.type_table().get(id) {
        Some(CheckedType::Record { fields }) => fields.values().all(|ft| {
            checked_type_to_asma_abi(typed, *ft).is_some()
                || (visiting.insert(*ft) && {
                    let res = checked_record_is_abi_safe(typed, *ft, visiting);
                    visiting.remove(ft);
                    res
                })
        }),
        Some(CheckedType::Declared { symbol, .. }) => {
            let Some(target) = typed.typed_symbol(*symbol).and_then(|s| s.declared_type) else {
                return false;
            };
            if !visiting.insert(target) {
                return false;
            }
            let res = checked_record_is_abi_safe(typed, target, visiting);
            visiting.remove(&target);
            res
        }
        _ => false,
    }
}

/// Maps a FOL checked type to an `asma` ABI scalar/pointer type.
pub fn checked_type_to_asma_abi(typed: &TypedProgram, id: CheckedTypeId) -> Option<AbiType> {
    checked_type_to_asma_abi_inner(typed, id, &mut HashSet::new())
}

fn checked_type_to_asma_abi_inner(
    typed: &TypedProgram,
    id: CheckedTypeId,
    visiting: &mut HashSet<CheckedTypeId>,
) -> Option<AbiType> {
    if !visiting.insert(id) {
        return None;
    }
    let result = match typed.type_table().get(id)? {
        CheckedType::Builtin(BuiltinType::Bool) => Some(AbiType::Bool),
        CheckedType::Builtin(BuiltinType::Int(w)) => match w {
            IntWidth::I8 => Some(AbiType::I8),
            IntWidth::I16 => Some(AbiType::I16),
            IntWidth::I32 => Some(AbiType::I32),
            IntWidth::I64 | IntWidth::Arch => Some(AbiType::I64),
            IntWidth::U8 => Some(AbiType::U8),
            IntWidth::U16 => Some(AbiType::U16),
            IntWidth::U32 => Some(AbiType::U32),
            IntWidth::U64 | IntWidth::UArch => Some(AbiType::U64),
            IntWidth::I128 | IntWidth::U128 => None,
        },
        CheckedType::Builtin(BuiltinType::Float(w)) => Some(match w {
            FloatWidth::F32 => AbiType::F32,
            FloatWidth::F64 | FloatWidth::Arch => AbiType::F64,
        }),
        CheckedType::Pointer { .. } | CheckedType::ForeignHandle { .. } => Some(AbiType::Ptr),
        CheckedType::Declared { symbol, .. } => {
            let sym = typed.typed_symbol(*symbol)?;
            let target = sym.declared_type?;
            checked_type_to_asma_abi_inner(typed, target, visiting)
        }
        _ => None,
    };
    visiting.remove(&id);
    result
}

/// Computes C-ABI aligned `.sizeof(T)`, `.alignof(T)`, and `.offsetof(T, field)` constants
/// for every record type declared in `typed`.
pub fn collect_layout_constants(
    typed: &TypedProgram,
    resolved: &fol_resolver::ResolvedProgram,
) -> BTreeMap<String, i64> {
    collect_layout_constants_in_scope(typed, resolved, None)
}

fn symbol_namespace_prefix(
    resolved: &fol_resolver::ResolvedProgram,
    mut scope_id: fol_resolver::ScopeId,
) -> Option<String> {
    loop {
        let scope = resolved.scope(scope_id)?;
        if let fol_resolver::ScopeKind::NamespaceRoot { namespace } = &scope.kind {
            if !namespace.is_empty() && namespace != resolved.package_name() {
                return Some(namespace.clone());
            }
        }
        scope_id = scope.parent?;
    }
}

fn scope_distance(
    resolved: &fol_resolver::ResolvedProgram,
    from: fol_resolver::ScopeId,
    target: fol_resolver::ScopeId,
) -> Option<usize> {
    let mut current = Some(from);
    let mut depth = 0usize;
    while let Some(scope_id) = current {
        if scope_id == target {
            return Some(depth);
        }
        depth += 1;
        current = resolved.scope(scope_id).and_then(|scope| scope.parent);
    }
    None
}

struct RecordLayoutEntry {
    scope: fol_resolver::ScopeId,
    size: i64,
    align: i64,
    field_offsets: Vec<(String, i64)>,
}

/// Computes layout constants with scope-qualified lookup for `.sizeof`/`.alignof`/`.offsetof`.
pub fn collect_layout_constants_in_scope(
    typed: &TypedProgram,
    resolved: &fol_resolver::ResolvedProgram,
    scope_id: Option<fol_resolver::ScopeId>,
) -> BTreeMap<String, i64> {
    let mut consts = BTreeMap::new();
    let mut records_by_name: BTreeMap<String, Vec<RecordLayoutEntry>> = BTreeMap::new();

    for sym in typed.all_typed_symbols() {
        let Some(decl_ty) = sym.declared_type else {
            continue;
        };
        let Some(CheckedType::Record { fields }) = typed.type_table().get(decl_ty) else {
            continue;
        };
        let Some(res_sym) = resolved.symbol(sym.symbol_id) else {
            continue;
        };
        let ordered_fields: Vec<(String, CheckedTypeId)> = typed
            .declared_record_layout(sym.symbol_id)
            .map(|layout| {
                layout
                    .iter()
                    .map(|field| (field.name.clone(), field.type_id))
                    .collect()
            })
            .unwrap_or_else(|| fields.iter().map(|(k, v)| (k.clone(), *v)).collect());
        let mut offset = 0u64;
        let mut max_align = 1u64;
        let mut valid = true;
        let mut field_offsets = Vec::with_capacity(ordered_fields.len());
        for (fname, ftype) in &ordered_fields {
            let Some((fsize, falign)) = type_size_align(typed, *ftype, &mut HashSet::new()) else {
                valid = false;
                break;
            };
            max_align = max_align.max(falign);
            let rem = offset % falign;
            if rem != 0 {
                let Some(next) = offset.checked_add(falign - rem) else {
                    valid = false;
                    break;
                };
                offset = next;
            }
            let Ok(foff_i64) = i64::try_from(offset) else {
                valid = false;
                break;
            };
            field_offsets.push((fname.clone(), foff_i64));
            let Some(next) = offset.checked_add(fsize) else {
                valid = false;
                break;
            };
            offset = next;
        }
        if !valid {
            continue;
        }
        let rem = offset % max_align;
        if rem != 0 {
            let Some(next) = offset.checked_add(max_align - rem) else {
                continue;
            };
            offset = next;
        }
        let (Ok(size_i64), Ok(align_i64)) = (i64::try_from(offset), i64::try_from(max_align))
        else {
            continue;
        };
        if let Some(ns) = symbol_namespace_prefix(resolved, res_sym.scope) {
            let qualified = format!("{ns}::{}", res_sym.name);
            consts.insert(format!(".sizeof({qualified})"), size_i64);
            consts.insert(format!(".alignof({qualified})"), align_i64);
            for (fname, foff) in &field_offsets {
                consts.insert(format!(".offsetof({qualified},{fname})"), *foff);
            }
        }
        records_by_name
            .entry(res_sym.name.clone())
            .or_default()
            .push(RecordLayoutEntry {
                scope: res_sym.scope,
                size: size_i64,
                align: align_i64,
                field_offsets,
            });
    }

    for (name, candidates) in records_by_name {
        let selected = if let Some(current_scope) = scope_id {
            candidates
                .iter()
                .filter_map(|candidate| {
                    scope_distance(resolved, current_scope, candidate.scope)
                        .map(|dist| (dist, candidate))
                })
                .min_by_key(|(dist, _)| *dist)
                .map(|(_, candidate)| candidate)
                .or_else(|| (candidates.len() == 1).then_some(&candidates[0]))
        } else if candidates.len() == 1 {
            Some(&candidates[0])
        } else {
            None
        };
        if let Some(entry) = selected {
            consts.insert(format!(".sizeof({name})"), entry.size);
            consts.insert(format!(".alignof({name})"), entry.align);
            for (fname, foff) in &entry.field_offsets {
                consts.insert(format!(".offsetof({name},{fname})"), *foff);
            }
        }
    }
    consts
}

fn type_size_align(
    typed: &TypedProgram,
    id: CheckedTypeId,
    visiting: &mut HashSet<CheckedTypeId>,
) -> Option<(u64, u64)> {
    if let Some(abi) = checked_type_to_asma_abi(typed, id) {
        return match abi {
            AbiType::Void => None,
            AbiType::Bool | AbiType::I8 | AbiType::U8 => Some((1, 1)),
            AbiType::I16 | AbiType::U16 => Some((2, 2)),
            AbiType::I32 | AbiType::U32 | AbiType::F32 => Some((4, 4)),
            AbiType::I64 | AbiType::U64 | AbiType::F64 | AbiType::Ptr => Some((8, 8)),
        };
    }
    if !visiting.insert(id) {
        return None;
    }
    let res = match typed.type_table().get(id)? {
        CheckedType::Declared { symbol, .. } => match typed.record_layout(id) {
            Some(layout) => {
                let fields = layout.iter().map(|field| field.type_id).collect::<Vec<_>>();
                record_size_align(typed, &fields, visiting)
            }
            None => {
                let target = typed.typed_symbol(*symbol)?.declared_type?;
                type_size_align(typed, target, visiting)
            }
        },
        CheckedType::Record { fields } => {
            let fields = fields.values().copied().collect::<Vec<_>>();
            record_size_align(typed, &fields, visiting)
        }
        CheckedType::Array {
            element_type,
            size: Some(len),
        } => {
            let (sz, al) = type_size_align(typed, *element_type, visiting)?;
            Some((sz.checked_mul(*len as u64)?, al))
        }
        _ => None,
    };
    visiting.remove(&id);
    res
}

/// The size and alignment of a record with `fields` in this order.
fn record_size_align(
    typed: &TypedProgram,
    fields: &[CheckedTypeId],
    visiting: &mut HashSet<CheckedTypeId>,
) -> Option<(u64, u64)> {
    let mut offset = 0u64;
    let mut max_align = 1u64;
    for ft in fields {
        let (sz, al) = type_size_align(typed, *ft, visiting)?;
        max_align = max_align.max(al);
        let rem = offset % al;
        if rem != 0 {
            offset = offset.checked_add(al - rem)?;
        }
        offset = offset.checked_add(sz)?;
    }
    let rem = offset % max_align;
    if rem != 0 {
        offset = offset.checked_add(max_align - rem)?;
    }
    Some((offset, max_align))
}

/// Statically validates a standalone `.asm` module file during `folc check`.
pub fn verify_external_asm_file(
    path: &str,
    origin: Option<SyntaxOrigin>,
) -> Result<(), TypecheckError> {
    let src = std::fs::read_to_string(path).map_err(|e| {
        make_err(
            "M3001",
            format!("failed to read .asm file '{path}': {e}"),
            origin.clone(),
        )
    })?;
    let module = asma::syntax::parse_module(&src).map_err(|e| {
        if let Some(d) = e.diagnostics().first() {
            make_err(&d.code, format!("[{path}] {}", d.message), origin.clone())
        } else {
            make_err("M1001", format!("[{path}] {e}"), origin.clone())
        }
    })?;
    for function in module.functions() {
        if let Some(diag) = function_defect(function) {
            return Err(make_err(
                &diag.code,
                format!("[{path}] {}", diag.message),
                origin,
            ));
        }
    }
    let report = asma::analyze::analyze_module(&module);
    if let Some(first_err) = report
        .diagnostics
        .iter()
        .find(|d| d.severity == asma::diag::DiagSeverity::Error)
    {
        return Err(make_err(
            &first_err.code,
            format!("[{path}] {}", first_err.message),
            origin,
        ));
    }
    asma::assemble_module(&module).map_err(|e| {
        if let Some(d) = e.diagnostics().first() {
            make_err(&d.code, format!("[{path}] {}", d.message), origin.clone())
        } else {
            make_err("M1001", format!("[{path}] {e}"), origin)
        }
    })?;
    Ok(())
}

/// Validates an `asm` declaration's ABI signature and statically verifies every target arm
/// via `asma` (syntax, encoding, CFG, callee-saved clobbers, stack alignment, and return init).
#[allow(clippy::too_many_arguments)]
pub fn verify_asm_decl(
    typed: &TypedProgram,
    resolved: &fol_resolver::ResolvedProgram,
    name: &str,
    options: &[AsmOption],
    param_names: &[String],
    param_types: &[CheckedTypeId],
    return_type: Option<CheckedTypeId>,
    arms: &[AsmTargetArm],
    has_fallback: bool,
    origin: Option<SyntaxOrigin>,
) -> Result<(), TypecheckError> {
    verify_asm_decl_in_scope(
        typed,
        resolved,
        name,
        options,
        param_names,
        param_types,
        return_type,
        arms,
        has_fallback,
        origin,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn verify_asm_decl_in_scope(
    typed: &TypedProgram,
    resolved: &fol_resolver::ResolvedProgram,
    name: &str,
    options: &[AsmOption],
    param_names: &[String],
    param_types: &[CheckedTypeId],
    return_type: Option<CheckedTypeId>,
    arms: &[AsmTargetArm],
    has_fallback: bool,
    origin: Option<SyntaxOrigin>,
    scope_id: Option<fol_resolver::ScopeId>,
) -> Result<(), TypecheckError> {
    if arms.is_empty() && !has_fallback {
        return Err(make_err(
            "M3001",
            format!("asm routine '{name}' must declare at least one architecture arm or a 'fallback' block"),
            origin,
        ));
    }

    let mut abi_params = Vec::with_capacity(param_types.len());
    for (pname, pty) in param_names.iter().zip(param_types.iter()) {
        let abi_ty = checked_param_to_asma_abi(typed, *pty).ok_or_else(|| {
            make_err(
                "M2001",
                format!(
                    "parameter '{pname}' of asm routine '{name}' has a non-ABI-safe type; use fixed-width scalars, pointers, or borrowed buffers/records"
                ),
                origin.clone(),
            )
        })?;
        abi_params.push(AbiParam {
            name: pname.clone(),
            ty: abi_ty,
        });
    }

    let abi_ret = match return_type {
        None => AbiType::Void,
        Some(rty) => checked_type_to_asma_abi(typed, rty).ok_or_else(|| {
            make_err(
                "M2001",
                format!(
                    "return type of asm routine '{name}' is not ABI-safe; use fixed-width scalars, pointers, or 'non'"
                ),
                origin.clone(),
            )
        })?,
    };

    let layout_consts = collect_layout_constants_in_scope(typed, resolved, scope_id);
    let parse_ctx = BodyParseContext {
        consts: layout_consts,
    };
    let allow_unsaved = asm_options_allow_unsaved(options);
    let explicit_abi = asm_options_abi(options);

    let mut seen_arm_keys: HashSet<(Arch, Vec<String>)> = HashSet::new();
    let mut arches_with_features: HashSet<Arch> = HashSet::new();
    let mut arches_with_baseline: HashSet<Arch> = HashSet::new();

    for arm in arms {
        let arch = Arch::parse(&arm.arch).ok_or_else(|| {
            make_err(
                "M3001",
                format!(
                    "unknown architecture '{}' in asm routine '{name}'",
                    arm.arch
                ),
                origin.clone(),
            )
        })?;
        for feat in &arm.features {
            if !is_known_cpu_feature(arch, feat) {
                return Err(make_err(
                    "M3001",
                    format!(
                        "unknown CPU feature '{feat}' for arch '{arch}' in asm routine '{name}'"
                    ),
                    origin.clone(),
                ));
            }
        }
        let mut norm_feats = arm.features.clone();
        norm_feats.sort();
        norm_feats.dedup();
        if norm_feats.is_empty() {
            arches_with_baseline.insert(arch);
        } else {
            arches_with_features.insert(arch);
        }
        if !seen_arm_keys.insert((arch, norm_feats.clone())) {
            let label = format_arm_label(&arm.arch, &arm.features);
            return Err(make_err(
                "M3001",
                format!("duplicate '{label}' arm in asm routine '{name}'"),
                origin.clone(),
            ));
        }
        let cc = match explicit_abi {
            Some(raw) => CallingConv::parse_for_arch(raw, arch)
                .filter(|cc| cc.is_compatible_with(arch))
                .ok_or_else(|| {
                    make_err(
                        "M2001",
                        format!("calling convention '{raw}' is not valid for arch '{arch}'"),
                        origin.clone(),
                    )
                })?,
            None => arch.default_calling_conv(),
        };
        let sig = AbiSignature::new(abi_params.clone(), abi_ret, cc);
        let mut func = asma::syntax::parse_function_body(name, arch, sig, &arm.body, &parse_ctx)
            .map_err(|e| map_asma_error(&e, arm, origin.as_ref()))?;
        func.allow_unsaved = allow_unsaved;

        if let Some(diag) = function_defect(&func) {
            return Err(map_asma_diag(&diag, arm, origin.as_ref()));
        }
        let analysis = asma::analyze::analyze_function(&func);
        if let Some(first_err) = analysis
            .diagnostics
            .iter()
            .find(|d| d.severity == asma::diag::DiagSeverity::Error)
        {
            return Err(map_asma_diag(first_err, arm, origin.as_ref()));
        }

        // Verify instruction encoding for every declared target arm at check time
        asma::arch::assemble_function(&func)
            .map_err(|e| map_asma_error(&e, arm, origin.as_ref()))?;
    }

    if !has_fallback {
        for arch in arches_with_features {
            if !arches_with_baseline.contains(&arch) {
                return Err(make_err(
                    "M3001",
                    format!(
                        "asm routine '{name}' declares feature-gated '{arch}' arm(s) without a baseline '{arch}' arm or 'fallback' block"
                    ),
                    origin,
                ));
            }
        }
    }

    Ok(())
}

/// A body without instructions, a label that stands twice, or a constant that
/// its destination cannot hold.
fn function_defect(function: &Function) -> Option<AsmaDiag> {
    let mut labels = HashSet::new();
    let mut has_code = false;
    for item in &function.items {
        match item {
            FunctionItem::Label { name, span } => {
                if !labels.insert(name) {
                    return Some(AsmaDiag::error(
                        "M1001",
                        format!("label '{name}' is defined twice in '{}'", function.name),
                        *span,
                    ));
                }
            }
            FunctionItem::Inst(instruction) => {
                has_code = true;
                if let Some(diag) = oversized_immediate(instruction) {
                    return Some(diag);
                }
            }
            FunctionItem::Data(_) => has_code = true,
            FunctionItem::Align { .. } => {}
        }
    }
    (!has_code).then(|| {
        AsmaDiag::error(
            "M2010",
            format!(
                "asm routine '{}' has no instructions, so a call would run whatever code follows it",
                function.name
            ),
            None,
        )
    })
}

fn oversized_immediate(instruction: &Instruction) -> Option<AsmaDiag> {
    const FULL_WIDTH: &[&str] = &[
        "mov", "add", "sub", "adc", "sbb", "and", "or", "xor", "cmp", "test",
    ];
    if instruction.arch != Arch::X86_64 || !FULL_WIDTH.contains(&instruction.mnemonic.as_str()) {
        return None;
    }
    let [destination, Operand::Imm(value)] = instruction.operands.as_slice() else {
        return None;
    };
    let width = match destination {
        Operand::Reg(register) if register.class == RegClass::Gpr => register.width,
        Operand::Mem(address) => address.size_hint?,
        _ => return None,
    };
    if !matches!(width, 8 | 16 | 32) {
        return None;
    }
    let fits = *value >= -(1i64 << (width - 1)) && *value < 1i64 << width;
    (!fits).then(|| {
        AsmaDiag::error(
            "M1012",
            format!(
                "'{}' cannot hold {value} in its {width}-bit destination",
                instruction.mnemonic
            ),
            instruction.span,
        )
    })
}

pub fn is_known_cpu_feature(arch: Arch, feat: &str) -> bool {
    match arch {
        Arch::X86_64 => matches!(
            feat,
            "sse3"
                | "ssse3"
                | "sse4.1"
                | "sse4.2"
                | "popcnt"
                | "lzcnt"
                | "abm"
                | "avx"
                | "avx2"
                | "fma"
                | "bmi1"
                | "bmi2"
                | "aes"
                | "pclmulqdq"
                | "vaes"
                | "vpclmulqdq"
                | "sha"
                | "adx"
                | "f16c"
                | "avx512f"
                | "avx512bw"
                | "avx512dq"
                | "avx512vl"
        ),
        Arch::Aarch64 => matches!(
            feat,
            "neon"
                | "crc"
                | "aes"
                | "sha2"
                | "sha3"
                | "pmull"
                | "dotprod"
                | "lse"
                | "fp16"
                | "sve"
                | "sve2"
                | "i8mm"
        ),
        Arch::Riscv64 => matches!(
            feat,
            "v" | "zba" | "zbb" | "zbc" | "zbs" | "zknh" | "zkne" | "zknd"
        ),
    }
}

fn format_arm_label(arch: &str, features: &[String]) -> String {
    if features.is_empty() {
        arch.to_string()
    } else {
        format!("{arch}+{}", features.join("+"))
    }
}

fn map_asma_error(
    err: &asma::diag::AsmaError,
    arm: &AsmTargetArm,
    base_origin: Option<&SyntaxOrigin>,
) -> TypecheckError {
    if let Some(diag) = err.diagnostics().first() {
        map_asma_diag(diag, arm, base_origin)
    } else {
        make_err("M1001", err.to_string(), base_origin.cloned())
    }
}

fn map_asma_diag(
    diag: &asma::diag::AsmaDiag,
    arm: &AsmTargetArm,
    base_origin: Option<&SyntaxOrigin>,
) -> TypecheckError {
    let mut loc = base_origin.cloned().unwrap_or(SyntaxOrigin {
        file: None,
        line: arm.body_line,
        column: arm.body_col,
        length: 1,
    });
    if let Some(span) = diag.span {
        loc.line = arm.body_line + (span.line as usize).saturating_sub(1);
        loc.column = span.column as usize;
        loc.length = span.len.max(1);
    }
    let mut msg = format!(
        "[{}] {}",
        format_arm_label(&arm.arch, &arm.features),
        readable_asm_message(&diag.message)
    );
    if let Some(hint) = &diag.hint {
        msg.push_str(&format!(" ({hint})"));
    }
    make_err(&diag.code, msg, Some(loc))
}

/// Spells the tokens that an assembler message quotes the way a source does.
pub fn readable_asm_message(message: &str) -> String {
    const SIGNS: &[(&str, &str)] = &[
        ("LParen", "`(`"),
        ("RParen", "`)`"),
        ("LBrace", "`{`"),
        ("RBrace", "`}`"),
        ("LBracket", "`[`"),
        ("RBracket", "`]`"),
        ("Colon", "`:`"),
        ("Comma", "`,`"),
        ("Semi", "`;`"),
        ("Plus", "`+`"),
        ("Minus", "`-`"),
        ("Star", "`*`"),
        ("Hash", "`#`"),
        ("Bang", "`!`"),
        ("Equals", "`=`"),
        ("Arrow", "`->`"),
        ("Newline", "the end of the line"),
        ("Eof", "the end of the text"),
    ];
    for (kind, sign) in SIGNS {
        if let Some(start) = message
            .strip_suffix(kind)
            .filter(|head| head.ends_with(' '))
        {
            return format!("{start}{sign}");
        }
    }
    let Some(inner) = message.strip_suffix(')') else {
        return message.to_string();
    };
    for kind in [
        "DollarIdent(",
        "DotIdent(",
        "AtIdent(",
        "Ident(",
        "Str(",
        "Int(",
    ] {
        if let Some((start, token)) = inner.rsplit_once(kind) {
            if start.ends_with(' ') {
                return format!("{start}`{}`", token.trim_matches('"'));
            }
        }
    }
    message.to_string()
}

fn make_err(code: &str, message: String, origin: Option<SyntaxOrigin>) -> TypecheckError {
    let message = readable_asm_message(&message);
    let err = match origin {
        Some(o) => TypecheckError::with_origin(TypecheckErrorKind::AsmDiagnostic, message, o),
        None => TypecheckError::new(TypecheckErrorKind::AsmDiagnostic, message),
    };
    err.with_code(code)
}

#[cfg(test)]
mod tests {
    use super::{checked_borrowed_pointee_is_abi_safe, checked_type_to_asma_abi};
    use crate::{CheckedType, DeclaredTypeKind, TypedProgram};
    use fol_resolver::SymbolId;

    #[test]
    fn multi_step_declared_alias_cycle_terminates_without_overflow() {
        let fixture = fol_testkit::TempFixture::new("asm_cycle");
        std::fs::create_dir_all(&fixture).unwrap();
        let path = fixture.join("main.fol");
        std::fs::write(
            &path,
            "typ A: rec = { x: int };\ntyp B: rec = { y: int };\n",
        )
        .unwrap();
        let mut stream = fol_stream::FileStream::from_file(path.to_str().unwrap()).unwrap();
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let parsed = fol_parser::ast::AstParser::new()
            .parse_package(&mut lexer)
            .unwrap();
        let resolved = fol_resolver::resolve_package(parsed).unwrap();
        let mut typed = TypedProgram::from_resolved(resolved);
        let a_sym = SymbolId(0);
        let b_sym = SymbolId(1);
        let a_ty = typed.type_table_mut().intern(CheckedType::Declared {
            symbol: a_sym,
            name: "A".to_string(),
            kind: DeclaredTypeKind::Alias,
            args: Vec::new(),
        });
        let b_ty = typed.type_table_mut().intern(CheckedType::Declared {
            symbol: b_sym,
            name: "B".to_string(),
            kind: DeclaredTypeKind::Alias,
            args: Vec::new(),
        });
        typed.typed_symbol_mut(a_sym).unwrap().declared_type = Some(b_ty);
        typed.typed_symbol_mut(b_sym).unwrap().declared_type = Some(a_ty);

        assert_eq!(checked_type_to_asma_abi(&typed, a_ty), None);
        assert!(!checked_borrowed_pointee_is_abi_safe(&typed, a_ty));
    }
}
