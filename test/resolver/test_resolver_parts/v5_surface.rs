use super::{resolve_package_from_folder, try_resolve_package_from_folder, unique_temp_root};
use fol_resolver::{ResolvedProgram, ResolverErrorKind, SymbolKind};
use std::fs;

fn resolve_source(label: &str, source: &str) -> ResolvedProgram {
    let temp_root = unique_temp_root(label);
    fs::create_dir_all(&temp_root).expect("Should create a temporary resolver fixture directory");
    fs::write(temp_root.join("main.fol"), source).expect("Should write the resolver fixture");
    resolve_package_from_folder(
        temp_root
            .to_str()
            .expect("Temporary resolver fixture path should be valid UTF-8"),
    )
}

fn symbol_kind(resolved: &ResolvedProgram, name: &str) -> Option<SymbolKind> {
    resolved
        .symbols
        .iter()
        .find(|symbol| symbol.name == name)
        .map(|symbol| symbol.kind)
}

/// Every reference named `name` resolves, and to a symbol of `kind`.
fn references_resolve_to(resolved: &ResolvedProgram, name: &str, kind: SymbolKind) -> usize {
    let references = resolved
        .references_with_ids()
        .filter(|(_, reference)| reference.name == name)
        .map(|(_, reference)| reference)
        .collect::<Vec<_>>();
    assert!(
        references.iter().all(|reference| reference
            .resolved
            .and_then(|symbol| resolved.symbol(symbol))
            .is_some_and(|symbol| symbol.kind == kind)),
        "every '{name}' reference should resolve to a {kind:?}"
    );
    references.len()
}

#[test]
fn test_resolver_registers_theorems_ghosts_and_logicals_by_kind() {
    let resolved = resolve_source(
        "v5_registered_kinds",
        concat!(
            "typ[gho] lst(T): ent = { con nil; con cons(head: T, tail: lst[T]); };\n",
            "fun[gho] len(T)(xs: lst[T]): nat = when(xs) {\n",
            "    is nil -> 0;\n",
            "    is cons(_, tail) -> len(tail) + 1;\n",
            "};\n",
            "log[gho] even(n: nat) = {\n",
            "    zero => n == 0;\n",
            "    step => exi k: nat, n == k + 2 and even(k);\n",
            "};\n",
            "thm[exp] even_four: even(4) = prf { app even::step; };\n",
        ),
    );

    assert_eq!(symbol_kind(&resolved, "lst"), Some(SymbolKind::Type));
    assert_eq!(symbol_kind(&resolved, "len"), Some(SymbolKind::Routine));
    assert_eq!(symbol_kind(&resolved, "even"), Some(SymbolKind::Routine));
    assert_eq!(
        symbol_kind(&resolved, "even_four"),
        Some(SymbolKind::Theorem)
    );
    assert!(references_resolve_to(&resolved, "tail", SymbolKind::Parameter) >= 1);
    assert!(references_resolve_to(&resolved, "k", SymbolKind::Parameter) >= 2);
    assert!(references_resolve_to(&resolved, "even", SymbolKind::Routine) >= 2);
}

#[test]
fn test_resolver_scopes_binders_and_parameters_over_clauses_and_statements() {
    let resolved = resolve_source(
        "v5_binder_scopes",
        concat!(
            "log grandparent(parent: rel[str, str]; g, c: str) = {\n",
            "    via => exi p: str, parent(g, p) and parent(p, c);\n",
            "};\n",
            "thm swap(a, b: int): all x, y: int, x + a == y + b -> exi z: int, z == x = prf {\n",
            "    fix x, y, h;\n",
            "    qed h;\n",
            "};\n",
        ),
    );

    assert!(references_resolve_to(&resolved, "p", SymbolKind::Parameter) >= 2);
    assert!(references_resolve_to(&resolved, "parent", SymbolKind::Parameter) >= 2);
    assert!(references_resolve_to(&resolved, "x", SymbolKind::Parameter) >= 2);
    assert!(references_resolve_to(&resolved, "z", SymbolKind::Parameter) >= 1);
    assert!(
        references_resolve_to(&resolved, "h", SymbolKind::Parameter) == 0,
        "a hypothesis a tactic introduced is left to the elaborator"
    );
}

#[test]
fn test_resolver_leaves_prelude_paths_in_ghost_bodies_to_the_elaborator() {
    let resolved = resolve_source(
        "v5_ghost_prelude_paths",
        concat!(
            "fun[gho] mag(x: big): nat = big::nat_abs(x);\n",
            "fun[gho] comm(a, b: nat): prp = nat::add_comm(a, b) == nat::add_comm(a, b);\n",
            "log[gho] small(x: big) = { under => big::nat_abs(x) < 10; };\n",
        ),
    );
    assert!(references_resolve_to(&resolved, "x", SymbolKind::Parameter) >= 2);
    assert!(references_resolve_to(&resolved, "a", SymbolKind::Parameter) >= 2);
}

#[test]
fn test_resolver_keeps_unknown_paths_in_exec_bodies_an_error() {
    let temp_root = unique_temp_root("v5_exec_prelude_path");
    fs::create_dir_all(&temp_root).expect("Should create a temporary resolver fixture directory");
    fs::write(
        temp_root.join("main.fol"),
        "fun[] magnitude(x: int): int = { return big::nat_abs(x); };\n",
    )
    .expect("Should write the exec prelude-path fixture");

    let errors = try_resolve_package_from_folder(
        temp_root
            .to_str()
            .expect("Temporary resolver fixture path should be valid UTF-8"),
    )
    .expect_err("exec code resolves strictly");
    assert!(!errors.is_empty());
}

#[test]
fn test_resolver_keeps_ghost_type_names_out_of_exec_code() {
    let temp_root = unique_temp_root("v5_exec_nat");
    fs::create_dir_all(&temp_root).expect("Should create a temporary resolver fixture directory");
    fs::write(
        temp_root.join("main.fol"),
        "fun[] count(n: nat): int = { return 0; };\n",
    )
    .expect("Should write the exec ghost-type fixture");

    let errors = try_resolve_package_from_folder(
        temp_root
            .to_str()
            .expect("Temporary resolver fixture path should be valid UTF-8"),
    )
    .expect_err("'nat' is a ghost-only type name");
    assert!(errors
        .iter()
        .any(|error| error.kind() == ResolverErrorKind::UnresolvedName));
}

#[test]
fn test_resolver_records_lemma_names_used_in_tactics_and_statements() {
    let resolved = resolve_source(
        "v5_tactic_lemmas",
        concat!(
            "thm base(p: prp): p -> p = prf { fix h; qed h; };\n",
            "thm uses(p: prp): p -> p = prf { qed base; };\n",
            "thm via_hav(p: prp): p -> p = prf { hav l = base(p); qed l; };\n",
            "thm prelude(n: nat): nat::succ(n) == n + 1 = prf { rew nat::add_succ; rfl; };\n",
        ),
    );
    assert!(
        references_resolve_to(&resolved, "base", SymbolKind::Theorem) >= 2,
        "a lemma named by `qed` and by a `hav` value resolves to the theorem"
    );
    assert_eq!(
        references_resolve_to(&resolved, "l", SymbolKind::Parameter),
        0,
        "a `hav` binding is not a reference"
    );
}
