use crate::{
    mangle_local_name, mangle_routine_name, render_rust_type_in_workspace, BackendConfig,
    BackendError, BackendErrorKind, BackendResult, BackendSession,
};
use asma::ir::{
    AbiLocation, AbiParam, AbiSignature, AbiType, FunctionItem, Module, Operand, RegClass, Section,
};
use asma::syntax::BodyParseContext;
use asma::target::{Arch, CallingConv, ObjectFormat, TargetSpec};
use fol_lower::{
    LoweredAsmArm, LoweredAsmSpec, LoweredBuiltinType, LoweredRoutine, LoweredType, LoweredTypeId,
    LoweredTypeTable, LoweredWorkspace,
};
use fol_resolver::PackageIdentity;
use fol_types::{FloatWidth, IntWidth, ResolvedTarget, TargetArch, TargetExecution};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const _: () = assert!(
    asma::contract::ASMA_SCHEMA_VERSION == 1,
    "fol-backend expects asma contract schema version 1"
);

pub(crate) fn fol_arch_to_asma(arch: TargetArch) -> Option<Arch> {
    match arch {
        TargetArch::X86_64 => Some(Arch::X86_64),
        TargetArch::Aarch64 => Some(Arch::Aarch64),
        TargetArch::Riscv64Gc => Some(Arch::Riscv64),
        TargetArch::ThumbV7em | TargetArch::Wasm32 => None,
    }
}

pub(crate) fn resolved_target_to_asma(target: &ResolvedTarget) -> Option<TargetSpec> {
    let arch = fol_arch_to_asma(target.arch())?;
    let format = match target.object_format() {
        fol_types::ObjectFormat::Elf => ObjectFormat::Elf,
        fol_types::ObjectFormat::MachO => ObjectFormat::MachO,
        fol_types::ObjectFormat::Pe => ObjectFormat::Coff,
        fol_types::ObjectFormat::Wasm => return None,
    };
    let calling_conv = match (arch, format) {
        (Arch::X86_64, ObjectFormat::Coff) => CallingConv::Win64,
        _ => arch.default_calling_conv(),
    };
    Some(TargetSpec {
        arch,
        format,
        calling_conv,
    })
}

pub(crate) enum AsmRenderOutcome {
    UseFallback,
    EmitOnly(String),
    EmitWithFallback {
        dispatch: String,
        rust_fn_name: String,
        fallback_name: String,
    },
}

pub(crate) fn matching_asm_arms(
    spec: &LoweredAsmSpec,
    target_arch: TargetArch,
) -> (Vec<&LoweredAsmArm>, Option<&LoweredAsmArm>) {
    let Some(want) = fol_arch_to_asma(target_arch) else {
        return (Vec::new(), None);
    };
    let mut feature_arms = Vec::new();
    let mut baseline_arm = None;
    for arm in &spec.arms {
        if Arch::parse(&arm.arch) == Some(want) {
            if arm.features.is_empty() {
                baseline_arm = Some(arm);
            } else {
                feature_arms.push(arm);
            }
        }
    }
    feature_arms.sort_by(|a, b| {
        b.features
            .len()
            .cmp(&a.features.len())
            .then_with(|| a.features.cmp(&b.features))
    });
    (feature_arms, baseline_arm)
}

fn feature_check_expr(arch: Arch, features: &[String], execution: TargetExecution) -> String {
    let checks: Vec<String> = features
        .iter()
        .map(|feat| match (arch, execution) {
            (Arch::X86_64, TargetExecution::Hosted) => {
                let rust_feat = match feat.as_str() {
                    "lzcnt" => "abm",
                    other => other,
                };
                format!("std::arch::is_x86_feature_detected!(\"{rust_feat}\")")
            }
            (Arch::Aarch64, TargetExecution::Hosted) => {
                format!("std::arch::is_aarch64_feature_detected!(\"{feat}\")")
            }
            (Arch::Riscv64, TargetExecution::Hosted) => {
                format!("(cfg!(target_feature = \"{feat}\") || fol_runtime::cpu::riscv_has_feature(\"{feat}\"))")
            }
            _ => format!("cfg!(target_feature = \"{feat}\")"),
        })
        .collect();
    if checks.is_empty() {
        "true".to_string()
    } else {
        checks.join(" && ")
    }
}

