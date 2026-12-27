//! Differential equivalence verification for `asm` routines against their FOL
//! `fallback` bodies (`fol tool asm verify`).

use crate::{
    FrontendCommandResult, FrontendConfig, FrontendError, FrontendErrorKind, FrontendResult,
};
use fol_backend::direct::routine_driver::{RoutineCall, RoutineDriver};
use fol_backend::direct::x86_64::classify_native_asm;
use fol_backend::{BackendBuildProfile, BackendConfig, BackendError, BackendFolModel};
use fol_lower::{
    LoweredBuiltinType, LoweredRoutineId, LoweredType, LoweredTypeId, LoweredTypeTable,
    LoweredWorkspace,
};
use fol_types::{FloatWidth, IntWidth, ResolvedTarget, TargetArch, TargetOs};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicU64, Ordering};

/// The part of the C driver that does not depend on the routines.
const DRIVER: &str = include_str!("asm_verify_driver.c");

static VERIFY_RUN_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug)]
enum ScalarKind {
    Int(IntWidth),
    Float(FloatWidth),
    Bool,
}

impl ScalarKind {
    /// Its name in the C driver.
    fn c_name(self) -> &'static str {
        match self {
            ScalarKind::Int(IntWidth::I8) => "I8",
            ScalarKind::Int(IntWidth::I16) => "I16",
            ScalarKind::Int(IntWidth::I32) => "I32",
            ScalarKind::Int(IntWidth::I64 | IntWidth::Arch) => "I64",
            ScalarKind::Int(IntWidth::I128) => "I128",
            ScalarKind::Int(IntWidth::U8) => "U8",
            ScalarKind::Int(IntWidth::U16) => "U16",
            ScalarKind::Int(IntWidth::U32) => "U32",
            ScalarKind::Int(IntWidth::U64 | IntWidth::UArch) => "U64",
            ScalarKind::Int(IntWidth::U128) => "U128",
            ScalarKind::Float(FloatWidth::F32) => "F32",
            ScalarKind::Float(FloatWidth::F64 | FloatWidth::Arch) => "F64",
            ScalarKind::Bool => "BOOL",
        }
    }

    /// The value that the driver printed as `bits`.
    fn show(self, bits: &str) -> String {
        let Ok(bits) = u128::from_str_radix(bits, 16) else {
            return bits.to_string();
        };
        match self {
            ScalarKind::Int(IntWidth::I8) => (bits as i8).to_string(),
            ScalarKind::Int(IntWidth::I16) => (bits as i16).to_string(),
            ScalarKind::Int(IntWidth::I32) => (bits as i32).to_string(),
            ScalarKind::Int(IntWidth::I64 | IntWidth::Arch) => (bits as i64).to_string(),
            ScalarKind::Int(IntWidth::I128) => (bits as i128).to_string(),
            ScalarKind::Int(_) => bits.to_string(),
            ScalarKind::Float(FloatWidth::F32) => format!("{:?}", f32::from_bits(bits as u32)),
            ScalarKind::Float(_) => format!("{:?}", f64::from_bits(bits as u64)),
            ScalarKind::Bool => (bits != 0).to_string(),
        }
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

/// Two routines of one signature that should do the same.
struct Pair {
    name: String,
    asm: LoweredRoutineId,
    fallback: LoweredRoutineId,
}

/// A pair that the driver can call.
struct VerifyTarget {
    name: String,
    asm: RoutineCall,
    fallback: RoutineCall,
    params: Vec<ParamKind>,
    ret: RetKind,
}

enum Outcome {
    Pass {
        tested: usize,
        skipped: usize,
    },
    Fail {
        sample: usize,
        inputs: String,
        asm: String,
        fallback: String,
    },
}

/// What the driver reported before it ended with `status`.
struct Comparison {
    outcomes: Vec<(String, Outcome)>,
    skipped: Vec<(String, String)>,
    status: ExitStatus,
    stderr: String,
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
    if target.os() != TargetOs::Linux {
        return None;
    }
    match target.arch() {
        TargetArch::X86_64 => Some(asma::target::Arch::X86_64),
        TargetArch::Aarch64 => Some(asma::target::Arch::Aarch64),
        TargetArch::Riscv64Gc | TargetArch::ThumbV7em | TargetArch::Wasm32 | TargetArch::Wasm => {
            None
        }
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

/// Describes the parameters and the result of a pair, or tells why the driver
/// cannot generate them.
fn classify_pair(
    lowered: &LoweredWorkspace,
    target: &ResolvedTarget,
    id: LoweredRoutineId,
) -> Result<(Vec<ParamKind>, RetKind), String> {
    let routine = lowered
        .packages()
        .find_map(|package| package.routine_decls.get(&id))
        .ok_or("generic routines are not supported")?;
    if routine.asm_spec.is_some() && classify_native_asm(routine, target.arch()).is_none() {
        let arch = host_asma_arch(target).map_or(String::new(), |arch| arch.to_string());
        return Err(format!("no native asm arm for host arch {arch}"));
    }
    let table = lowered.type_table();
    let signature = routine.signature.ok_or("missing routine signature")?;
    let Some(LoweredType::Routine(signature)) = table.get(signature) else {
        return Err("non-routine signature".to_string());
    };
    if signature.error_type.is_some() {
        return Err("recoverable return unsupported".to_string());
    }
    let params: Vec<LoweredTypeId> = routine
        .receiver_type
        .into_iter()
        .chain(signature.params.iter().copied())
        .collect();
    let params = classify_params(table, &params)
        .ok_or("parameter types not supported by differential generator")?;
    let ret = classify_ret(table, signature.return_type)
        .ok_or("return type not supported by differential generator")?;
    Ok((params, ret))
}

/// Writes the C program that compares the targets.
fn render_driver(targets: &[VerifyTarget], samples: usize, seed: u64) -> String {
    let mut out = DRIVER.to_string();
    let mut table = String::new();
    for (number, target) in targets.iter().enumerate() {
        let (asm, fallback) = (&target.asm, &target.fallback);
        for call in [asm, fallback] {
            let _ = writeln!(out, "unsigned char {}(void *);", call.symbol);
        }
        let _ = writeln!(out, "static const struct param params_{number}[] = {{");
        let places = asm.param_offsets.iter().zip(&fallback.param_offsets);
        for (param, (asm_at, fallback_at)) in target.params.iter().zip(places) {
            let (kind, elem, mutable, count) = param.describe();
            let _ = writeln!(
                out,
                "    {{{kind}, {}, {}, {count}, {{{asm_at}, {fallback_at}}}}},",
                elem.c_name(),
                u8::from(mutable)
            );
        }
        out.push_str("    {SCALAR, BOOL, 0, 0, {0, 0}},\n};\n");
        let (returns, result) = match target.ret {
            RetKind::Unit => (0, "BOOL"),
            RetKind::Scalar(kind) => (1, kind.c_name()),
        };
        let _ = writeln!(
            table,
            "    {{{{{}, {}}}, {{{}, {}}}, params_{number}, {}, {returns}, {result}, {{{}, {}}}}},",
            asm.symbol,
            fallback.symbol,
            asm.frame_size,
            fallback.frame_size,
            target.params.len(),
            asm.result_offset.unwrap_or(0),
            fallback.result_offset.unwrap_or(0),
        );
    }
    let _ = write!(
        out,
        "static const struct routine routines[] = {{\n{table}}};\n\n\
         int main(void) {{\n    return compare_all(routines, {}, {samples}u, {seed}u);\n}}\n",
        targets.len()
    );
    out
}

impl ParamKind {
    /// Its kind and element type in the C driver, whether the routine may change
    /// it, and the length of an array or the parameter that a length measures.
    fn describe(&self) -> (&'static str, ScalarKind, bool, usize) {
        match *self {
            ParamKind::Scalar(kind) => ("SCALAR", kind, false, 0),
            ParamKind::PairedLen {
                vec_param_idx,
                width,
            } => ("LENGTH", ScalarKind::Int(width), false, vec_param_idx),
            ParamKind::VecBor { elem, mutable } => ("LENT_VECTOR", elem, mutable, 0),
            ParamKind::VecVal { elem } => ("VECTOR", elem, false, 0),
            ParamKind::Arr {
                elem,
                size,
                borrowed: true,
                mutable,
            } => ("LENT_ARRAY", elem, mutable, size),
            ParamKind::Arr { elem, size, .. } => ("ARRAY", elem, false, size),
        }
    }

    /// An input as the driver printed it, for people to read.
    fn show(&self, index: usize, text: &str) -> String {
        match self {
            ParamKind::Scalar(kind) => format!("p{index}={}", kind.show(text)),
            ParamKind::PairedLen { width, .. } => {
                format!("p{index}={}", ScalarKind::Int(*width).show(text))
            }
            ParamKind::VecBor { .. } | ParamKind::VecVal { .. } => format!("p{index}(len={text})"),
            ParamKind::Arr { elem, .. } => {
                let items = text.split(',').filter(|item| !item.is_empty());
                let items: Vec<String> = items.map(|item| elem.show(item)).collect();
                format!("p{index}=[{}]", items.join(", "))
            }
        }
    }
}

fn parse_outcome(targets: &[VerifyTarget], line: &str) -> Option<(String, Outcome)> {
    let columns: Vec<&str> = line.split('\t').collect();
    let target = targets.get(columns.get(1)?.parse::<usize>().ok()?)?;
    let result = |text: &str| match target.ret {
        RetKind::Scalar(kind) => kind.show(text),
        RetKind::Unit if text == "none" => "()".to_string(),
        RetKind::Unit => text.to_string(),
    };
    let outcome = match columns.as_slice() {
        ["PASS", _, tested, skipped] => Outcome::Pass {
            tested: tested.parse().ok()?,
            skipped: skipped.parse().ok()?,
        },
        ["FAIL", _, sample, asm, fallback, inputs] => {
            let params = target.params.iter().enumerate();
            let inputs: Vec<String> = params
                .zip(inputs.split(' '))
                .map(|((index, param), text)| param.show(index, text))
                .collect();
            Outcome::Fail {
                sample: sample.parse().ok()?,
                inputs: inputs.join(", "),
                asm: result(asm),
                fallback: result(fallback),
            }
        }
        _ => return None,
    };
    Some((target.name.clone(), outcome))
}

fn command_failed(detail: impl ToString) -> FrontendError {
    FrontendError::new(FrontendErrorKind::CommandFailed, detail.to_string())
}

/// Compiles the pairs for `target` and compares them. The program is started
/// by `runner` when there is one. Gives `None` when the driver can call none of
/// the pairs.
fn compare_pairs(
    lowered: &LoweredWorkspace,
    fol_model: BackendFolModel,
    target: &ResolvedTarget,
    runner: Option<&str>,
    pairs: Vec<Pair>,
    samples: usize,
    seed: u64,
) -> FrontendResult<Option<Comparison>> {
    let failed = |error: BackendError| command_failed(error);
    let config = BackendConfig {
        fol_model,
        build_profile: BackendBuildProfile::Debug,
        machine_target: target.clone(),
        ..BackendConfig::default()
    };
    let mut driver = RoutineDriver::new(lowered, config).map_err(failed)?;
    let mut targets = Vec::new();
    let mut skipped = Vec::new();
    for pair in pairs {
        let described = classify_pair(driver.workspace(), target, pair.asm);
        let planned = described.and_then(|(params, ret)| {
            let calls = driver.add([pair.asm, pair.fallback]);
            let [asm, fallback] = calls.map_err(|reason| reason.to_string())?;
            Ok((params, ret, asm, fallback))
        });
        match planned {
            Ok((params, ret, asm, fallback)) => targets.push(VerifyTarget {
                name: pair.name,
                asm,
                fallback,
                params,
                ret,
            }),
            Err(reason) => skipped.push((pair.name, reason)),
        }
    }
    if targets.is_empty() {
        return Ok(None);
    }

    let seq = VERIFY_RUN_SEQ.fetch_add(1, Ordering::Relaxed);
    let scratch = std::env::temp_dir().join(format!("fol_asm_verify_{}_{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    let run = || -> FrontendResult<std::process::Output> {
        fs::create_dir_all(&scratch)
            .map_err(|e| command_failed(format!("failed to create verify scratch dir: {e}")))?;
        let program = driver
            .link(&render_driver(&targets, samples.max(1), seed), &scratch)
            .map_err(failed)?;
        let mut command = Command::new(runner.map_or(program.as_path(), Path::new));
        if runner.is_some() {
            command.arg(&program);
        }
        command
            .output()
            .map_err(|e| command_failed(format!("failed to execute asm verify driver: {e}")))
    };
    let output = run();
    let _ = fs::remove_dir_all(&scratch);
    let output = output?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if stdout.lines().any(|line| line == "INIT") {
        stderr.push_str("initializing the globals faulted");
    }
    Ok(Some(Comparison {
        outcomes: stdout
            .lines()
            .filter_map(|line| parse_outcome(&targets, line))
            .collect(),
        skipped,
        status: output.status,
        stderr,
    }))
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
    if host_asma_arch(&host_target).is_none() {
        return Err(FrontendError::new(
            FrontendErrorKind::CommandFailed,
            "host architecture is not supported by asma differential verification",
        ));
    }

    let clones = lowered.clone_asm_fallbacks_for_verification();
    let mut pairs = Vec::new();
    for (package, asm, fallback) in clones {
        let Some(routine) = lowered
            .package(&package)
            .and_then(|package| package.routine_decls.get(&asm))
        else {
            continue;
        };
        let name = routine.name.clone();
        if routine_filter
            .is_some_and(|filter| name != filter && !name.ends_with(&format!("::{filter}")))
        {
            continue;
        }
        pairs.push(Pair {
            name,
            asm,
            fallback,
        });
    }

    let compared = compare_pairs(
        &lowered,
        fol_model,
        &host_target,
        None,
        pairs,
        samples,
        seed,
    )?;
    let Some(compared) = compared else {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            if let Some(filter) = routine_filter {
                format!("no verifiable asm routine with fallback named '{filter}' found")
            } else {
                "no asm routines with a host-arch arm and `fallback` body found".to_string()
            },
        ));
    };

    let mut results_json = Vec::new();
    let mut human_lines = Vec::new();
    let mut failures = Vec::new();
    let mut passed_count = 0usize;

    for (name, outcome) in &compared.outcomes {
        match outcome {
            Outcome::Pass { tested, skipped } => {
                passed_count += 1;
                human_lines.push(format!(
                    "PASS {name}: {tested} sample(s) matched ({skipped} out-of-domain skipped)"
                ));
                results_json.push(fol_json::json!({
                    "routine": name.clone(),
                    "status": "pass",
                    "tested": *tested,
                    "skipped": *skipped,
                }));
            }
            Outcome::Fail {
                sample,
                inputs,
                asm,
                fallback,
            } => {
                let msg = format!(
                    "FAIL {name} at sample #{sample} ({inputs}): asm={asm} != fallback={fallback}"
                );
                human_lines.push(msg.clone());
                failures.push(msg);
                results_json.push(fol_json::json!({
                    "routine": name.clone(),
                    "status": "fail",
                    "sample": *sample,
                    "inputs": inputs.clone(),
                    "asm": asm.clone(),
                    "fallback": fallback.clone(),
                }));
            }
        }
    }
    for (name, reason) in &compared.skipped {
        human_lines.push(format!("SKIP {name}: {reason}"));
        results_json.push(fol_json::json!({
            "routine": name.clone(),
            "status": "skipped",
            "reason": reason.clone(),
        }));
    }

    if !compared.status.success() || !failures.is_empty() {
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
            format!(
                "asm verify driver exited with {}: {}",
                compared.status, compared.stderr
            )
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
mod kinds;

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
