//! Contracts are stated with programs and ghost definitions, never with a
//! theorem, and mean the same whatever else is proved in the package.

use fol_testkit::{strip_ansi, TempFixture};
use std::path::{Path, PathBuf};
use std::process::Command;

const BUILD: &str = r#"
pro[] build(): non = {
    var build = .build();
    build.meta({ name = "app", version = "0.1.0" });
    build.add_dep({ alias = "kit", source = "loc", target = "deps/kit" });
    var graph = build.graph();
    var app = graph.add_exe({
        name = "app",
        root = "src/main.fol",
        fol_model = "memo",
    });
    graph.install(app);
    graph.add_run(app);
    return;
};
"#;

const KIT_BUILD: &str = r#"
pro[] build(): non = {
    var build = .build();
    build.meta({ name = "kit", version = "0.1.0" });
    var graph = build.graph();
    var lib = graph.add_static_lib({ name = "kit", root = "src/lib.fol", fol_model = "memo" });
    graph.install(lib);
    return;
};
"#;

const KIT: &str = "fun[exp, gho] small(n: big): prp = 0 <= n;
thm[exp] truth: 1 == 1 = prf { rfl; };
fun[exp, gho] based(n: big): prp = truth == truth;
";

const MAIN: &str = "pro[] main(): int = { return 0; };\n";

/// A proof that no contract mentions.
const UNRELATED: &str = "fun[ens = res == 0] decoy(n: int): int = { return 0; };
thm (decoy)spec(n: int): decoy(n) == 0 = prf { unf decoy; smp; };
";

const TRUTH: &str = "thm truth: 1 == 1 = prf { rfl; };\n";
const SMALL: &str = "fun[gho] small(n: big): prp = 0 <= n;\n";

/// Runs `folc code` on a package with `source` and the imported package `name`.
fn run(source: &str, (name, kit): (&str, &str), command: &str) -> (bool, String) {
    let fixture = TempFixture::new("fol-contract-isolation");
    let root = fixture.join("app");
    for (path, text) in [
        ("build.fol", BUILD.replace("kit", name).as_str()),
        ("src/main.fol", source),
        (
            &format!("deps/{name}/build.fol"),
            &KIT_BUILD.replace("kit", name),
        ),
        (&format!("deps/{name}/src/lib.fol"), kit),
    ] {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    folc(&root, &[command])
}

fn folc(root: &Path, args: &[&str]) -> (bool, String) {
    let std_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("lang/library/std");
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .current_dir(root)
        .arg("--std-root")
        .arg(std_root)
        .arg("code")
        .args(args)
        .output()
        .expect("folc runs");
    let out = String::from_utf8_lossy(&output.stdout);
    let err = String::from_utf8_lossy(&output.stderr);
    (
        output.status.success(),
        strip_ansi(&format!("{out}\n{err}")),
    )
}

fn check(source: &str) -> (bool, String) {
    run(source, ("kit", KIT), "check")
}

/// Checks `source` alone and next to an unrelated proof: both are accepted.
#[track_caller]
fn accepted(source: &str) {
    for unrelated in ["", UNRELATED] {
        let source = format!("{source}\n{unrelated}{MAIN}");
        let (ok, text) = check(&source);
        assert!(ok, "{source}\n{text}");
    }
}

/// Checks `source` alone and next to an unrelated proof: both say `message`.
#[track_caller]
fn refused(source: &str, message: &str) {
    for unrelated in ["", UNRELATED] {
        let source = format!("{source}\n{unrelated}{MAIN}");
        let (ok, text) = check(&source);
        assert!(!ok, "{source}\n{text}");
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains(message), "{source}\n{text}");
    }
}

fn uses_theorem(word: &str, path: &str) -> String {
    format!(
        "`{word}` uses the theorem `{path}`, and a contract cannot rest on a proof; state what \
         it needs as a proposition"
    )
}

fn rests_on_theorem(word: &str, path: &str, theorem: &str) -> String {
    format!(
        "`{word}` uses `{path}`, which rests on the theorem `{theorem}`, and a contract cannot \
         rest on a proof"
    )
}

/// A loop that counts to `n` with the given measure and invariant.
fn counting(dec: &str, inv: &str) -> String {
    format!(
        "fun[req = 0 <= n and n <= 9, ens = res == n] count(n: int): int = {{
    var[mut] i: int = 0;
    loop[dec = {dec}, inv = 0 <= i and i <= n and {inv}](i < n) {{ i = i + 1; }};
    return i;
}};
"
    )
}