fn lowered_type_to_asma_abi(table: &LoweredTypeTable, id: LoweredTypeId) -> Option<AbiType> {
    match table.get(id)? {
        LoweredType::Builtin(LoweredBuiltinType::Bool) => Some(AbiType::Bool),
        LoweredType::Builtin(LoweredBuiltinType::Int(w)) => Some(match w {
            IntWidth::I8 => AbiType::I8,
            IntWidth::I16 => AbiType::I16,
            IntWidth::I32 => AbiType::I32,
            IntWidth::I64 | IntWidth::Arch => AbiType::I64,
            IntWidth::U8 => AbiType::U8,
            IntWidth::U16 => AbiType::U16,
            IntWidth::U32 => AbiType::U32,
            IntWidth::U64 | IntWidth::UArch => AbiType::U64,
            IntWidth::I128 | IntWidth::U128 => return None,
        }),
        LoweredType::Builtin(LoweredBuiltinType::Float(w)) => Some(match w {
            FloatWidth::F32 => AbiType::F32,
            FloatWidth::F64 | FloatWidth::Arch => AbiType::F64,
        }),
        LoweredType::Pointer { .. }
        | LoweredType::ForeignHandle { .. }
        | LoweredType::Borrowed { .. } => Some(AbiType::Ptr),
        _ => None,
    }
}

fn lowered_type_to_c_rust_type(
    workspace: &LoweredWorkspace,
    table: &LoweredTypeTable,
    id: LoweredTypeId,
) -> BackendResult<(String, bool)> {
    match table.get(id) {
        Some(LoweredType::Builtin(LoweredBuiltinType::Bool)) => Ok(("u8".to_string(), true)),
        _ => Ok((
            render_rust_type_in_workspace(Some(workspace), table, id)?,
            false,
        )),
    }
}

