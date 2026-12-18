//! Differential equivalence verification for `asm` routines against their FOL
//! `fallback` bodies (`fol tool asm verify`).

use crate::{
    FrontendCommandResult, FrontendConfig, FrontendError, FrontendErrorKind, FrontendResult,
};
use fol_backend::{
    build_generated_crate_with_rustc, emit_generated_crate_skeleton_for_config,
    emit_workspace_asm_objects, mangle_routine_name, plan_namespace_layouts, plan_package_layouts,
    prepare_backend_build_paths, write_generated_crate, BackendBuildProfile, BackendConfig,
    BackendFolModel, BackendProductKind, BackendSession,
};
use fol_lower::{
    LoweredBuiltinType, LoweredType, LoweredTypeId, LoweredTypeTable, LoweredWorkspace,
};
use fol_types::{FloatWidth, IntWidth, ResolvedTarget, TargetArch};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static VERIFY_RUN_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug)]
enum ScalarKind {
    Int(IntWidth),
    Float(FloatWidth),
    Bool,
}

impl ScalarKind {
    fn rust_ty(self) -> &'static str {
        match self {
            ScalarKind::Int(IntWidth::I8) => "i8",
            ScalarKind::Int(IntWidth::I16) => "i16",
            ScalarKind::Int(IntWidth::I32) => "i32",
            ScalarKind::Int(IntWidth::I64 | IntWidth::Arch) => "i64",
            ScalarKind::Int(IntWidth::I128) => "i128",
            ScalarKind::Int(IntWidth::U8) => "u8",
            ScalarKind::Int(IntWidth::U16) => "u16",
            ScalarKind::Int(IntWidth::U32) => "u32",
            ScalarKind::Int(IntWidth::U64 | IntWidth::UArch) => "u64",
            ScalarKind::Int(IntWidth::U128) => "u128",
            ScalarKind::Float(FloatWidth::F32) => "f32",
            ScalarKind::Float(FloatWidth::F64 | FloatWidth::Arch) => "f64",
            ScalarKind::Bool => "bool",
        }
    }

    fn is_float(self) -> bool {
        matches!(self, ScalarKind::Float(_))
    }
}

#[derive(Clone, Debug)]
enum ParamKind {
    Scalar(ScalarKind),
    VecBor {
        elem: ScalarKind,
        mutable: bool,
    },
    VecVal {
        elem: ScalarKind,
    },
    Arr {
        elem: ScalarKind,
        size: usize,
        borrowed: bool,
        mutable: bool,
    },
    PairedLen {
        vec_param_idx: usize,
        width: IntWidth,
    },
}

#[derive(Clone, Debug)]
enum RetKind {
    Unit,
    Scalar(ScalarKind),
}

struct VerifyTarget {
    display_name: String,
    asm_path: String,
    fb_path: String,
    params: Vec<ParamKind>,
    ret: RetKind,
}

fn classify_scalar(table: &LoweredTypeTable, id: LoweredTypeId) -> Option<ScalarKind> {
    match table.get(id)? {
        LoweredType::Builtin(LoweredBuiltinType::Int(w)) => Some(ScalarKind::Int(*w)),
        LoweredType::Builtin(LoweredBuiltinType::Float(w)) => Some(ScalarKind::Float(*w)),
        LoweredType::Builtin(LoweredBuiltinType::Bool) => Some(ScalarKind::Bool),
        _ => None,
    }
}

fn classify_params(
    table: &LoweredTypeTable,
    param_types: &[LoweredTypeId],
) -> Option<Vec<ParamKind>> {
    let mut out = Vec::with_capacity(param_types.len());
    let mut idx = 0usize;
    while idx < param_types.len() {
        let tid = param_types[idx];
        if let Some(s) = classify_scalar(table, tid) {
            out.push(ParamKind::Scalar(s));
            idx += 1;
            continue;
        }
        match table.get(tid)? {
            LoweredType::Borrowed { inner, mutable } => match table.get(*inner)? {
                LoweredType::Vector { element_type } => {
                    let elem = classify_scalar(table, *element_type)?;
                    let vec_idx = out.len();
                    out.push(ParamKind::VecBor {
                        elem,
                        mutable: *mutable,
                    });
                    if let Some(&next_tid) = param_types.get(idx + 1) {
                        if let Some(LoweredType::Builtin(LoweredBuiltinType::Int(w))) =
                            table.get(next_tid)
                        {
                            out.push(ParamKind::PairedLen {
                                vec_param_idx: vec_idx,
                                width: *w,
                            });
                            idx += 2;
                            continue;
                        }
                    }
                    idx += 1;
                }
                LoweredType::Array { element_type, size } => {
                    let elem = classify_scalar(table, *element_type)?;
                    out.push(ParamKind::Arr {
                        elem,
                        size: (*size)?,
                        borrowed: true,
                        mutable: *mutable,
                    });
                    idx += 1;
                }
                _ => return None,
            },
            LoweredType::Vector { element_type } => {
                let elem = classify_scalar(table, *element_type)?;
                out.push(ParamKind::VecVal { elem });
                idx += 1;
            }
            LoweredType::Array { element_type, size } => {
                let elem = classify_scalar(table, *element_type)?;
                out.push(ParamKind::Arr {
                    elem,
                    size: (*size)?,
                    borrowed: false,
                    mutable: false,
                });
                idx += 1;
            }
            _ => return None,
        }
    }
    Some(out)
}