#[test]
fn a_clause_cannot_name_a_theorem() {
    refused(
        &format!("{TRUTH}fun[req = truth] f(x: int): int = {{ return x; }};"),
        &uses_theorem("req", "app::truth"),
    );
    refused(
        &format!("{TRUTH}fun[ens = truth] f(x: int): int = {{ return x; }};"),
        &uses_theorem("ens", "app::truth"),
    );
}

#[test]
fn a_clause_cannot_name_an_axiom() {
    refused(
        "thm[axm] lucky: 1 == 2;
fun[req = lucky] f(x: int): int = { return x; };",
        &uses_theorem("req", "app::lucky"),
    );
}

#[test]
fn a_clause_cannot_use_a_proof_as_an_argument() {
    refused(
        &format!(
            "{TRUTH}fun[gho] given(p: prp): prp = p;
fun[req = given(truth)] f(x: int): int = {{ return x; }};"
        ),
        &uses_theorem("req", "app::truth"),
    );
}

#[test]
fn a_clause_cannot_name_what_a_contract_proves() {
    refused(
        "fun[ens = res == n] same(n: int): int = { return n; };
fun[req = same::spec(x)] f(x: int): int = { return x; };",
        &uses_theorem("req", "app::same::spec"),
    );
}

#[test]
fn a_clause_cannot_name_a_law() {
    refused(
        "std ordered(T): pro = { fun le(other: T): bol; thm refl: self.le(self); };
fun[req = ordered::refl] f(x: int): int = { return x; };",
        &uses_theorem("req", "app::ordered::refl"),
    );
}

#[test]
fn a_clause_cannot_reach_a_theorem_through_definitions() {
    let chain = format!(
        "{TRUTH}fun[gho] inner(n: big): prp = truth == truth;
fun[gho] middle(n: big): prp = inner(n);
fun[gho] outer(n: big): prp = 0 <= n and middle(n);
"
    );
    refused(
        &format!("{chain}fun[req = outer(x)] f(x: int): int = {{ return x; }};"),
        &rests_on_theorem("req", "app::outer", "app::truth"),
    );
    refused(
        &format!("{chain}fun[ens = inner(res)] f(x: int): int = {{ return x; }};"),
        &rests_on_theorem("ens", "app::inner", "app::truth"),
    );
}

#[test]
fn an_imported_theorem_is_refused_and_an_imported_definition_is_not() {
    let imported = "use kit: pkg = {\"kit\"};\n";
    refused(
        &format!("{imported}fun[req = kit::truth] f(x: int): int = {{ return x; }};"),
        &uses_theorem("req", "kit::truth"),
    );
    refused(
        &format!("{imported}fun[req = kit::based(x)] f(x: int): int = {{ return x; }};"),
        &rests_on_theorem("req", "kit::based", "kit::truth"),
    );
    accepted(&format!(
        "{imported}fun[req = kit::small(x), ens = kit::small(res)] f(x: int): int = {{ return x; }};"
    ));
}

#[test]
fn a_loop_invariant_uses_definitions_only() {
    let measure = "big::nat_abs(n - i)";
    refused(
        &format!("{TRUTH}{}", counting(measure, "truth")),
        &uses_theorem("inv", "app::truth"),
    );
    accepted(&format!(
        "{SMALL}{}",
        counting(measure, "(0 <= n or small(n))")
    ));
}

#[test]
fn a_loop_invariant_can_say_that_a_definition_implies_itself() {
    accepted(&format!(
        "{SMALL}{}",
        counting("big::nat_abs(n - i)", "(small(n) -> small(n))")
    ));
}

#[test]
fn a_measure_uses_definitions_only() {
    refused(
        &format!("{TRUTH}{}", counting("truth", "0 <= n")),
        &uses_theorem("dec", "app::truth"),
    );
    let routine = |measure: &str| {
        format!(
            "fun[dec = {measure}] down(n: int): int = {{
    if (n <= 0) {{ return 0; }} else {{ }};
    return down(n - 1);
}};
"
        )
    };
    refused(
        &format!("{TRUTH}{}", routine("truth")),
        &uses_theorem("dec", "app::truth"),
    );
    accepted(&format!(
        "fun[gho] size(n: big): nat = big::nat_abs(n);\n{}",
        routine("size(n)")
    ));
}