/// Renders a zero-codegen `extern "C"` bridge (or cached CPU feature dispatcher) for an `asm`
/// routine matching `target_arch`.
pub(crate) fn render_asm_routine_if_active(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
    target_arch: TargetArch,
    execution: TargetExecution,
) -> BackendResult<AsmRenderOutcome> {
    let Some(spec) = &routine.asm_spec else {
        return Ok(AsmRenderOutcome::UseFallback);
    };
    let (feature_arms, baseline_arm) = matching_asm_arms(spec, target_arch);
    if spec.external_file.is_none() && feature_arms.is_empty() && baseline_arm.is_none() {
        if spec.has_fallback {
            return Ok(AsmRenderOutcome::UseFallback);
        }
        return Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!(
                "M3001: asm routine '{}' has no implementation for target arch '{:?}' and no fallback block",
                routine.name, target_arch
            ),
        ));
    }

    let Some(sig_id) = routine.signature else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "asm routine '{}' is missing a lowered signature",
                routine.name
            ),
        ));
    };
    let Some(LoweredType::Routine(sig)) = type_table.get(sig_id) else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "asm routine '{}' signature is not a routine type",
                routine.name
            ),
        ));
    };

    let rust_fn_name = mangle_routine_name(package_identity, routine.id, &routine.name);
    let mut fn_param_names = Vec::with_capacity(routine.params.len());
    let mut fn_params = Vec::with_capacity(routine.params.len());
    let mut ext_params = Vec::with_capacity(routine.params.len());
    let mut call_args = Vec::with_capacity(routine.params.len());

    for (idx, (&local_id, &param_ty_id)) in routine.params.iter().zip(sig.params.iter()).enumerate()
    {
        let pname = routine
            .locals
            .get(local_id)
            .map(|l| mangle_local_name(package_identity, routine.id, l.id, l.name.as_deref()))
            .unwrap_or_else(|| format!("p{idx}"));
        fn_param_names.push(pname.clone());
        let fol_rust_ty = render_rust_type_in_workspace(Some(workspace), type_table, param_ty_id)?;
        match type_table.get(param_ty_id) {
            Some(LoweredType::Borrowed { inner, mutable }) => {
                let c_ty = if *mutable {
                    "*mut core::ffi::c_void".to_string()
                } else {
                    "*const core::ffi::c_void".to_string()
                };
                let arg = match type_table.get(*inner) {
                    Some(LoweredType::Vector { .. }) => {
                        if *mutable {
                            format!("{pname}.as_mut_slice().as_mut_ptr() as *mut core::ffi::c_void")
                        } else {
                            format!("{pname}.as_slice().as_ptr() as *const core::ffi::c_void")
                        }
                    }
                    Some(LoweredType::Array { .. }) => {
                        if *mutable {
                            format!("{pname}.as_mut_ptr() as *mut core::ffi::c_void")
                        } else {
                            format!("{pname}.as_ptr() as *const core::ffi::c_void")
                        }
                    }
                    _ => {
                        if *mutable {
                            format!("({pname} as *mut _) as *mut core::ffi::c_void")
                        } else {
                            format!("({pname} as *const _) as *const core::ffi::c_void")
                        }
                    }
                };
                fn_params.push(format!("{pname}: {fol_rust_ty}"));
                ext_params.push(format!("{pname}: {c_ty}"));
                call_args.push(arg);
            }
            _ => {
                let (c_ty, is_bool) =
                    lowered_type_to_c_rust_type(workspace, type_table, param_ty_id)?;
                fn_params.push(format!("{pname}: {fol_rust_ty}"));
                ext_params.push(format!("{pname}: {c_ty}"));
                if is_bool {
                    call_args.push(format!("if {pname} {{ 1u8 }} else {{ 0u8 }}"));
                } else {
                    call_args.push(pname);
                }
            }
        }
    }

    let (ret_fol_ty, ret_c_ty, ret_is_bool) = match sig.return_type {
        None => ("()".to_string(), "()".to_string(), false),
        Some(rt_id) => {
            let fty = render_rust_type_in_workspace(Some(workspace), type_table, rt_id)?;
            let (cty, is_b) = lowered_type_to_c_rust_type(workspace, type_table, rt_id)?;
            (fty, cty, is_b)
        }
    };

    if spec.external_file.is_none() && !feature_arms.is_empty() {
        let arch = fol_arch_to_asma(target_arch).ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::Unsupported,
                format!(
                    "M3001: unsupported target arch '{target_arch:?}' for asm feature dispatch"
                ),
            )
        })?;
        let ext_sig = ext_params.join(", ");
        let c_args = call_args.join(", ");
        let wrap_call = |sym: &str| {
            let raw = format!("unsafe {{ {sym}({c_args}) }}");
            if ret_is_bool {
                format!("({raw}) != 0")
            } else {
                raw
            }
        };

        let mut extern_decls = Vec::new();
        let mut init_branches = Vec::new();
        let mut match_arms = Vec::new();
        for (idx, arm) in feature_arms.iter().enumerate() {
            let sym = format!("{}__f{idx}", spec.link_symbol);
            let sel_id = idx + 1;
            extern_decls.push(format!("    fn {sym}({ext_sig}) -> {ret_c_ty};"));
            let cond = feature_check_expr(arch, &arm.features, execution);
            let prefix = if idx == 0 { "if" } else { "else if" };
            init_branches.push(format!("        {prefix} {cond} {{ {sel_id}u8 }}"));
            match_arms.push(format!("        {sel_id} => {},", wrap_call(&sym)));
        }

        let (default_arm, needs_fol_fallback) = if baseline_arm.is_some() {
            let base_sym = format!("{}__base", spec.link_symbol);
            extern_decls.push(format!("    fn {base_sym}({ext_sig}) -> {ret_c_ty};"));
            (wrap_call(&base_sym), None)
        } else if spec.has_fallback {
            let fb_name = format!("{rust_fn_name}__fallback");
            let call = format!("{fb_name}({})", fn_param_names.join(", "));
            (call, Some(fb_name))
        } else {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!(
                    "M3001: asm routine '{}' has feature-gated arms for '{arch}' without a baseline arm or fallback",
                    routine.name
                ),
            ));
        };
        init_branches.push("        else { 255u8 }".to_string());
        match_arms.push(format!("        _ => {default_arm},"));

        let dispatch = format!(
            "extern \"C\" {{\n{}\n}}\n\
             #[inline(always)]\n\
             pub fn {rust_fn_name}({}) -> {ret_fol_ty} {{\n\
                 static __FOL_ASM_SEL: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);\n\
                 let mut __sel = __FOL_ASM_SEL.load(core::sync::atomic::Ordering::Relaxed);\n\
                 if __sel == 0 {{\n\
                     __sel =\n{}\n        ;\n\
                     __FOL_ASM_SEL.store(__sel, core::sync::atomic::Ordering::Relaxed);\n\
                 }}\n\
                 match __sel {{\n{}\n    }}\n\
             }}\n",
            extern_decls.join("\n"),
            fn_params.join(", "),
            init_branches.join("\n"),
            match_arms.join("\n"),
        );

        return Ok(match needs_fol_fallback {
            Some(fallback_name) => AsmRenderOutcome::EmitWithFallback {
                dispatch,
                rust_fn_name,
                fallback_name,
            },
            None => AsmRenderOutcome::EmitOnly(dispatch),
        });
    }

    if spec.inline_hint && spec.external_file.is_none() {
        if let Some(arm) = baseline_arm {
            if let Some(inline_rendered) = try_render_inline_core_asm(
                spec,
                arm,
                &rust_fn_name,
                &fn_params,
                &call_args,
                &sig.params,
                sig.return_type,
                &ret_fol_ty,
                &ret_c_ty,
                ret_is_bool,
                type_table,
                target_arch,
            ) {
                return Ok(AsmRenderOutcome::EmitOnly(inline_rendered));
            }
        }
    }

    let call_expr = format!(
        "unsafe {{ {}({}) }}",
        spec.link_symbol,
        call_args.join(", ")
    );
    let body_expr = if ret_is_bool {
        format!("({call_expr}) != 0")
    } else {
        call_expr
    };

    let rendered = format!(
        "extern \"C\" {{\n    fn {}({}) -> {};\n}}\n\
         #[inline(always)]\n\
         pub fn {}({}) -> {} {{\n    {}\n}}\n",
        spec.link_symbol,
        ext_params.join(", "),
        ret_c_ty,
        rust_fn_name,
        fn_params.join(", "),
        ret_fol_ty,
        body_expr,
    );
    Ok(AsmRenderOutcome::EmitOnly(rendered))
}