fn classify_ret(table: &LoweredTypeTable, ret: Option<LoweredTypeId>) -> Option<RetKind> {
    match ret {
        None => Some(RetKind::Unit),
        Some(id) => classify_scalar(table, id).map(RetKind::Scalar),
    }
}

fn host_asma_arch(target: &ResolvedTarget) -> Option<asma::target::Arch> {
    match target.arch() {
        TargetArch::X86_64 => Some(asma::target::Arch::X86_64),
        TargetArch::Aarch64 => Some(asma::target::Arch::Aarch64),
        TargetArch::Riscv64Gc => Some(asma::target::Arch::Riscv64),
        TargetArch::ThumbV7em | TargetArch::Wasm32 => None,
    }
}

fn load_lowered_for_path(
    target_path: &Path,
    config: &FrontendConfig,
) -> FrontendResult<(LoweredWorkspace, BackendFolModel)> {
    if target_path.is_file() {
        let mut stream =
            fol_stream::FileStream::from_file(target_path.to_str().ok_or_else(|| {
                FrontendError::new(FrontendErrorKind::InvalidInput, "non-UTF-8 path")
            })?)
            .map_err(|e| FrontendError::new(FrontendErrorKind::CommandFailed, e.to_string()))?;
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = fol_parser::ast::AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .map_err(FrontendError::from_errors)?;
        let resolved =
            fol_resolver::resolve_package_workspace(syntax).map_err(FrontendError::from_errors)?;
        let typed = fol_typecheck::Typechecker::new()
            .check_resolved_workspace(resolved)
            .map_err(FrontendError::from_errors)?;
        let lowered = fol_lower::Lowerer::new()
            .lower_typed_workspace(typed)
            .map_err(FrontendError::from_errors)?;
        return Ok((lowered, BackendFolModel::Memo));
    }

    let mut effective_config = config.clone();
    effective_config.working_directory = target_path.to_path_buf();
    let discovered = crate::require_discovered_root(target_path)?;
    let workspace = crate::load_frontend_workspace(&discovered, &effective_config)?;
    let member = workspace.members.first().ok_or_else(|| {
        FrontendError::new(
            FrontendErrorKind::InvalidInput,
            "workspace has no member packages to verify",
        )
    })?;
    let (fol_model, scopes) =
        crate::compile::member_check_scopes(Some(&workspace), &member.root, &effective_config)?;
    let scope = scopes.first().ok_or_else(|| {
        FrontendError::new(
            FrontendErrorKind::InvalidInput,
            "package has no checkable build scopes",
        )
    })?;
    let (_proof_input, lowered) = crate::compile::front_end_member(
        &workspace,
        &effective_config,
        &member.root,
        &scope.root,
        fol_model,
        scope.board,
        scope.browser_wasm,
        scope.pointer_width,
        Some(&scope.target),
        Some(&scope.c_imports),
    )?;
    Ok((lowered, fol_model))
}