#[test]
fn an_asm_contract_uses_definitions_only() {
    let asm = |clauses: &str| {
        format!(
            "asm[x86_64, {clauses}] same(n: int[64]): int[64] = {{
    mov rax, $n
    ret
}};
"
        )
    };
    refused(
        &format!("{TRUTH}{}", asm("req = truth")),
        &uses_theorem("req", "app::truth"),
    );
    refused(
        &format!("{TRUTH}{}", asm("ens = truth")),
        &uses_theorem("ens", "app::truth"),
    );
    accepted(&format!("{SMALL}{}", asm("req = small(n)")));
}

#[test]
fn a_type_invariant_cannot_use_a_ghost_definition() {
    refused(
        &format!("{SMALL}typ[inv = small(self.v)] Box: rec = {{ var v: int; }};"),
        "the invariant of a type is known before the ghost definition `app::small`; write out \
         what it says",
    );
    refused(
        &format!("{TRUTH}typ[inv = truth] Box: rec = {{ var v: int; }};"),
        &uses_theorem("inv", "app::truth"),
    );
}

#[test]
fn ghost_definitions_state_contracts() {
    accepted(&format!(
        "{SMALL}fun[req = small(x), ens = small(res)] f(x: int): int = {{ return x; }};"
    ));
    accepted(&format!(
        "{SMALL}fun[gho] outer(n: big): prp = small(n);
fun[req = outer(x), ens = res == x] f(x: int): int = {{ return x; }};"
    ));
    accepted(
        "log[gho] okay(n: big) = { any => 0 <= n; };
fun[req = okay(x)] f(x: int): int = { return x; };",
    );
    accepted(
        "typ[gho] shade: ent = { con dim; con lit(v: big); };
fun[req = shade::dim == shade::dim] f(x: int): int = { return x; };",
    );
}

#[test]
fn a_contract_with_a_definition_binds_its_callers() {
    refused(
        &format!(
            "{SMALL}fun[req = small(x)] f(x: int): int = {{ return x; }};
fun[] g(y: int): int = {{ return f(y); }};"
        ),
        "call to `app::f` from `app::g` does not prove precondition",
    );
}

#[test]
fn executable_code_cannot_name_proofs_or_ghosts() {
    for (definition, condition, name) in [
        (TRUTH, "truth", "truth"),
        ("thm[axm] lucky: 1 == 2;\n", "lucky", "lucky"),
        (SMALL, "small(x)", "small"),
    ] {
        refused(
            &format!(
                "{definition}fun f(x: int): int = {{ if ({condition}) {{ return x; }} else {{ }}; \
                 return 0; }};"
            ),
            &format!(
                "exec code names '{name}', a ghost or proof declaration that is erased before \
                 lowering"
            ),
        );
    }
}