fn canonical_inline_reg(arch: Arch, class: RegClass, id: u8) -> Option<String> {
    match (arch, class) {
        (Arch::X86_64, RegClass::Gpr) => asma::arch::x86_64::regs::GPR64
            .get(id as usize)
            .map(|s| (*s).to_string()),
        (Arch::X86_64, RegClass::Vec | RegClass::Fp) => Some(format!("xmm{id}")),
        (Arch::Aarch64, RegClass::Gpr) if id < 31 => Some(format!("x{id}")),
        (Arch::Aarch64, RegClass::Fp | RegClass::Vec) => Some(format!("v{id}")),
        (Arch::Riscv64, RegClass::Gpr) if id > 0 => asma::arch::riscv64::regs::GPR_ABI
            .get(id as usize)
            .map(|s| (*s).to_string()),
        (Arch::Riscv64, RegClass::Fp) => asma::arch::riscv64::regs::FPR_ABI
            .get(id as usize)
            .map(|s| (*s).to_string()),
        _ => None,
    }
}

fn is_reserved_for_inline(arch: Arch, reg_name: &str) -> bool {
    match arch {
        Arch::X86_64 => matches!(
            reg_name,
            "rsp" | "rbp" | "rbx" | "r12" | "r13" | "r14" | "r15"
        ),
        Arch::Aarch64 => matches!(
            reg_name,
            "sp" | "x18"
                | "x19"
                | "x20"
                | "x21"
                | "x22"
                | "x23"
                | "x24"
                | "x25"
                | "x26"
                | "x27"
                | "x28"
                | "x29"
                | "x30"
                | "fp"
                | "lr"
        ),
        Arch::Riscv64 => matches!(
            reg_name,
            "zero"
                | "ra"
                | "sp"
                | "gp"
                | "tp"
                | "s0"
                | "s1"
                | "s2"
                | "s3"
                | "s4"
                | "s5"
                | "s6"
                | "s7"
                | "s8"
                | "s9"
                | "s10"
                | "s11"
                | "fp"
        ),
    }
}

type InlineAsmCandidate = (
    asma::ir::AbiSignature,
    asma::ir::Function,
    Vec<u8>,
    BTreeSet<String>,
    bool,
    bool,
    bool,
);