fn render_scalar_gen(kind: ScalarKind, sample_expr: &str) -> String {
    match kind {
        ScalarKind::Bool => format!("if {sample_expr} < 2 {{ {sample_expr} == 1 }} else {{ (rng.next() & 1) == 1 }}"),
        ScalarKind::Int(IntWidth::I8) => format!(
            "match {sample_expr} {{ 0 => 0i8, 1 => 1, 2 => -1, 3 => i8::MIN, 4 => i8::MAX, 5 => i8::MIN + 1, 6 => i8::MAX - 1, _ => rng.next() as i8 }}"
        ),
        ScalarKind::Int(IntWidth::I16) => format!(
            "match {sample_expr} {{ 0 => 0i16, 1 => 1, 2 => -1, 3 => i16::MIN, 4 => i16::MAX, 5 => i16::MIN + 1, 6 => i16::MAX - 1, _ => rng.next() as i16 }}"
        ),
        ScalarKind::Int(IntWidth::I32) => format!(
            "match {sample_expr} {{ 0 => 0i32, 1 => 1, 2 => -1, 3 => i32::MIN, 4 => i32::MAX, 5 => i32::MIN + 1, 6 => i32::MAX - 1, 7 => 16, 8 => 32, _ => rng.next() as i32 }}"
        ),
        ScalarKind::Int(IntWidth::I64 | IntWidth::Arch) => format!(
            "match {sample_expr} {{ 0 => 0i64, 1 => 1, 2 => -1, 3 => 2, 4 => -2, 5 => 7, 6 => 16, 7 => 32, 8 => 64, 9 => 127, 10 => -128, 11 => i64::MAX, 12 => i64::MIN, 13 => i64::MAX - 1, 14 => i64::MIN + 1, _ => {{ let r = rng.next() as i64; if ({sample_expr} & 1) == 0 {{ r % 10000 }} else {{ r }} }} }}"
        ),
        ScalarKind::Int(IntWidth::I128) => format!(
            "match {sample_expr} {{ 0 => 0i128, 1 => 1, 2 => -1, 3 => i128::MIN, 4 => i128::MAX, _ => rng.next() as i128 }}"
        ),
        ScalarKind::Int(IntWidth::U8) => format!(
            "match {sample_expr} {{ 0 => 0u8, 1 => 1, 2 => 0x1f, 3 => 0x20, 4 => 0x7e, 5 => 0x7f, 6 => 0xff, _ => rng.next() as u8 }}"
        ),
        ScalarKind::Int(IntWidth::U16) => format!(
            "match {sample_expr} {{ 0 => 0u16, 1 => 1, 2 => u16::MAX, _ => rng.next() as u16 }}"
        ),
        ScalarKind::Int(IntWidth::U32) => format!(
            "match {sample_expr} {{ 0 => 0u32, 1 => 1, 2 => u32::MAX, _ => rng.next() as u32 }}"
        ),
        ScalarKind::Int(IntWidth::U64 | IntWidth::UArch) => format!(
            "match {sample_expr} {{ 0 => 0u64, 1 => 1, 2 => 16, 3 => 32, 4 => 64, 5 => u64::MAX, 6 => u64::MAX - 1, _ => rng.next() }}"
        ),
        ScalarKind::Int(IntWidth::U128) => format!(
            "match {sample_expr} {{ 0 => 0u128, 1 => 1, 2 => u128::MAX, _ => rng.next() as u128 }}"
        ),
        ScalarKind::Float(FloatWidth::F32) => format!(
            "match {sample_expr} {{ 0 => 0.0f32, 1 => -0.0, 2 => 1.0, 3 => -1.0, 4 => 0.5, 5 => -2.25, 6 => f32::INFINITY, 7 => f32::NEG_INFINITY, 8 => f32::NAN, _ => ((rng.next() as i32) % 10000) as f32 / 16.0 }}"
        ),
        ScalarKind::Float(FloatWidth::F64 | FloatWidth::Arch) => format!(
            "match {sample_expr} {{ 0 => 0.0f64, 1 => -0.0, 2 => 1.0, 3 => -1.0, 4 => 0.5, 5 => -2.25, 6 => f64::INFINITY, 7 => f64::NEG_INFINITY, 8 => f64::NAN, _ => ((rng.next() as i64) % 10000) as f64 / 16.0 }}"
        ),
    }
}

fn render_elem_gen(kind: ScalarKind) -> &'static str {
    match kind {
        ScalarKind::Bool => "(rng.next() & 1) == 1",
        ScalarKind::Int(IntWidth::U8) => "if (rng.next() & 3) == 0 { rng.next() as u8 } else { 0x20 + ((rng.next() % 95) as u8) }",
        ScalarKind::Int(IntWidth::I8) => "rng.next() as i8",
        ScalarKind::Int(IntWidth::I16) => "rng.next() as i16",
        ScalarKind::Int(IntWidth::I32) => "rng.next() as i32",
        ScalarKind::Int(IntWidth::I64 | IntWidth::Arch) => "(rng.next() as i64) % 1000",
        ScalarKind::Int(IntWidth::I128) => "rng.next() as i128",
        ScalarKind::Int(IntWidth::U16) => "rng.next() as u16",
        ScalarKind::Int(IntWidth::U32) => "rng.next() as u32",
        ScalarKind::Int(IntWidth::U64 | IntWidth::UArch) => "rng.next()",
        ScalarKind::Int(IntWidth::U128) => "rng.next() as u128",
        ScalarKind::Float(FloatWidth::F32) => "((rng.next() as i32) % 256) as f32 / 4.0",
        ScalarKind::Float(FloatWidth::F64 | FloatWidth::Arch) => "((rng.next() as i64) % 256) as f64 / 4.0",
    }
}

