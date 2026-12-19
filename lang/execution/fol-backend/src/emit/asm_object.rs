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

pub(crate) fn feature_tier_weight(arch: Arch, feat: &str) -> u32 {
    match arch {
        Arch::X86_64 => match feat {
            f if f.starts_with("avx512") => 500,
            "vaes" | "vpclmulqdq" => 350,
            "avx2" => 300,
            "fma" => 250,
            "avx" => 200,
            "bmi2" | "bmi1" | "aes" | "pclmulqdq" | "sha" | "adx" | "f16c" => 120,
            "sse4.2" | "sse4.1" | "popcnt" | "lzcnt" => 50,
            "ssse3" | "sse3" => 20,
            _ => 10,
        },
        Arch::Aarch64 => match feat {
            "sve2" => 500,
            "sve" => 400,
            "i8mm" | "dotprod" => 250,
            "sha3" | "sha2" | "aes" | "pmull" => 150,
            "crc" | "lse" => 50,
            _ => 10,
        },
        Arch::Riscv64 => match feat {
            "v" => 400,
            f if f.starts_with("zkn") => 200,
            "zbc" => 100,
            "zbb" | "zba" | "zbs" => 50,
            _ => 10,
        },
    }
}

fn arm_priority_score(arch: Arch, arm: &LoweredAsmArm) -> u32 {
    arm.features
        .iter()
        .map(|f| feature_tier_weight(arch, f))
        .sum()
}

pub(super) fn matching_asm_arms(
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
        arm_priority_score(want, b)
            .cmp(&arm_priority_score(want, a))
            .then_with(|| b.features.len().cmp(&a.features.len()))
            .then_with(|| a.features.cmp(&b.features))
    });
    (feature_arms, baseline_arm)
}

fn rust_target_feature_name(arch: Arch, feat: &str) -> Option<&'static str> {
    match arch {
        Arch::X86_64 => match feat {
            "avx512f" => Some("avx512f"),
            "avx512bw" => Some("avx512bw"),
            "avx512vl" => Some("avx512vl"),
            "avx512dq" => Some("avx512dq"),
            "avx512cd" => Some("avx512cd"),
            "avx2" => Some("avx2"),
            "avx" => Some("avx"),
            "fma" => Some("fma"),
            "bmi1" => Some("bmi1"),
            "bmi2" => Some("bmi2"),
            "popcnt" => Some("popcnt"),
            "sse4.1" => Some("sse4.1"),
            "sse4.2" => Some("sse4.2"),
            "ssse3" => Some("ssse3"),
            "sse3" => Some("sse3"),
            "aes" => Some("aes"),
            "pclmulqdq" => Some("pclmulqdq"),
            "sha" => Some("sha"),
            "adx" => Some("adx"),
            "f16c" => Some("f16c"),
            "lzcnt" => Some("abm"),
            _ => None,
        },
        Arch::Aarch64 => match feat {
            "aes" => Some("aes"),
            "sha2" => Some("sha2"),
            "sha3" => Some("sha3"),
            "crc" => Some("crc"),
            "lse" => Some("lse"),
            "dotprod" => Some("dotprod"),
            "i8mm" => Some("i8mm"),
            _ => None,
        },
        Arch::Riscv64 => None,
    }
}

fn feature_arm_target_features(arch: Arch, arm: &LoweredAsmArm) -> Option<Vec<&'static str>> {
    arm.features
        .iter()
        .map(|f| rust_target_feature_name(arch, f))
        .collect()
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

fn lowered_type_to_asma_abi_param(table: &LoweredTypeTable, id: LoweredTypeId) -> Option<AbiType> {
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
        LoweredType::Pointer { raw: true, .. } | LoweredType::Borrowed { .. } => Some(AbiType::Ptr),
        _ => None,
    }
}