fn can_inline_asm_body(
    spec: &LoweredAsmSpec,
    arm: &LoweredAsmArm,
    sig_params: &[LoweredTypeId],
    sig_ret: Option<LoweredTypeId>,
    type_table: &LoweredTypeTable,
    target_arch: TargetArch,
) -> Option<InlineAsmCandidate> {
    let arch = fol_arch_to_asma(target_arch)?;
    let cc = match spec.abi.as_deref() {
        Some(raw) => CallingConv::parse_for_arch(raw, arch)?,
        None => arch.default_calling_conv(),
    };
    let mut abi_params = Vec::with_capacity(sig_params.len());
    let mut has_ptr_or_mut = false;
    for (pname, &pty_id) in spec.param_names.iter().zip(sig_params.iter()) {
        let abi_ty = lowered_type_to_asma_abi(type_table, pty_id)?;
        if matches!(abi_ty, AbiType::Ptr) {
            has_ptr_or_mut = true;
        }
        abi_params.push(AbiParam {
            name: pname.clone(),
            ty: abi_ty,
        });
    }
    let abi_ret = match sig_ret {
        None => AbiType::Void,
        Some(rt_id) => lowered_type_to_asma_abi(type_table, rt_id)?,
    };
    let asma_sig = AbiSignature::new(abi_params, abi_ret, cc);
    let ctx = BodyParseContext {
        consts: spec.layout_consts.clone(),
    };
    let func = asma::syntax::parse_function_body(
        &spec.link_symbol,
        arch,
        asma_sig.clone(),
        &arm.body,
        &ctx,
    )
    .ok()?;
    let analysis = asma::analyze::analyze_function(&func);
    if analysis.has_calls || analysis.net_stack_delta != 0 {
        return None;
    }

    // Require all params and return to live in registers.
    let param_locs = asma_sig.param_locations(arch);
    if param_locs
        .iter()
        .any(|(_, _, l)| !matches!(l, AbiLocation::Reg { .. }))
    {
        return None;
    }
    let ret_loc = asma_sig.return_location(arch);
    if matches!(ret_loc, Some(AbiLocation::Stack { .. })) {
        return None;
    }

    // Require a single trailing `ret` and no earlier `ret`, `Data`, `push`/`pop`, or `ymm` writes.
    let last_inst_idx = func
        .items
        .iter()
        .rposition(|it| matches!(it, FunctionItem::Inst(_)))?;
    if !matches!(
        &func.items[last_inst_idx],
        FunctionItem::Inst(inst) if inst.mnemonic == "ret"
    ) {
        return None;
    }

    let mut stripped = func.clone();
    stripped.items.remove(last_inst_idx);

    let mut written_regs = BTreeSet::new();
    let mut touches_mem = has_ptr_or_mut;
    let mut clobbers_flags = false;
    let mut has_side_effect = has_ptr_or_mut;

    for item in &stripped.items {
        match item {
            FunctionItem::Data(_) => return None,
            FunctionItem::Inst(inst) => {
                let m = inst.mnemonic.as_str();
                if matches!(
                    m,
                    "ret"
                        | "push"
                        | "pop"
                        | "syscall"
                        | "svc"
                        | "ecall"
                        | "int3"
                        | "hlt"
                        | "ud2"
                        | "vzeroupper"
                        | "vzeroall"
                ) {
                    return None;
                }
                if matches!(
                    m,
                    "lfence" | "mfence" | "sfence" | "dmb" | "dsb" | "isb" | "fence"
                ) || inst.lock
                {
                    touches_mem = true;
                    has_side_effect = true;
                }
                if matches!(m, "rdtsc" | "cpuid" | "div" | "idiv" | "pause" | "nop") {
                    has_side_effect = true;
                }
                for op in &inst.operands {
                    match op {
                        Operand::Mem(_) => touches_mem = true,
                        Operand::Reg(r) if r.width == 256 => return None,
                        _ => {}
                    }
                }
                let fx = asma::arch::inst_effects(inst);
                if fx.clobbers_flags {
                    clobbers_flags = true;
                }
                if fx.is_call || fx.stack_delta.is_some() {
                    return None;
                }
                for w in &fx.writes {
                    if let Some(cname) = canonical_inline_reg(arch, w.class, w.id) {
                        if is_reserved_for_inline(arch, &cname) {
                            return None;
                        }
                        written_regs.insert(cname);
                    }
                }
            }
            _ => {}
        }
    }

    let assembled = asma::arch::assemble_function(&stripped).ok()?;
    if !assembled.relocations.is_empty() || assembled.bytes.is_empty() {
        return None;
    }

    Some((
        asma_sig,
        stripped,
        assembled.bytes,
        written_regs,
        touches_mem,
        clobbers_flags,
        has_side_effect,
    ))
}