fn render_verify_driver(targets: &[VerifyTarget], samples: usize, seed: u64) -> String {
    let mut out = String::new();
    out.push_str("#![allow(unused, unreachable_code, clippy::all)]\n");
    out.push_str("mod packages;\n\n");
    out.push_str("struct Rng(u64);\n");
    out.push_str("impl Rng {\n");
    out.push_str("    fn new(seed: u64) -> Self { Self(if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed }) }\n");
    out.push_str("    fn next(&mut self) -> u64 {\n");
    out.push_str("        let mut x = self.0;\n");
    out.push_str("        x ^= x << 13; x ^= x >> 7; x ^= x << 17;\n");
    out.push_str("        self.0 = x; x\n");
    out.push_str("    }\n");
    out.push_str("}\n\n");
    out.push_str(
        "const SIMD_LENS: &[usize] = &[0, 1, 2, 7, 8, 15, 16, 17, 31, 32, 33, 63, 64, 65];\n\n",
    );
    out.push_str("fn main() {\n");
    out.push_str(&format!("    let mut rng = Rng::new({seed}u64);\n"));
    out.push_str("    let mut any_failed = false;\n");
    for (idx, _target) in targets.iter().enumerate() {
        out.push_str(&format!(
            "    if !verify_{idx}(&mut rng) {{ any_failed = true; }}\n"
        ));
    }
    out.push_str("    if any_failed { std::process::exit(1); }\n");
    out.push_str("}\n\n");

    for (idx, target) in targets.iter().enumerate() {
        out.push_str(&format!("fn verify_{idx}(rng: &mut Rng) -> bool {{\n"));
        out.push_str("    let mut tested = 0usize;\n");
        out.push_str("    let mut skipped = 0usize;\n");
        out.push_str(&format!("    for sample in 0..{samples}usize {{\n"));

        let mut asm_args = Vec::new();
        let mut fb_args = Vec::new();
        let mut fmt_parts = Vec::new();
        let mut mut_checks = Vec::new();

        for (pidx, p) in target.params.iter().enumerate() {
            match p {
                ParamKind::Scalar(sk) => {
                    let expr = render_scalar_gen(*sk, "sample");
                    out.push_str(&format!(
                        "        let p{pidx}: {} = {expr};\n",
                        sk.rust_ty()
                    ));
                    asm_args.push(format!("p{pidx}"));
                    fb_args.push(format!("p{pidx}"));
                    fmt_parts.push(format!("format!(\"p{pidx}={{:?}}\", p{pidx})"));
                }
                ParamKind::VecBor { elem, mutable } => {
                    let elem_gen = render_elem_gen(*elem);
                    out.push_str(&format!(
                        "        let len_{pidx} = if sample < SIMD_LENS.len() {{ SIMD_LENS[sample] }} else {{ (rng.next() as usize) % 129 }};\n"
                    ));
                    out.push_str(&format!(
                        "        let mut raw_{pidx}: Vec<{}> = Vec::with_capacity(len_{pidx});\n",
                        elem.rust_ty()
                    ));
                    out.push_str(&format!(
                        "        for _ in 0..len_{pidx} {{ raw_{pidx}.push({elem_gen}); }}\n"
                    ));
                    out.push_str(&format!(
                        "        let mut p{pidx}_asm = fol_runtime::memo::FolVec::from_items(raw_{pidx}.clone());\n"
                    ));
                    out.push_str(&format!(
                        "        let mut p{pidx}_fb = fol_runtime::memo::FolVec::from_items(raw_{pidx});\n"
                    ));
                    if *mutable {
                        asm_args.push(format!("&mut p{pidx}_asm"));
                        fb_args.push(format!("&mut p{pidx}_fb"));
                        mut_checks.push(format!("p{pidx}_asm.as_slice() == p{pidx}_fb.as_slice()"));
                    } else {
                        asm_args.push(format!("&p{pidx}_asm"));
                        fb_args.push(format!("&p{pidx}_fb"));
                    }
                    fmt_parts.push(format!("format!(\"p{pidx}(len={{}})\", len_{pidx})"));
                }
                ParamKind::VecVal { elem } => {
                    let elem_gen = render_elem_gen(*elem);
                    out.push_str(&format!(
                        "        let len_{pidx} = if sample < SIMD_LENS.len() {{ SIMD_LENS[sample] }} else {{ (rng.next() as usize) % 65 }};\n"
                    ));
                    out.push_str(&format!(
                        "        let mut raw_{pidx}: Vec<{}> = Vec::with_capacity(len_{pidx});\n",
                        elem.rust_ty()
                    ));
                    out.push_str(&format!(
                        "        for _ in 0..len_{pidx} {{ raw_{pidx}.push({elem_gen}); }}\n"
                    ));
                    out.push_str(&format!(
                        "        let p{pidx}_asm = fol_runtime::memo::FolVec::from_items(raw_{pidx}.clone());\n"
                    ));
                    out.push_str(&format!(
                        "        let p{pidx}_fb = fol_runtime::memo::FolVec::from_items(raw_{pidx});\n"
                    ));
                    asm_args.push(format!("p{pidx}_asm"));
                    fb_args.push(format!("p{pidx}_fb"));
                    fmt_parts.push(format!("format!(\"p{pidx}(len={{}})\", len_{pidx})"));
                }
                ParamKind::Arr {
                    elem,
                    size,
                    borrowed,
                    mutable,
                } => {
                    let elem_gen = render_elem_gen(*elem);
                    out.push_str(&format!(
                        "        let raw_{pidx}: [{}; {size}] = std::array::from_fn(|_| {elem_gen});\n",
                        elem.rust_ty()
                    ));
                    out.push_str(&format!("        let mut p{pidx}_asm = raw_{pidx};\n"));
                    out.push_str(&format!("        let mut p{pidx}_fb = raw_{pidx};\n"));
                    match (*borrowed, *mutable) {
                        (true, true) => {
                            asm_args.push(format!("&mut p{pidx}_asm"));
                            fb_args.push(format!("&mut p{pidx}_fb"));
                            mut_checks.push(format!("p{pidx}_asm == p{pidx}_fb"));
                        }
                        (true, false) => {
                            asm_args.push(format!("&p{pidx}_asm"));
                            fb_args.push(format!("&p{pidx}_fb"));
                        }
                        (false, _) => {
                            asm_args.push(format!("p{pidx}_asm"));
                            fb_args.push(format!("p{pidx}_fb"));
                        }
                    }
                    fmt_parts.push(format!("format!(\"p{pidx}={{:?}}\", raw_{pidx})"));
                }
                ParamKind::PairedLen {
                    vec_param_idx,
                    width,
                } => {
                    let ty = ScalarKind::Int(*width).rust_ty();
                    out.push_str(&format!(
                        "        let p{pidx}: {ty} = len_{vec_param_idx} as {ty};\n"
                    ));
                    asm_args.push(format!("p{pidx}"));
                    fb_args.push(format!("p{pidx}"));
                    fmt_parts.push(format!("format!(\"p{pidx}={{}}\", p{pidx})"));
                }
            }
        }

        let fb_call = format!("{}({})", target.fb_path, fb_args.join(", "));
        let asm_call = format!("{}({})", target.asm_path, asm_args.join(", "));

        out.push_str(&format!(
            "        let fb_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {fb_call}));\n"
        ));
        out.push_str("        let Ok(fb_val) = fb_res else { skipped += 1; continue; };\n");
        out.push_str(&format!("        let asm_val = {asm_call};\n"));
        out.push_str("        tested += 1;\n");

        let ret_eq = match target.ret {
            RetKind::Unit => "true".to_string(),
            RetKind::Scalar(sk) if sk.is_float() => {
                "(asm_val.is_nan() && fb_val.is_nan()) || asm_val == fb_val".to_string()
            }
            RetKind::Scalar(_) => "asm_val == fb_val".to_string(),
        };
        let full_eq = if mut_checks.is_empty() {
            ret_eq
        } else {
            format!("({ret_eq}) && {}", mut_checks.join(" && "))
        };
        let inputs_expr = if fmt_parts.is_empty() {
            "String::new()".to_string()
        } else {
            format!("[{}].join(\", \")", fmt_parts.join(", "))
        };

        out.push_str(&format!("        if !({full_eq}) {{\n"));
        out.push_str(&format!("            let inputs = {inputs_expr};\n"));
        out.push_str(&format!(
            "            println!(\"FAIL\\t{}\\t{{sample}}\\t{{inputs}}\\t{{asm_val:?}}\\t{{fb_val:?}}\");\n",
            target.display_name
        ));
        out.push_str("            return false;\n");
        out.push_str("        }\n");
        out.push_str("    }\n");
        out.push_str(&format!(
            "    println!(\"PASS\\t{}\\t{{tested}}\\t{{skipped}}\");\n",
            target.display_name
        ));
        out.push_str("    true\n");
        out.push_str("}\n\n");
    }

    out
}