fn lowered_type_to_asma_abi_ret(table: &LoweredTypeTable, id: LoweredTypeId) -> Option<AbiType> {
    match table.get(id)? {
        LoweredType::Borrowed { .. } => None,
        _ => lowered_type_to_asma_abi_param(table, id),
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

    if sig.error_type.is_some() {
        return Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!(
                "asm routine '{}' cannot declare a recoverable error type",
                routine.name
            ),
        ));
    }

    let full_param_types: Vec<LoweredTypeId> = routine
        .receiver_type
        .into_iter()
        .chain(sig.params.iter().copied())
        .collect();
    if routine.params.len() != full_param_types.len() {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "asm routine '{}' parameter count mismatch ({} locals vs {} signature types)",
                routine.name,
                routine.params.len(),
                full_param_types.len()
            ),
        ));
    }

    let rust_fn_name = mangle_routine_name(package_identity, routine.id, &routine.name);
    let mut fn_param_names = Vec::with_capacity(routine.params.len());
    let mut fn_params = Vec::with_capacity(routine.params.len());
    let mut ext_params = Vec::with_capacity(routine.params.len());
    let mut call_args = Vec::with_capacity(routine.params.len());

    for (idx, (&local_id, &param_ty_id)) in routine
        .params
        .iter()
        .zip(full_param_types.iter())
        .enumerate()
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
        let mut inline_helpers = Vec::new();
        let mut init_branches = Vec::new();
        let mut match_arms = Vec::new();
        let mut ptr_branches = Vec::new();
        let mut any_inlined = false;
        let fol_args = fn_param_names.join(", ");
        for (idx, arm) in feature_arms.iter().enumerate() {
            let sym = format!("{}__f{idx}", spec.link_symbol);
            let sel_id = idx + 1;
            let cond = feature_check_expr(arch, &arm.features, execution);
            let prefix = if idx == 0 { "if" } else { "else if" };
            init_branches.push(format!("        {prefix} {cond} {{ {sel_id}u8 }}"));

            let inlined_helper = if spec.inline_hint {
                feature_arm_target_features(arch, arm).and_then(|rust_feats| {
                    let helper_name = format!("{rust_fn_name}__f{idx}");
                    let tf_list = rust_feats
                        .iter()
                        .map(|f| format!("enable = \"{f}\""))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let header = format!("#[target_feature({tf_list})]\n#[inline]\nunsafe fn");
                    try_render_inline_core_asm_with_header(
                        spec,
                        arm,
                        &header,
                        &helper_name,
                        &fn_params,
                        &call_args,
                        &full_param_types,
                        sig.return_type,
                        &ret_fol_ty,
                        ret_is_bool,
                        type_table,
                        target_arch,
                    )
                    .map(|code| (helper_name, code))
                })
            } else {
                None
            };

            if let Some((helper_name, code)) = inlined_helper {
                any_inlined = true;
                inline_helpers.push(code);
                match_arms.push(format!(
                    "        {sel_id} => unsafe {{ {helper_name}({fol_args}) }},"
                ));
            } else {
                extern_decls.push(format!("    fn {sym}({ext_sig}) -> {ret_c_ty};"));
                ptr_branches.push(format!(
                    "            {prefix} {cond} {{ {sym} as *mut () }}"
                ));
                match_arms.push(format!("        {sel_id} => {},", wrap_call(&sym)));
            }
        }

        let (default_arm, needs_fol_fallback) = if let Some(base_arm) = baseline_arm {
            let base_inlined = if spec.inline_hint {
                let helper_name = format!("{rust_fn_name}__base");
                try_render_inline_core_asm_with_header(
                    spec,
                    base_arm,
                    "#[inline(always)]\nfn",
                    &helper_name,
                    &fn_params,
                    &call_args,
                    &full_param_types,
                    sig.return_type,
                    &ret_fol_ty,
                    ret_is_bool,
                    type_table,
                    target_arch,
                )
                .map(|code| (helper_name, code))
            } else {
                None
            };
            if let Some((helper_name, code)) = base_inlined {
                inline_helpers.push(code);
                (format!("{helper_name}({fol_args})"), None)
            } else if !any_inlined {
                let base_sym = format!("{}__base", spec.link_symbol);
                extern_decls.push(format!("    fn {base_sym}({ext_sig}) -> {ret_c_ty};"));
                ptr_branches.push(format!("            else {{ {base_sym} as *mut () }}"));
                let fn_ptr_ty = format!("unsafe extern \"C\" fn({ext_sig}) -> {ret_c_ty}");
                let raw_call = format!("unsafe {{ __fn({c_args}) }}");
                let ret_expr = if ret_is_bool {
                    format!("({raw_call}) != 0")
                } else {
                    raw_call
                };
                let dispatch = format!(
                    "extern \"C\" {{\n{}\n}}\n\
                     #[inline(always)]\n\
                     pub fn {rust_fn_name}({}) -> {ret_fol_ty} {{\n\
                         static __FOL_ASM_FN: core::sync::atomic::AtomicPtr<()> = core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());\n\
                         #[cold]\n\
                         fn __resolve() -> *mut () {{\n\
                             let __p: *mut () =\n{}\n        ;\n\
                             __FOL_ASM_FN.store(__p, core::sync::atomic::Ordering::Relaxed);\n\
                             __p\n\
                         }}\n\
                         let mut __p = __FOL_ASM_FN.load(core::sync::atomic::Ordering::Relaxed);\n\
                         if __p.is_null() {{\n\
                             __p = __resolve();\n\
                         }}\n\
                         let __fn: {fn_ptr_ty} = unsafe {{ core::mem::transmute(__p) }};\n\
                         {ret_expr}\n\
                     }}\n",
                    extern_decls.join("\n"),
                    fn_params.join(", "),
                    ptr_branches.join("\n"),
                );
                return Ok(AsmRenderOutcome::EmitOnly(dispatch));
            } else {
                let base_sym = format!("{}__base", spec.link_symbol);
                extern_decls.push(format!("    fn {base_sym}({ext_sig}) -> {ret_c_ty};"));
                (wrap_call(&base_sym), None)
            }
        } else if spec.has_fallback {
            let fb_name = format!("{rust_fn_name}__fallback");
            let call = format!("{fb_name}({fol_args})");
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

        let extern_block = if extern_decls.is_empty() {
            String::new()
        } else {
            format!("extern \"C\" {{\n{}\n}}\n", extern_decls.join("\n"))
        };
        let helpers_block = inline_helpers.join("");

        let dispatch = format!(
            "{extern_block}{helpers_block}\
             #[inline(always)]\n\
             pub fn {rust_fn_name}({}) -> {ret_fol_ty} {{\n\
                 static __FOL_ASM_SEL: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);\n\
                 #[cold]\n\
                 fn __resolve() -> u8 {{\n\
                     let __s =\n{}\n        ;\n\
                     __FOL_ASM_SEL.store(__s, core::sync::atomic::Ordering::Relaxed);\n\
                     __s\n\
                 }}\n\
                 let mut __sel = __FOL_ASM_SEL.load(core::sync::atomic::Ordering::Relaxed);\n\
                 if __sel == 0 {{\n\
                     __sel = __resolve();\n\
                 }}\n\
                 match __sel {{\n{}\n    }}\n\
             }}\n",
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
                &full_param_types,
                sig.return_type,
                &ret_fol_ty,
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
        (Arch::Riscv64, RegClass::Vec) if id < 32 => Some(format!("v{id}")),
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

fn is_known_pure_inline_mnemonic(arch: Arch, mnemonic: &str) -> bool {
    match arch {
        Arch::X86_64 => matches!(
            mnemonic,
            "mov"
                | "movzx"
                | "movsx"
                | "movsxd"
                | "lea"
                | "xchg"
                | "add"
                | "sub"
                | "imul"
                | "mul"
                | "inc"
                | "dec"
                | "neg"
                | "and"
                | "or"
                | "xor"
                | "not"
                | "test"
                | "cmp"
                | "shl"
                | "shr"
                | "sar"
                | "sal"
                | "rol"
                | "ror"
                | "shld"
                | "shrd"
                | "bt"
                | "bts"
                | "btr"
                | "btc"
                | "bsf"
                | "bsr"
                | "tzcnt"
                | "lzcnt"
                | "popcnt"
                | "bswap"
                | "cbw"
                | "cwde"
                | "cdqe"
                | "cwd"
                | "cdq"
                | "cqo"
                | "andn"
                | "bextr"
                | "blsi"
                | "blsmsk"
                | "blsr"
                | "bzhi"
                | "mulx"
                | "pdep"
                | "pext"
                | "rorx"
                | "sarx"
                | "shlx"
                | "shrx"
                | "cmove"
                | "cmovne"
                | "cmovl"
                | "cmovle"
                | "cmovg"
                | "cmovge"
                | "cmova"
                | "cmovae"
                | "cmovb"
                | "cmovbe"
                | "cmovs"
                | "cmovns"
                | "sete"
                | "setne"
                | "setl"
                | "setle"
                | "setg"
                | "setge"
                | "seta"
                | "setae"
                | "setb"
                | "setbe"
                | "sets"
                | "setns"
                | "movss"
                | "movsd"
                | "movaps"
                | "movups"
                | "movapd"
                | "movupd"
                | "movd"
                | "movq"
                | "movdqa"
                | "movdqu"
                | "addss"
                | "addsd"
                | "subss"
                | "subsd"
                | "mulss"
                | "mulsd"
                | "divss"
                | "divsd"
                | "sqrtss"
                | "sqrtsd"
                | "minss"
                | "minsd"
                | "maxss"
                | "maxsd"
                | "xorps"
                | "xorpd"
                | "andps"
                | "andpd"
                | "orps"
                | "orpd"
                | "cvtss2sd"
                | "cvtsd2ss"
                | "cvtsi2ss"
                | "cvtsi2sd"
                | "cvttss2si"
                | "cvttsd2si"
                | "pxor"
                | "pand"
                | "por"
        ),
        Arch::Aarch64 => matches!(
            mnemonic,
            "mov"
                | "movz"
                | "movn"
                | "movk"
                | "mvn"
                | "add"
                | "adds"
                | "sub"
                | "subs"
                | "neg"
                | "negs"
                | "mul"
                | "madd"
                | "msub"
                | "umulh"
                | "smulh"
                | "and"
                | "ands"
                | "orr"
                | "orn"
                | "eor"
                | "eon"
                | "bic"
                | "bics"
                | "lsl"
                | "lsr"
                | "asr"
                | "ror"
                | "extr"
                | "clz"
                | "rbit"
                | "rev"
                | "rev16"
                | "rev32"
                | "cnt"
                | "sxtb"
                | "sxth"
                | "sxtw"
                | "uxtb"
                | "uxth"
                | "uxtw"
                | "bfm"
                | "sbfm"
                | "ubfm"
                | "ubfx"
                | "sbfx"
                | "bfi"
                | "bfxil"
                | "cmp"
                | "cmn"
                | "tst"
                | "csel"
                | "csinc"
                | "csinv"
                | "csneg"
                | "cset"
                | "fmov"
                | "fadd"
                | "fsub"
                | "fmul"
                | "fdiv"
                | "fneg"
                | "fabs"
                | "fsqrt"
                | "fcvt"
                | "scvtf"
                | "ucvtf"
                | "fcvtzs"
                | "fcvtzu"
        ),
        Arch::Riscv64 => matches!(
            mnemonic,
            "mv" | "li"
                | "lui"
                | "auipc"
                | "add"
                | "addi"
                | "addw"
                | "addiw"
                | "sub"
                | "subw"
                | "neg"
                | "negw"
                | "mul"
                | "mulh"
                | "mulhu"
                | "mulhsu"
                | "mulw"
                | "and"
                | "andi"
                | "or"
                | "ori"
                | "xor"
                | "xori"
                | "not"
                | "sll"
                | "slli"
                | "sllw"
                | "slliw"
                | "srl"
                | "srli"
                | "srlw"
                | "srliw"
                | "sra"
                | "srai"
                | "sraw"
                | "sraiw"
                | "slt"
                | "slti"
                | "sltu"
                | "sltiu"
                | "seqz"
                | "snez"
                | "sltz"
                | "sgtz"
                | "sext.w"
                | "zext.w"
                | "clz"
                | "ctz"
                | "cpop"
                | "clzw"
                | "ctzw"
                | "cpopw"
                | "andn"
                | "orn"
                | "xnor"
                | "rol"
                | "ror"
                | "rori"
                | "rolw"
                | "rorw"
                | "min"
                | "minu"
                | "max"
                | "maxu"
                | "rev8"
                | "orc.b"
                | "fmv.s"
                | "fmv.d"
                | "fadd.s"
                | "fadd.d"
                | "fsub.s"
                | "fsub.d"
                | "fmul.s"
                | "fmul.d"
                | "fdiv.s"
                | "fdiv.d"
                | "fsqrt.s"
                | "fsqrt.d"
                | "fcvt.d.s"
                | "fcvt.s.d"
                | "fcvt.d.l"
                | "fcvt.l.d"
        ),
    }
}

fn inline_asm_abi_type_name(abi_ty: AbiType, is_fp: bool) -> &'static str {
    if is_fp {
        if abi_ty == AbiType::F32 {
            "f32"
        } else {
            "f64"
        }
    } else {
        "u64"
    }
}

pub(crate) fn can_inline_asm_body(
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
    if spec.param_names.len() != sig_params.len() {
        return None;
    }
    let mut abi_params = Vec::with_capacity(sig_params.len());
    let mut has_ptr_or_mut = false;
    for (pname, &pty_id) in spec.param_names.iter().zip(sig_params.iter()) {
        let abi_ty = lowered_type_to_asma_abi_param(type_table, pty_id)?;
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
        Some(rt_id) => lowered_type_to_asma_abi_ret(type_table, rt_id)?,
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

    // Require all params and return to live in registers without conflicting widths.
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
    let ret_reg_desc = match &ret_loc {
        Some(AbiLocation::Reg { name, is_fp, .. }) => {
            let (asm_reg, key) = inline_asm_reg_and_key(arch, name, *is_fp)?;
            let asm_ty = inline_asm_abi_type_name(asma_sig.ret, *is_fp);
            Some((asm_reg, key, asm_ty))
        }
        _ => None,
    };
    for (_, p_abi_ty, loc) in &param_locs {
        let AbiLocation::Reg { name, is_fp, .. } = loc else {
            return None;
        };
        let (asm_reg, reg_key) = inline_asm_reg_and_key(arch, name, *is_fp)?;
        let p_asm_ty = inline_asm_abi_type_name(*p_abi_ty, *is_fp);
        if let Some((ret_asm_reg, ret_key, ret_asm_ty)) = &ret_reg_desc {
            if ret_key == &reg_key && (ret_asm_reg != &asm_reg || *ret_asm_ty != p_asm_ty) {
                return None;
            }
        }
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
                if !is_known_pure_inline_mnemonic(arch, m) {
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
    ret_is_bool: bool,
    type_table: &LoweredTypeTable,
    target_arch: TargetArch,
) -> Option<String> {
    try_render_inline_core_asm_with_header(
        spec,
        arm,
        "#[inline(always)]\npub fn",
        rust_fn_name,
        fn_params,
        call_args,
        sig_params,
        sig_ret,
        ret_fol_ty,
        ret_is_bool,
        type_table,
        target_arch,
    )
}

#[allow(clippy::too_many_arguments)]
fn try_render_inline_core_asm_with_header(
    spec: &LoweredAsmSpec,
    arm: &LoweredAsmArm,
    fn_header: &str,
    rust_fn_name: &str,
    fn_params: &[String],
    call_args: &[String],
    sig_params: &[LoweredTypeId],
    sig_ret: Option<LoweredTypeId>,
    ret_fol_ty: &str,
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
            let asm_ty = inline_asm_abi_type_name(asma_sig.ret, *is_fp).to_string();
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
        let p_asm_ty = inline_asm_abi_type_name(*p_abi_ty, *is_fp);
        let in_expr = if *is_fp {
            call_args[idx].clone()
        } else if matches!(p_abi_ty, AbiType::Ptr) {
            format!("({}) as usize as u64", call_args[idx])
        } else {
            format!("({}) as u64", call_args[idx])
        };

        if let Some((ret_asm_reg, ret_key, _, ret_asm_ty)) = &ret_info {
            if ret_key == &reg_key {
                if ret_asm_reg == &asm_reg && ret_asm_ty == p_asm_ty {
                    asm_ops.push(format!("inout(\"{asm_reg}\") ({in_expr}) => __asm_ret"));
                    ret_bound = true;
                } else {
                    return None;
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
        "{fn_header} {rust_fn_name}({}) -> {ret_fol_ty} {{\n\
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
pub fn emit_workspace_asm_objects(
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
            let inline_sig = if spec.inline_hint {
                routine.signature.and_then(|sig_id| {
                    let LoweredType::Routine(sig) = type_table.get(sig_id)? else {
                        return None;
                    };
                    if sig.error_type.is_some() {
                        return None;
                    }
                    let full_params: Vec<LoweredTypeId> = routine
                        .receiver_type
                        .into_iter()
                        .chain(sig.params.iter().copied())
                        .collect();
                    Some((full_params, sig.return_type))
                })
            } else {
                None
            };
            if !feature_arms.is_empty() {
                let arch = fol_arch_to_asma(target_arch);
                for (idx, arm) in feature_arms.into_iter().enumerate() {
                    let inlined = inline_sig.as_ref().is_some_and(|(params, ret)| {
                        arch.and_then(|a| feature_arm_target_features(a, arm))
                            .is_some()
                            && can_inline_asm_body(spec, arm, params, *ret, type_table, target_arch)
                                .is_some()
                    });
                    if !inlined {
                        active_routines.push((
                            routine,
                            spec,
                            arm,
                            format!("{}__f{idx}", spec.link_symbol),
                        ));
                    }
                }
                if let Some(base) = baseline_arm {
                    let inlined = inline_sig.as_ref().is_some_and(|(params, ret)| {
                        can_inline_asm_body(spec, base, params, *ret, type_table, target_arch)
                            .is_some()
                    });
                    if !inlined {
                        active_routines.push((
                            routine,
                            spec,
                            base,
                            format!("{}__base", spec.link_symbol),
                        ));
                    }
                }
            } else if let Some(arm) = baseline_arm {
                let inlined = inline_sig.as_ref().is_some_and(|(params, ret)| {
                    can_inline_asm_body(spec, arm, params, *ret, type_table, target_arch).is_some()
                });
                if inlined {
                    continue;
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
            super::build::write_bytes_atomically(&obj_path, &obj_bytes).map_err(|e| {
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

        if sig.error_type.is_some() {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!(
                    "asm routine '{}' cannot declare a recoverable error type",
                    routine.name
                ),
            ));
        }
        let full_param_types: Vec<LoweredTypeId> = routine
            .receiver_type
            .into_iter()
            .chain(sig.params.iter().copied())
            .collect();
        let mut abi_params = Vec::with_capacity(full_param_types.len());
        for (pname, &pty_id) in spec.param_names.iter().zip(full_param_types.iter()) {
            let abi_ty = lowered_type_to_asma_abi_param(type_table, pty_id).ok_or_else(|| {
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
            Some(rt_id) => lowered_type_to_asma_abi_ret(type_table, rt_id).ok_or_else(|| {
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
            Some(raw) => CallingConv::parse_for_arch(raw, target_spec.arch).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "unknown calling convention '{raw}' for arch '{}' in asm routine '{}'",
                        target_spec.arch, routine.name
                    ),
                )
            })?,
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
        super::build::write_bytes_atomically(&obj_path, &obj_bytes).map_err(|e| {
            BackendError::new(
                BackendErrorKind::EmissionFailure,
                format!("failed to write asm object '{}': {e}", obj_path.display()),
            )
        })?;
    }
    emitted_objs.push(obj_path);
    Ok(emitted_objs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::sample_lowered_workspace;
    use fol_lower::{
        LoweredAsmArm, LoweredAsmSpec, LoweredBuiltinType, LoweredLocal, LoweredLocalId,
        LoweredRoutine, LoweredRoutineId, LoweredRoutineType, LoweredType, LoweredTypeTable,
    };
    use fol_types::{FloatWidth, IntWidth, ResolvedTarget, TargetArch};
    use std::collections::BTreeMap;

    fn make_spec(
        body: &str,
        arch: &str,
        param_names: &[&str],
        abi: Option<&str>,
    ) -> LoweredAsmSpec {
        LoweredAsmSpec {
            arms: vec![LoweredAsmArm {
                arch: arch.to_string(),
                features: Vec::new(),
                body: body.to_string(),
                body_line: 1,
                body_col: 1,
            }],
            has_fallback: false,
            link_symbol: "test_asm_sym".to_string(),
            param_names: param_names.iter().map(|s| s.to_string()).collect(),
            abi: abi.map(str::to_string),
            allow_unsaved: false,
            inline_hint: true,
            layout_consts: BTreeMap::new(),
            external_file: None,
        }
    }

    fn workspace_with_asm_routine(
        name: &str,
        spec: LoweredAsmSpec,
    ) -> (LoweredWorkspace, LoweredRoutine) {
        let base = sample_lowered_workspace();
        let mut table = base.type_table().clone();
        let i64_id = table.intern(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I64)));
        let sig_id = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![i64_id],
            return_type: Some(i64_id),
            error_type: None,
        }));
        let entry_id = base.entry_package().identity.clone();
        let unit_id = base.entry_package().source_units[0].source_unit_id;
        let mut routine =
            LoweredRoutine::new(LoweredRoutineId(99), name, fol_lower::LoweredBlockId(0));
        routine.source_unit_id = Some(unit_id);
        routine.signature = Some(sig_id);
        routine.params.push(LoweredLocalId(0));
        routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(i64_id),
            name: Some("x".to_string()),
        });
        routine.asm_spec = Some(spec);

        let mut packages = BTreeMap::new();
        for pkg in base.packages() {
            let mut cloned = pkg.clone();
            if cloned.identity == entry_id {
                cloned.routine_decls.insert(routine.id, routine.clone());
            }
            packages.insert(cloned.identity.clone(), cloned);
        }
        let ws = LoweredWorkspace::new(
            entry_id,
            packages,
            base.entry_candidates().to_vec(),
            table,
            base.source_map().clone(),
            base.recoverable_abi().clone(),
        );
        (ws, routine)
    }

    #[test]
    fn inline_float_to_float_uses_inout_without_register_conflict() {
        let mut table = LoweredTypeTable::new();
        let flt_id = table.intern(LoweredType::Builtin(LoweredBuiltinType::Float(
            FloatWidth::DEFAULT,
        )));
        let spec = make_spec("addsd $x, $x\nret", "x86_64", &["x"], None);
        let rendered = try_render_inline_core_asm(
            &spec,
            &spec.arms[0],
            "fn_double_f",
            &["x: rt::FolFloat".to_string()],
            &["x".to_string()],
            &[flt_id],
            Some(flt_id),
            "rt::FolFloat",
            false,
            &table,
            TargetArch::X86_64,
        )
        .expect("matching flt -> flt should inline cleanly");
        assert!(rendered.contains("inout(\"xmm0\") (x) => __asm_ret"));
        assert!(!rendered.contains("lateout(\"xmm0\")"));
    }

    #[test]
    fn overlapping_mixed_width_float_param_and_return_falls_back_out_of_line() {
        let mut table = LoweredTypeTable::new();
        let f32_id = table.intern(LoweredType::Builtin(LoweredBuiltinType::Float(
            FloatWidth::F32,
        )));
        let f64_id = table.intern(LoweredType::Builtin(LoweredBuiltinType::Float(
            FloatWidth::F64,
        )));
        let spec = make_spec("cvtss2sd xmm0, xmm0\nret", "x86_64", &["x"], None);
        assert!(
            can_inline_asm_body(
                &spec,
                &spec.arms[0],
                &[f32_id],
                Some(f64_id),
                &table,
                TargetArch::X86_64
            )
            .is_none(),
            "mixed-width xmm0 overlap must not inline"
        );
    }

    #[test]
    fn non_allowlisted_instructions_do_not_emit_pure() {
        assert!(!is_known_pure_inline_mnemonic(Arch::X86_64, "rdrand"));
        assert!(!is_known_pure_inline_mnemonic(Arch::X86_64, "rdseed"));
        assert!(!is_known_pure_inline_mnemonic(Arch::Aarch64, "mrs"));
        assert!(!is_known_pure_inline_mnemonic(Arch::Riscv64, "csrr"));
        assert!(!is_known_pure_inline_mnemonic(Arch::Riscv64, "rdcycle"));
        assert!(!is_known_pure_inline_mnemonic(Arch::Riscv64, "rdtime"));
        assert!(is_known_pure_inline_mnemonic(Arch::X86_64, "popcnt"));

        let mut table = LoweredTypeTable::new();
        let i64_id = table.intern(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I64)));
        let spec = make_spec("rdtsc\nret", "x86_64", &[], None);
        let rendered = try_render_inline_core_asm(
            &spec,
            &spec.arms[0],
            "fn_rdtsc",
            &[],
            &[],
            &[],
            Some(i64_id),
            "i64",
            false,
            &table,
            TargetArch::X86_64,
        )
        .expect("rdtsc should still inline without pure");
        assert!(
            !rendered.contains("pure"),
            "unexpected pure in:\n{rendered}"
        );
    }

    #[test]
    fn riscv64_vec_registers_have_canonical_inline_names() {
        assert_eq!(
            canonical_inline_reg(Arch::Riscv64, RegClass::Vec, 0),
            Some("v0".to_string())
        );
        assert_eq!(
            canonical_inline_reg(Arch::Riscv64, RegClass::Vec, 31),
            Some("v31".to_string())
        );
        assert_eq!(canonical_inline_reg(Arch::Riscv64, RegClass::Vec, 32), None);
    }

    #[test]
    fn unknown_abi_in_object_emission_returns_error() {
        let mut spec = make_spec("mov rax, $x\nret", "x86_64", &["x"], Some("bogus_cc"));
        spec.inline_hint = false;
        let (ws, _) = workspace_with_asm_routine("bad_abi", spec);

        let session = BackendSession::new(ws);
        let config = BackendConfig {
            machine_target: ResolvedTarget::resolve("x86_64-unknown-linux-gnu").unwrap(),
            ..Default::default()
        };
        let fixture = fol_testkit::TempFixture::new("fol_asm_unknown_abi");
        let err = emit_workspace_asm_objects(&session, &config, fixture.path())
            .expect_err("unknown .abi must error");
        assert!(err
            .message()
            .contains("unknown calling convention 'bogus_cc'"));
    }

    #[test]
    fn managed_pointer_is_rejected_for_inline_asm_abi_ptr() {
        let mut table = LoweredTypeTable::new();
        let i64_id = table.intern(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I64)));
        let raw_ptr = table.intern(LoweredType::Pointer {
            target: i64_id,
            raw: true,
            shared: false,
            weak: false,
            sync: false,
            mutable: false,
        });
        let unique_ptr = table.intern(LoweredType::Pointer {
            target: i64_id,
            raw: false,
            shared: false,
            weak: false,
            sync: false,
            mutable: false,
        });
        assert_eq!(
            lowered_type_to_asma_abi_param(&table, raw_ptr),
            Some(AbiType::Ptr)
        );
        assert_eq!(
            lowered_type_to_asma_abi_ret(&table, raw_ptr),
            Some(AbiType::Ptr)
        );
        assert_eq!(lowered_type_to_asma_abi_param(&table, unique_ptr), None);
        assert_eq!(lowered_type_to_asma_abi_ret(&table, unique_ptr), None);
    }

    #[test]
    fn c_archive_and_wasm_runtime_templates_are_portable() {
        assert!(super::super::c_archive::CRATE_ROOT.contains("target_arch = \"x86_64\""));
        assert!(super::super::c_archive::CRATE_ROOT.contains("ud2"));
        assert!(super::super::c_archive::CRATE_ROOT.contains("udf #0"));
        assert!(super::super::c_archive::CRATE_ROOT.contains("ebreak"));
        let wasm_rt = include_str!("wasm_runtime.rs");
        assert!(!wasm_rt.contains("without_provenance_mut"));
        assert!(wasm_rt.contains("with_exposed_provenance_mut"));
        let rv64_s = include_str!("boards/qemu_virt_rv64.S");
        assert!(rv64_s.contains("csrs sstatus, t0"));
        assert!(rv64_s.contains("addi sp, sp, -320"));
        assert!(rv64_s.contains("addi sp, sp, 320"));
        assert!(rv64_s.contains("csrr t1, fcsr"));
        assert!(rv64_s.contains("csrw fcsr, t1"));
        assert!(rv64_s.contains("fsd ft0,"));
        assert!(rv64_s.contains("fld ft0,"));
        assert!(rv64_s.contains("fsd fa7,"));
        assert!(rv64_s.contains("fld fa7,"));
        assert!(rv64_s.contains("fsd ft11,"));
        assert!(rv64_s.contains("fld ft11,"));
    }

    #[test]
    fn portable_backends_reject_attached_asm_sources() {
        let make_plan = |target: crate::ResolvedTarget,
                         kind: fol_build::plan::ResolvedArtifactKind,
                         board: Option<fol_types::TargetBoard>,
                         asm_sources: Vec<String>| {
            fol_build::plan::ResolvedArtifactPlan {
                name: "demo".to_string(),
                kind,
                provenance: Default::default(),
                root_source: "src/main.fol".to_string(),
                inputs: Vec::new(),
                fol_model: fol_build::artifact::BuildArtifactFolModel::Core,
                target,
                optimize: fol_build::option::BuildOptimizeMode::Debug,
                board,
                abi: Default::default(),
                link_plan: Default::default(),
                native_attachments: fol_build::artifact::BuildArtifactNativeAttachmentSet {
                    include_paths: Vec::new(),
                    library_paths: Vec::new(),
                    link_inputs: Vec::new(),
                    asm_sources,
                },
                outputs: Vec::new(),
                installs: Vec::new(),
            }
        };

        let board = fol_types::TargetBoard::QemuVirtRv64;
        let board_target = crate::ResolvedTarget::resolve(board.rust_target_triple()).unwrap();
        let mut board_cfg = crate::BackendConfig {
            machine_target: board_target.clone(),
            fol_model: crate::BackendFolModel::Core,
            build_profile: crate::BackendBuildProfile::Debug,
            artifact_plan: Some(make_plan(
                board_target.clone(),
                fol_build::plan::ResolvedArtifactKind::Executable,
                Some(board),
                Vec::new(),
            )),
            ..crate::BackendConfig::default()
        };
        assert!(super::super::freestanding::validate_config(&board_cfg, board).is_ok());
        board_cfg
            .artifact_plan
            .as_mut()
            .unwrap()
            .native_attachments
            .asm_sources
            .push("extra.asm".to_string());
        assert_eq!(
            super::super::freestanding::validate_config(&board_cfg, board)
                .unwrap_err()
                .kind(),
            crate::BackendErrorKind::Unsupported
        );

        let c_target = crate::ResolvedTarget::resolve("thumbv7em-none-eabi").unwrap();
        let mut c_cfg = crate::BackendConfig {
            machine_target: c_target.clone(),
            fol_model: crate::BackendFolModel::Core,
            build_profile: crate::BackendBuildProfile::Debug,
            abi_exports: Some(crate::AbiExportRequestSet {
                major: 1,
                minor: 0,
                exports: vec![fol_lower::abi::AbiExportRequest {
                    routine: "api::ping".to_string(),
                    symbol: "fol_demo_ping".to_string(),
                    handle: None,
                }],
            }),
            artifact_plan: Some(make_plan(
                c_target.clone(),
                fol_build::plan::ResolvedArtifactKind::StaticLibrary,
                None,
                Vec::new(),
            )),
            ..crate::BackendConfig::default()
        };
        assert!(super::super::c_archive::validate_config(&c_cfg).is_ok());
        c_cfg
            .artifact_plan
            .as_mut()
            .unwrap()
            .native_attachments
            .asm_sources
            .push("extra.asm".to_string());
        assert_eq!(
            super::super::c_archive::validate_config(&c_cfg)
                .unwrap_err()
                .kind(),
            crate::BackendErrorKind::Unsupported
        );

        let wasm_target = crate::ResolvedTarget::resolve("wasm32-unknown-unknown").unwrap();
        let mut wasm_cfg = crate::BackendConfig {
            machine_target: wasm_target.clone(),
            fol_model: crate::BackendFolModel::Core,
            build_profile: crate::BackendBuildProfile::Debug,
            artifact_plan: Some(make_plan(
                wasm_target.clone(),
                fol_build::plan::ResolvedArtifactKind::Executable,
                None,
                Vec::new(),
            )),
            ..crate::BackendConfig::default()
        };
        assert!(super::super::wasm::validate_config(&wasm_cfg).is_ok());
        wasm_cfg
            .artifact_plan
            .as_mut()
            .unwrap()
            .native_attachments
            .asm_sources
            .push("extra.asm".to_string());
        assert_eq!(
            super::super::wasm::validate_config(&wasm_cfg)
                .unwrap_err()
                .kind(),
            crate::BackendErrorKind::Unsupported
        );
    }

    #[test]
    fn freestanding_rejects_out_of_line_asm_on_rv64_board_and_c_archive() {
        let mut spec = make_spec("mv a0, $x\nret", "riscv64", &["x"], None);
        spec.inline_hint = false;
        let (ws, routine) = workspace_with_asm_routine("rv64_ool", spec);

        let mut seen = BTreeSet::new();
        let rv64_err = super::super::freestanding::validate_routine_for_test(
            &ws,
            super::super::freestanding::PortableEnvironment::Board(
                fol_types::TargetBoard::QemuVirtRv64,
            ),
            &routine,
            &mut seen,
        );
        assert!(
            rv64_err.is_err(),
            "out-of-line rv64 asm must be rejected on board"
        );

        let mut seen2 = BTreeSet::new();
        let carch_err = super::super::freestanding::validate_routine_for_test(
            &ws,
            super::super::freestanding::PortableEnvironment::CArchive {
                certified_import: false,
            },
            &routine,
            &mut seen2,
        );
        assert!(
            carch_err.is_err(),
            "asm without fallback must be rejected on CArchive"
        );
    }

    #[test]
    fn feature_arm_sorting_prefers_wider_isa_over_feature_count() {
        let mut spec = make_spec("mov rax, $x\nret", "x86_64", &["x"], None);
        spec.arms = vec![
            fol_lower::LoweredAsmArm {
                arch: "x86_64".to_string(),
                features: vec!["sse4.2".to_string(), "popcnt".to_string()],
                body: "mov rax, $x\nret".to_string(),
                body_line: 1,
                body_col: 1,
            },
            fol_lower::LoweredAsmArm {
                arch: "x86_64".to_string(),
                features: vec!["avx2".to_string()],
                body: "mov rax, $x\nret".to_string(),
                body_line: 1,
                body_col: 1,
            },
            fol_lower::LoweredAsmArm {
                arch: "x86_64".to_string(),
                features: vec!["avx512f".to_string()],
                body: "mov rax, $x\nret".to_string(),
                body_line: 1,
                body_col: 1,
            },
            fol_lower::LoweredAsmArm {
                arch: "x86_64".to_string(),
                features: Vec::new(),
                body: "mov rax, $x\nret".to_string(),
                body_line: 1,
                body_col: 1,
            },
        ];
        let (feature_arms, baseline) = matching_asm_arms(&spec, TargetArch::X86_64);
        assert!(baseline.is_some());
        let ordered: Vec<&[String]> = feature_arms.iter().map(|a| a.features.as_slice()).collect();
        assert_eq!(
            ordered,
            vec![
                &["avx512f".to_string()][..],
                &["avx2".to_string()][..],
                &["sse4.2".to_string(), "popcnt".to_string()][..],
            ]
        );
    }

    #[test]
    fn inline_feature_arm_emits_target_feature_helper_without_extern_c() {
        let mut table = LoweredTypeTable::new();
        let i64_ty = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let mut spec = make_spec("mov rax, $x\nret", "x86_64", &["x"], None);
        spec.inline_hint = true;
        spec.arms = vec![
            fol_lower::LoweredAsmArm {
                arch: "x86_64".to_string(),
                features: vec!["popcnt".to_string()],
                body: "popcnt rax, $x\nret".to_string(),
                body_line: 1,
                body_col: 1,
            },
            fol_lower::LoweredAsmArm {
                arch: "x86_64".to_string(),
                features: Vec::new(),
                body: "mov rax, $x\nret".to_string(),
                body_line: 1,
                body_col: 1,
            },
        ];
        let feats = feature_arm_target_features(Arch::X86_64, &spec.arms[0]).unwrap();
        assert_eq!(feats, vec!["popcnt"]);
        let rendered = try_render_inline_core_asm_with_header(
            &spec,
            &spec.arms[0],
            "#[target_feature(enable = \"popcnt\")]\n#[inline]\nunsafe fn",
            "pop_fast__f0",
            &["x: i64".to_string()],
            &["x".to_string()],
            &[i64_ty],
            Some(i64_ty),
            "i64",
            false,
            &table,
            TargetArch::X86_64,
        )
        .expect("popcnt feature arm should inline with target_feature");
        assert!(rendered.contains("#[target_feature(enable = \"popcnt\")]"));
        assert!(rendered.contains("core::arch::asm!"));
    }
}