fn inline_asm_reg_and_key(arch: Arch, loc_name: &str, is_fp: bool) -> Option<(String, String)> {
    let reg = asma::arch::parse_register(arch, loc_name)?;
    let key = canonical_inline_reg(arch, reg.class, reg.id)?;
    let asm_reg = if is_fp && arch == Arch::Aarch64 {
        loc_name.to_string()
    } else {
        key.clone()
    };
    Some((asm_reg, key))
}

#[allow(clippy::too_many_arguments)]
fn try_render_inline_core_asm(
    spec: &LoweredAsmSpec,
    arm: &LoweredAsmArm,
    rust_fn_name: &str,
    fn_params: &[String],
    call_args: &[String],
    sig_params: &[LoweredTypeId],
    sig_ret: Option<LoweredTypeId>,
    ret_fol_ty: &str,
    ret_c_ty: &str,
    ret_is_bool: bool,
    type_table: &LoweredTypeTable,
    target_arch: TargetArch,
) -> Option<String> {
    let arch = fol_arch_to_asma(target_arch)?;
    let (asma_sig, _stripped, bytes, written_regs, touches_mem, clobbers_flags, has_side_effect) =
        can_inline_asm_body(spec, arm, sig_params, sig_ret, type_table, target_arch)?;

    let param_locs = asma_sig.param_locations(arch);
    let ret_loc = asma_sig.return_location(arch);
    let ret_info = match &ret_loc {
        Some(AbiLocation::Reg { name, is_fp, .. }) => {
            let (asm_reg, key) = inline_asm_reg_and_key(arch, name, *is_fp)?;
            let asm_ty = if *is_fp {
                ret_c_ty.to_string()
            } else {
                "u64".to_string()
            };
            Some((asm_reg, key, *is_fp, asm_ty))
        }
        _ => None,
    };

    let mut asm_ops = Vec::new();
    let mut bound_regs = BTreeSet::new();
    let mut ret_bound = false;

    for (idx, (_, p_abi_ty, loc)) in param_locs.iter().enumerate() {
        let AbiLocation::Reg { name, is_fp, .. } = loc else {
            return None;
        };
        let (asm_reg, reg_key) = inline_asm_reg_and_key(arch, name, *is_fp)?;
        let (in_expr, p_asm_ty) = if *is_fp {
            let ty = if *p_abi_ty == AbiType::F32 {
                "f32"
            } else {
                "f64"
            };
            (call_args[idx].clone(), ty)
        } else if matches!(p_abi_ty, AbiType::Ptr) {
            (format!("({}) as usize as u64", call_args[idx]), "u64")
        } else {
            (format!("({}) as u64", call_args[idx]), "u64")
        };

        if let Some((ret_asm_reg, ret_key, _, ret_asm_ty)) = &ret_info {
            if ret_key == &reg_key {
                if ret_asm_reg == &asm_reg && ret_asm_ty == p_asm_ty {
                    asm_ops.push(format!("inout(\"{asm_reg}\") ({in_expr}) => __asm_ret"));
                    ret_bound = true;
                } else {
                    asm_ops.push(format!("in(\"{asm_reg}\") ({in_expr})"));
                }
                bound_regs.insert(reg_key);
                continue;
            }
        }
        if written_regs.contains(&reg_key) {
            asm_ops.push(format!("inout(\"{asm_reg}\") ({in_expr}) => _"));
        } else {
            asm_ops.push(format!("in(\"{asm_reg}\") ({in_expr})"));
        }
        bound_regs.insert(reg_key);
    }

    let (ret_decl, ret_tail) = match &ret_info {
        None => (String::new(), String::new()),
        Some((ret_asm_reg, ret_key, _is_fp, asm_ty)) => {
            if !ret_bound {
                asm_ops.push(format!("lateout(\"{ret_asm_reg}\") __asm_ret"));
                bound_regs.insert(ret_key.clone());
            }
            let decl = format!("    let __asm_ret: {asm_ty};\n");
            let tail = if ret_is_bool {
                "    (__asm_ret as u8) != 0\n".to_string()
            } else if matches!(asma_sig.ret, AbiType::Ptr) {
                format!("    (__asm_ret as usize) as {ret_fol_ty}\n")
            } else if asm_ty == ret_fol_ty {
                "    __asm_ret\n".to_string()
            } else {
                format!("    __asm_ret as {ret_fol_ty}\n")
            };
            (decl, tail)
        }
    };

    for wreg in &written_regs {
        if !bound_regs.contains(wreg) {
            asm_ops.push(format!("out(\"{wreg}\") _"));
        }
    }

    let mut opts = vec!["nostack"];
    if !touches_mem {
        opts.push("nomem");
        if !has_side_effect && ret_info.is_some() {
            opts.push("pure");
        }
    }
    if !clobbers_flags {
        opts.push("preserves_flags");
    }

    let mut byte_lines = Vec::new();
    for chunk in bytes.chunks(16) {
        let hex: Vec<String> = chunk.iter().map(|b| format!("0x{b:02x}")).collect();
        byte_lines.push(format!("            \".byte {}\",", hex.join(", ")));
    }
    let ops_block = if asm_ops.is_empty() {
        String::new()
    } else {
        format!(
            "{}\n",
            asm_ops
                .iter()
                .map(|op| format!("            {op},"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };

    Some(format!(
        "#[inline(always)]\n\
         pub fn {rust_fn_name}({}) -> {ret_fol_ty} {{\n\
         {ret_decl}\
             unsafe {{\n\
                 core::arch::asm!(\n\
         {}\n\
         {ops_block}\
                     options({}),\n\
                 );\n\
             }}\n\
         {ret_tail}\
         }}\n",
        fn_params.join(", "),
        byte_lines.join("\n"),
        opts.join(", "),
    ))
}

/// Assembles all active inline `asm` routines and imported `.asm` modules into cached `.o` files.
pub(crate) fn emit_workspace_asm_objects(
    session: &BackendSession,
    config: &BackendConfig,
    build_root: &Path,
) -> BackendResult<Vec<PathBuf>> {
    let workspace = session.workspace();
    let target_arch = config.machine_target.arch();
    let type_table = workspace.type_table();

    let mut active_routines = Vec::new();
    let mut external_files = std::collections::BTreeSet::new();
    if let Some(plan) = &config.artifact_plan {
        let pkg_root = Path::new(&workspace.entry_package().identity.canonical_root);
        for rel in &plan.native_attachments.asm_sources {
            let p = Path::new(rel);
            let full = if p.is_absolute() {
                p.to_path_buf()
            } else {
                pkg_root.join(p)
            };
            external_files.insert(full.display().to_string());
        }
    }
    for pkg in workspace.packages() {
        for routine in pkg.routine_decls.values() {
            let Some(spec) = &routine.asm_spec else {
                continue;
            };
            if let Some(ext_path) = &spec.external_file {
                external_files.insert(ext_path.clone());
                continue;
            }
            let (feature_arms, baseline_arm) = matching_asm_arms(spec, target_arch);
            if !feature_arms.is_empty() {
                for (idx, arm) in feature_arms.into_iter().enumerate() {
                    active_routines.push((
                        routine,
                        spec,
                        arm,
                        format!("{}__f{idx}", spec.link_symbol),
                    ));
                }
                if let Some(base) = baseline_arm {
                    active_routines.push((
                        routine,
                        spec,
                        base,
                        format!("{}__base", spec.link_symbol),
                    ));
                }
            } else if let Some(arm) = baseline_arm {
                if spec.inline_hint {
                    if let Some(sig_id) = routine.signature {
                        if let Some(LoweredType::Routine(sig)) = type_table.get(sig_id) {
                            if can_inline_asm_body(
                                spec,
                                arm,
                                &sig.params,
                                sig.return_type,
                                type_table,
                                target_arch,
                            )
                            .is_some()
                            {
                                continue;
                            }
                        }
                    }
                }
                active_routines.push((routine, spec, arm, spec.link_symbol.clone()));
            } else if !spec.has_fallback {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    format!(
                        "M3001: asm routine '{}' has no implementation for target '{}' and no fallback",
                        routine.name,
                        config.machine_target.rust_target_triple()
                    ),
                ));
            }
        }
    }

    if active_routines.is_empty() && external_files.is_empty() {
        return Ok(Vec::new());
    }

    let target_spec = resolved_target_to_asma(&config.machine_target).ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::Unsupported,
            format!(
                "M3001: target '{}' does not support native asma object emission",
                config.machine_target.rust_target_triple()
            ),
        )
    })?;

    let asm_dir = build_root.join("asm");
    fs::create_dir_all(&asm_dir).map_err(|e| {
        BackendError::new(
            BackendErrorKind::EmissionFailure,
            format!(
                "failed to create asm build dir '{}': {e}",
                asm_dir.display()
            ),
        )
    })?;
    let ext = match target_spec.format {
        ObjectFormat::Coff => "obj",
        _ => "o",
    };

    let mut emitted_objs = Vec::new();

    // 1. Assemble each standalone imported `.asm` file as a full module (.rodata/.data/.text)
    for asm_path in external_files {
        let src = fs::read_to_string(&asm_path).map_err(|e| {
            BackendError::new(
                BackendErrorKind::EmissionFailure,
                format!("failed to read .asm module '{asm_path}': {e}"),
            )
        })?;
        let obj_bytes = asma::assemble_source_to_object(&src, target_spec).map_err(|e| {
            BackendError::new(
                BackendErrorKind::EmissionFailure,
                format!("failed to assemble '{asm_path}': {e}"),
            )
        })?;
        let digest = asma::content_digest_hex(&obj_bytes);
        let obj_path = asm_dir.join(format!("fol_asm_mod_{}.{ext}", &digest[..16]));
        if !obj_path.exists() {
            fs::write(&obj_path, &obj_bytes).map_err(|e| {
                BackendError::new(
                    BackendErrorKind::EmissionFailure,
                    format!("failed to write asm object '{}': {e}", obj_path.display()),
                )
            })?;
        }
        emitted_objs.push(obj_path);
    }

    if active_routines.is_empty() {
        return Ok(emitted_objs);
    }

    // 2. Assemble all inline `asm` declarations into one cached `.o`
    let mut text_sec = Section::text(target_spec.arch);
    for (routine, spec, arm, link_symbol) in active_routines {
        let sig_id = routine.signature.ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("asm routine '{}' missing signature", routine.name),
            )
        })?;
        let Some(LoweredType::Routine(sig)) = type_table.get(sig_id) else {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "asm routine '{}' signature is not a routine type",
                    routine.name
                ),
            ));
        };

        let mut abi_params = Vec::with_capacity(sig.params.len());
        for (pname, &pty_id) in spec.param_names.iter().zip(sig.params.iter()) {
            let abi_ty = lowered_type_to_asma_abi(type_table, pty_id).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "parameter '{pname}' of asm routine '{}' is not ABI-safe",
                        routine.name
                    ),
                )
            })?;
            abi_params.push(AbiParam {
                name: pname.clone(),
                ty: abi_ty,
            });
        }
        let abi_ret = match sig.return_type {
            None => AbiType::Void,
            Some(rt_id) => lowered_type_to_asma_abi(type_table, rt_id).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "return type of asm routine '{}' is not ABI-safe",
                        routine.name
                    ),
                )
            })?,
        };
        let cc = match spec.abi.as_deref() {
            Some(raw) => CallingConv::parse_for_arch(raw, target_spec.arch)
                .unwrap_or(target_spec.calling_conv),
            None => target_spec.calling_conv,
        };
        let asma_sig = AbiSignature::new(abi_params, abi_ret, cc);
        let ctx = BodyParseContext {
            consts: spec.layout_consts.clone(),
        };
        let mut func = asma::syntax::parse_function_body(
            &link_symbol,
            target_spec.arch,
            asma_sig,
            &arm.body,
            &ctx,
        )
        .map_err(|e| BackendError::new(BackendErrorKind::EmissionFailure, e.to_string()))?;
        func.export = true;
        func.allow_unsaved = spec.allow_unsaved;
        text_sec.functions.push(func);
    }

    let mut module = Module::new(target_spec.arch, target_spec.calling_conv);
    module.sections.push(text_sec);

    let assembled = asma::assemble_module(&module)
        .map_err(|e| BackendError::new(BackendErrorKind::EmissionFailure, e.to_string()))?;
    let obj_bytes = asma::object::emit_object(&assembled, target_spec)
        .map_err(|e| BackendError::new(BackendErrorKind::EmissionFailure, e.to_string()))?;

    let digest = asma::content_digest_hex(&obj_bytes);
    let obj_path = asm_dir.join(format!("fol_asm_{}.{ext}", &digest[..16]));
    if !obj_path.exists() {
        fs::write(&obj_path, &obj_bytes).map_err(|e| {
            BackendError::new(
                BackendErrorKind::EmissionFailure,
                format!("failed to write asm object '{}': {e}", obj_path.display()),
            )
        })?;
    }
    emitted_objs.push(obj_path);
    Ok(emitted_objs)
}