pub fn run_asm_verify(
    path: Option<&str>,
    routine_filter: Option<&str>,
    samples: usize,
    seed: u64,
    json: bool,
    config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    let target_path = match path {
        Some(raw) => {
            let p = Path::new(raw);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                config.working_directory.join(p)
            }
        }
        None => config.working_directory.clone(),
    };

    let (mut lowered, fol_model) = load_lowered_for_path(&target_path, config)?;
    let host_target = ResolvedTarget::host()
        .map_err(|e| FrontendError::new(FrontendErrorKind::CommandFailed, e.to_string()))?;
    let host_arch = host_asma_arch(&host_target).ok_or_else(|| {
        FrontendError::new(
            FrontendErrorKind::CommandFailed,
            "host architecture is not supported by asma differential verification",
        )
    })?;

    let pairs = lowered.clone_asm_fallbacks_for_verification();
    let session = BackendSession::new(lowered);
    let pkg_layouts = plan_package_layouts(&session);
    let ns_layouts = plan_namespace_layouts(&session);
    let lowered = session.workspace();

    let mut targets = Vec::new();
    let mut skipped_routines: Vec<(String, String)> = Vec::new();

    for (pkg_id, asm_id, fb_id) in pairs {
        let Some(pkg) = lowered.package(&pkg_id) else {
            continue;
        };
        let Some(asm_routine) = pkg.routine_decls.get(&asm_id) else {
            continue;
        };
        let Some(fb_routine) = pkg.routine_decls.get(&fb_id) else {
            continue;
        };
        if let Some(filter) = routine_filter {
            if asm_routine.name != filter && !asm_routine.name.ends_with(&format!("::{filter}")) {
                continue;
            }
        }
        let has_host_arm = asm_routine.asm_spec.as_ref().is_some_and(|spec| {
            spec.arms
                .iter()
                .any(|arm| asma::target::Arch::parse(&arm.arch) == Some(host_arch))
        });
        if !has_host_arm {
            skipped_routines.push((
                asm_routine.name.clone(),
                format!("no native asm arm for host arch {host_arch}"),
            ));
            continue;
        }
        let Some(sig_id) = asm_routine.signature else {
            skipped_routines.push((
                asm_routine.name.clone(),
                "missing routine signature".to_string(),
            ));
            continue;
        };
        let Some(LoweredType::Routine(sig)) = lowered.type_table().get(sig_id) else {
            skipped_routines.push((
                asm_routine.name.clone(),
                "non-routine signature".to_string(),
            ));
            continue;
        };
        if sig.error_type.is_some() {
            skipped_routines.push((
                asm_routine.name.clone(),
                "recoverable return unsupported".to_string(),
            ));
            continue;
        }
        let Some(params) = classify_params(lowered.type_table(), &sig.params) else {
            skipped_routines.push((
                asm_routine.name.clone(),
                "parameter types not supported by differential generator".to_string(),
            ));
            continue;
        };
        let Some(ret) = classify_ret(lowered.type_table(), sig.return_type) else {
            skipped_routines.push((
                asm_routine.name.clone(),
                "return type not supported by differential generator".to_string(),
            ));
            continue;
        };

        let Some(pkg_plan) = pkg_layouts.iter().find(|p| p.package_identity == pkg_id) else {
            continue;
        };
        let ns_plan = ns_layouts.iter().find(|n| {
            n.package_identity == pkg_id
                && asm_routine
                    .source_unit_id
                    .is_some_and(|su| n.source_unit_ids.contains(&su))
        });
        let ns_mod = match ns_plan {
            Some(n) => {
                let rel = n
                    .relative_file
                    .trim_end_matches("/mod.rs")
                    .trim_end_matches(".rs");
                rel.replace('/', "::")
            }
            None => "root".to_string(),
        };
        let asm_fn = mangle_routine_name(&pkg_id, asm_id, &asm_routine.name);
        let fb_fn = mangle_routine_name(&pkg_id, fb_id, &fb_routine.name);
        targets.push(VerifyTarget {
            display_name: asm_routine.name.clone(),
            asm_path: format!("packages::{}::{ns_mod}::{asm_fn}", pkg_plan.module_name),
            fb_path: format!("packages::{}::{ns_mod}::{fb_fn}", pkg_plan.module_name),
            params,
            ret,
        });
    }

    if targets.is_empty() {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            if let Some(filter) = routine_filter {
                format!("no verifiable asm routine with fallback named '{filter}' found")
            } else {
                "no asm routines with a host-arch arm and `fallback` body found".to_string()
            },
        ));
    }

    let seq = VERIFY_RUN_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_root: PathBuf =
        std::env::temp_dir().join(format!("fol_asm_verify_{}_{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_root);
    fs::create_dir_all(&temp_root).map_err(|e| {
        FrontendError::new(
            FrontendErrorKind::CommandFailed,
            format!("failed to create verify scratch dir: {e}"),
        )
    })?;

    let backend_config = BackendConfig {
        fol_model,
        build_profile: BackendBuildProfile::Debug,
        machine_target: host_target.clone(),
        ..BackendConfig::default()
    };
    let paths = prepare_backend_build_paths(&temp_root)
        .map_err(|e| FrontendError::new(FrontendErrorKind::CommandFailed, e.to_string()))?;
    let build_root = PathBuf::from(&paths.build_root);
    let source_artifact = emit_generated_crate_skeleton_for_config(&session, &backend_config)
        .map_err(|e| FrontendError::new(FrontendErrorKind::CommandFailed, e.to_string()))?;
    let crate_root = write_generated_crate(&build_root, &source_artifact)
        .map_err(|e| FrontendError::new(FrontendErrorKind::CommandFailed, e.to_string()))?;

    let driver = render_verify_driver(&targets, samples.max(1), seed);
    fs::write(crate_root.join("src").join("main.rs"), driver).map_err(|e| {
        FrontendError::new(
            FrontendErrorKind::CommandFailed,
            format!("failed to write verify driver: {e}"),
        )
    })?;

    let asm_objects = emit_workspace_asm_objects(&session, &backend_config, &build_root)
        .map_err(|e| FrontendError::new(FrontendErrorKind::CommandFailed, e.to_string()))?;
    let mut native_link_args: Vec<OsString> = Vec::new();
    for asm_obj in &asm_objects {
        native_link_args.push(OsString::from("-C"));
        let mut arg = OsString::from("link-arg=");
        arg.push(asm_obj.as_os_str());
        native_link_args.push(arg);
    }

    let binary = build_generated_crate_with_rustc(
        &crate_root,
        &paths,
        &host_target,
        BackendBuildProfile::Debug,
        BackendProductKind::Executable,
        &native_link_args,
    )
    .map_err(|e| {
        let _ = fs::remove_dir_all(&temp_root);
        FrontendError::new(FrontendErrorKind::CommandFailed, e.to_string())
    })?;

    let exec = Command::new(&binary).output().map_err(|e| {
        let _ = fs::remove_dir_all(&temp_root);
        FrontendError::new(
            FrontendErrorKind::CommandFailed,
            format!("failed to execute asm verify driver: {e}"),
        )
    })?;
    let _ = fs::remove_dir_all(&temp_root);

    let stdout = String::from_utf8_lossy(&exec.stdout);
    let mut results_json = Vec::new();
    let mut human_lines = Vec::new();
    let mut failures = Vec::new();
    let mut passed_count = 0usize;

    for line in stdout.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        match cols.as_slice() {
            ["PASS", name, tested, skipped] => {
                passed_count += 1;
                human_lines.push(format!(
                    "PASS {name}: {tested} sample(s) matched ({skipped} out-of-domain skipped)"
                ));
                results_json.push(fol_json::json!({
                    "routine": *name,
                    "status": "pass",
                    "tested": tested.parse::<usize>().unwrap_or(0),
                    "skipped": skipped.parse::<usize>().unwrap_or(0),
                }));
            }
            ["FAIL", name, sample, inputs, asm_val, fb_val] => {
                let msg = format!(
                    "FAIL {name} at sample #{sample} ({inputs}): asm={asm_val} != fallback={fb_val}"
                );
                human_lines.push(msg.clone());
                failures.push(msg);
                results_json.push(fol_json::json!({
                    "routine": *name,
                    "status": "fail",
                    "sample": sample.parse::<usize>().unwrap_or(0),
                    "inputs": *inputs,
                    "asm": *asm_val,
                    "fallback": *fb_val,
                }));
            }
            _ => {}
        }
    }
    for (name, reason) in &skipped_routines {
        human_lines.push(format!("SKIP {name}: {reason}"));
        results_json.push(fol_json::json!({
            "routine": name.clone(),
            "status": "skipped",
            "reason": reason.clone(),
        }));
    }

    if !exec.status.success() || !failures.is_empty() {
        let detail = if json {
            let payload = fol_json::json!({
                "ok": false,
                "seed": seed,
                "samples": samples,
                "results": results_json,
            });
            fol_json::to_string_pretty(&payload).unwrap_or_else(|_| failures.join("\n"))
        } else if !failures.is_empty() {
            failures.join("\n")
        } else {
            let stderr = String::from_utf8_lossy(&exec.stderr);
            format!("asm verify driver exited with {}: {stderr}", exec.status)
        };
        return Err(FrontendError::new(FrontendErrorKind::CommandFailed, detail));
    }

    let mut res = FrontendCommandResult::new(
        "asm verify",
        format!(
            "verified {passed_count} asm routine(s) against fallback ({samples} samples each, seed {seed})"
        ),
    );
    if json {
        let payload = fol_json::json!({
            "ok": true,
            "seed": seed,
            "samples": samples,
            "results": results_json,
        });
        res.payload = Some(
            fol_json::to_string_pretty(&payload)
                .map_err(|e| FrontendError::new(FrontendErrorKind::Internal, e.to_string()))?
                + "\n",
        );
    } else {
        res.payload = Some(human_lines.join("\n") + "\n");
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::run_asm_verify;
    use crate::FrontendConfig;

    #[test]
    fn asm_verify_passes_matching_scalar_and_simd_and_catches_injected_bug() {
        let fixture = fol_testkit::TempFixture::new("fol_asm_verify_diff");
        std::fs::create_dir_all(fixture.path()).unwrap();

        let good = fixture.path().join("good.fol");
        std::fs::write(
            &good,
            r#"
asm[] add_twice(x: int[64], y: int[64]): int[64] = {
    x86_64 = {
        mov $ret, $x
        add $ret, $y
        add $ret, $y
        ret
    };
    fallback = {
        return x + y + y;
    };
};

asm[] count_nonzero(buf[bor]: vec[int[u8]], len: int[64]): int[64] = {
    x86_64 = {
        xor rax, rax
        xor rcx, rcx
    .loop:
        cmp rcx, $len
        jge .done
        movzx edx, byte ptr [$buf + rcx]
        test edx, edx
        jz .next
        inc rax
    .next:
        inc rcx
        jmp .loop
    .done:
        ret
    };
    fallback = {
        var[mut] i: int[64] = 0;
        var[mut] n: int[64] = 0;
        loop (i < len) {
            if (buf[i] != 0) {
                n = n + 1;
            };
            i = i + 1;
        };
        return n;
    };
};

fun[] main(): int = { return 0; };
"#,
        )
        .unwrap();

        let config = FrontendConfig {
            working_directory: fixture.path().to_path_buf(),
            ..FrontendConfig::default()
        };
        let ok = run_asm_verify(Some(good.to_str().unwrap()), None, 64, 42, true, &config)
            .expect("matching asm vs fallback should pass");
        let payload = ok.payload.expect("json payload");
        let parsed: fol_json::Value = fol_json::from_str(&payload).expect("valid json");
        assert_eq!(parsed["ok"].as_bool(), Some(true));
        let results = parsed["results"].as_array().expect("results array");
        assert_eq!(results.len(), 2, "expected 2 verified routines: {parsed}");
        assert!(results.iter().all(|r| r["status"].as_str() == Some("pass")));

        // Inject an off-by-one bug into `count_nonzero` (stops 1 byte early for len > 0).
        let bad = fixture.path().join("bad.fol");
        std::fs::write(
            &bad,
            r#"
asm[] count_nonzero_buggy(buf[bor]: vec[int[u8]], len: int[64]): int[64] = {
    x86_64 = {
        xor rax, rax
        xor rcx, rcx
        mov r8, $len
        dec r8
    .loop:
        cmp rcx, r8
        jge .done
        movzx edx, byte ptr [$buf + rcx]
        test edx, edx
        jz .next
        inc rax
    .next:
        inc rcx
        jmp .loop
    .done:
        ret
    };
    fallback = {
        var[mut] i: int[64] = 0;
        var[mut] n: int[64] = 0;
        loop (i < len) {
            if (buf[i] != 0) {
                n = n + 1;
            };
            i = i + 1;
        };
        return n;
    };
};

fun[] main(): int = { return 0; };
"#,
        )
        .unwrap();

        let err = run_asm_verify(Some(bad.to_str().unwrap()), None, 64, 42, false, &config)
            .expect_err("buggy asm arm must fail differential verification");
        let msg = err.to_string();
        assert!(
            msg.contains("FAIL count_nonzero_buggy")
                && msg.contains("asm=")
                && msg.contains("fallback="),
            "expected concrete mismatch witness, got: {msg}"
        );
    }
}