#[test]
fn a_package_is_not_taken_for_the_standard_library() {
    const OWN: &str = "fun[exp] crc32(text: str): int = { return 4242; };
thm[exp] always: crc32(\"abc\") == 4242 = prf { evl; };
";
    for name in ["hash", "codec", "kit"] {
        let main = format!(
            "use own: pkg = {{\"{name}\"}};
pro[] main(): int = {{ if (own::crc32(\"abc\") == 4242) {{ return 0; }}; return 3; }};\n"
        );
        let (ok, text) = run(&main, (name, OWN), "run");
        assert!(ok, "{name}: {text}");
    }
}

#[test]
fn the_standard_library_has_fast_routines() {
    let fixture = TempFixture::new("fol-fast-routines");
    let std_dep = "source = \"internal\", target = \"standard\"";
    let build = BUILD.replace("source = \"loc\", target = \"deps/kit\"", std_dep);
    let main = "use own: pkg = {\"kit\"};
pro[] main(): int = { if (own::codec::crc32(\"abc\") == 891568578) { return 0; }; return 3; };\n";
    std::fs::create_dir_all(fixture.join("src")).unwrap();
    std::fs::write(fixture.join("build.fol"), build).unwrap();
    std::fs::write(fixture.join("src/main.fol"), main).unwrap();
    let (ok, text) = folc(fixture.path(), &["build"]);
    assert!(ok, "{text}");
    let mut programs = Vec::new();
    files_under(&fixture.join(".fol"), &mut programs);
    let name = b"fol_rt_fast_crc32";
    let has_name = |path: &PathBuf| {
        let bytes = std::fs::read(path).unwrap();
        path.ends_with("app") && bytes.windows(name.len()).any(|part| part == name)
    };
    assert!(programs.iter().any(has_name), "{programs:?}");
}

fn files_under(folder: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        match entry.path() {
            path if path.is_dir() => files_under(&path, files),
            path => files.push(path),
        }
    }
}

#[test]
fn calls_of_the_standard_library_keep_its_contracts() {
    let build = BUILD.replace(
        "source = \"loc\", target = \"deps/kit\"",
        "source = \"internal\", target = \"standard\"",
    );
    for (body, is_kept) in [
        ("return kit::math::align_down(-5, 4);", false),
        ("return kit::math::align_down(5, 4);", true),
        (
            "var f: {fun (x, y: int): int} = kit::math::align_down; return f(5, 4);",
            false,
        ),
        ("return kit::math::rat_new(3, -2).den;", false),
        ("return kit::math::clamp_int(5, 1, 3);", true),
        (
            "return kit::math::rat_neg(kit::math::rat_from_int(3)).num;",
            true,
        ),
        (
            "return kit::math::range_clamp({ lo = 9, hi = 3 }, 5);",
            false,
        ),
        (
            "return kit::math::range_clamp({ lo = 3, hi = 9 }, 5);",
            true,
        ),
        (
            "var f: {fun (x: int): kit::math::Rat} = kit::math::rat_from_int; return f(3).num;",
            true,
        ),
    ] {
        for folder in ["app", "std"] {
            let fixture = TempFixture::new("fol-std-contracts");
            let root = fixture.join(folder);
            let main = format!("use kit: pkg = {{\"kit\"}};\npro[] main(): int = {{ {body} }};\n");
            std::fs::create_dir_all(root.join("src")).unwrap();
            std::fs::write(root.join("build.fol"), &build).unwrap();
            std::fs::write(root.join("src/main.fol"), main).unwrap();
            let (ok, text) = folc(&root, &["check"]);
            assert_eq!(ok, is_kept, "{folder}: {body}\n{text}");
            assert!(ok || text.contains("V1008"), "{folder}: {body}\n{text}");
        }
    }
}

#[test]
fn a_package_named_std_is_checked_like_any_other() {
    const SUM: &str = "fun[exp] sum(s: int): int = { return 5; };\n";
    let call = MAIN.replace("return 0", "return own::big(9999)");
    for (kit, main, code) in [
        (
            "thm[exp] wrong: sum(3) == 99 = prf { evl; };\n",
            MAIN,
            "V1004",
        ),
        (
            "fun[exp, ens = res == 99] big(s: int): int = { return 5; };\n",
            MAIN,
            "V1008",
        ),
        (
            "fun[exp, req = s <= 10] big(s: int): int = { return s; };\n",
            &call,
            "V1008",
        ),
    ] {
        for name in ["kit", "std"] {
            let main = format!("use own: pkg = {{\"{name}\"}};\n{main}");
            let (ok, text) = run(&main, (name, &format!("{SUM}{kit}")), "check");
            assert!(!ok && text.contains(code), "{name}: {kit}\n{text}");
        }
    }
}

#[test]
fn a_division_keeps_its_check_where_products_wrap() {
    const SOURCE: &str =
        "fun[req = 0 < d, ens = res == 100 % d] rest(d: int): int = { return 100 % d; };
pro[] show(n: int): int = { if (n > 0) { var k: int = n * 4; return rest(k); }; return 0; };
pro[] main(): int = { return show(4611686018427387904); };
";
    let fixture = TempFixture::new("fol-wrapped-contract");
    let build = BUILD.replace(
        "    build.add_dep({ alias = \"kit\", source = \"loc\", target = \"deps/kit\" });\n",
        "",
    );
    std::fs::create_dir_all(fixture.join("src")).unwrap();
    std::fs::write(fixture.join("build.fol"), build).unwrap();
    std::fs::write(fixture.join("src/main.fol"), SOURCE).unwrap();
    for (mode, fault) in [("release-safe", "overflow"), ("release-fast", "zero")] {
        let (_, text) = folc(fixture.path(), &["run", "--optimize", mode]);
        assert!(text.contains("fol runtime fault"), "{mode}: {text}");
        assert!(text.contains(fault), "{mode}: {text}");
    }
}
