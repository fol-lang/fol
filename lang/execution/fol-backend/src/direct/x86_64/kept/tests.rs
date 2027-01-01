use super::super::constants::Constant;
use super::*;
use asma::ir::{RelocKind, Relocation};
use fol_types::bytes::{Reader, Writer};

const ROUTINE: LoweredRoutineId = LoweredRoutineId(3);

/// A function with one byte of code that uses some symbols.
fn function(name: &str, byte: u8, uses: &[&str]) -> Function {
    let relocations = uses.iter().map(|symbol| Relocation {
        kind: RelocKind::X86Plt32,
        offset: 1,
        symbol: symbol.to_string(),
        addend: -4,
    });
    let number = name.strip_prefix("__fol_fn_");
    let owner = number.and_then(|number| Some(LoweredRoutineId(number.parse().ok()?)));
    Function {
        code: AssembledFunction {
            name: name.to_string(),
            arch: asma::target::Arch::X86_64,
            export: name == ENTRY,
            bytes: vec![byte],
            relocations: relocations.collect(),
            cfi_ops: Vec::new(),
        },
        role: owner.map_or(Role::Helper, |_| Role::Body),
        owner,
        inlined: BTreeSet::new(),
        calls: vec![Call {
            direct: true,
            place: places::packed(7, 0),
        }],
    }
}

fn program(functions: Vec<Function>) -> KeptCode {
    KeptCode {
        declarations: "the same".to_string(),
        entry: LoweredRoutineId(0),
        needs_runtime: true,
        uses_tasks: false,
        edits: 0,
        globals: BTreeSet::from([LoweredGlobalId(1)]),
        files: vec![SourceFile {
            path: "/a.fol".into(),
            shown: "a.fol".to_string(),
        }],
        constants: Constants::default(),
        functions,
    }
}

fn before() -> KeptCode {
    program(vec![
        function(ENTRY, 0, &["__fol_fn_3", "__fol_fn_4", "__fol_rt_start"]),
        function("__fol_fn_3", 1, &["__fol_cmp_ty_x"]),
        function("__fol_fn_4", 2, &["__fol_glob_1", "write"]),
        function("__fol_cmp_ty_x", 3, &[]),
    ])
}

/// What becomes of the program when `fresh` is emitted for routine 3.
fn changed(fresh: Vec<Function>) -> Option<KeptCode> {
    let change = Change {
        code: &before(),
        routines: &BTreeSet::from([ROUTINE]),
        line: &|_, line| Some(line + 2),
    };
    before().changed(program(fresh), &change)
}

fn entry() -> Function {
    function(ENTRY, 9, &["__fol_fn_3", "__fol_fn_4"])
}

#[test]
fn a_changed_routine_takes_the_place_of_the_old_one() {
    let code = changed(vec![entry(), function("__fol_fn_3", 8, &["__fol_fn_5"])]);
    assert_eq!(code, None, "nobody knows routine 5");

    let fresh = vec![
        entry(),
        function("__fol_fn_3", 8, &["__fol_fn_5"]),
        function("__fol_fn_5", 7, &[]),
    ];
    let code = changed(fresh).expect("all of it is known");
    let bytes = code.functions.iter().map(|one| one.code.bytes[0]);
    assert_eq!(
        bytes.collect::<Vec<_>>(),
        [9, 8, 2, 7],
        "the helper is unused"
    );
    let places = code.functions.iter().map(|one| one.calls[0].place);
    let (new, old) = (places::packed(7, 0), places::packed(9, 0));
    assert_eq!(places.collect::<Vec<_>>(), [new, new, old, new]);
    assert_eq!(code.edits(), 1);
}

#[test]
fn what_does_not_fit_gives_no_program() {
    let body = || function("__fol_fn_3", 8, &["__fol_cmp_ty_x"]);
    let helper = |byte| function("__fol_cmp_ty_x", byte, &[]);
    assert!(changed(vec![entry(), body()]).is_some());
    assert!(changed(vec![entry(), body(), helper(3)]).is_some());
    assert!(changed(vec![entry(), body(), helper(4)]).is_none());
    assert!(changed(vec![body()]).is_none(), "nothing starts it");
    for symbol in ["__fol_glob_2", "__fol_drop_ty_y", "__fol_ro_z"] {
        let body = function("__fol_fn_3", 8, &[symbol]);
        assert!(changed(vec![entry(), body]).is_none(), "{symbol}");
    }

    let mut other = program(vec![entry(), body()]);
    other.declarations = "others".to_string();
    let routines = BTreeSet::from([ROUTINE]);
    let change = |line| Change {
        code: &other,
        routines: &routines,
        line,
    };
    assert!(before()
        .changed(other.clone(), &change(&|_, line| Some(line)))
        .is_none());
    let fresh = program(vec![entry(), body()]);
    assert!(
        before().changed(fresh, &change(&|_, _| None)).is_none(),
        "nobody knows where routine 4 is now"
    );
}

#[test]
fn a_body_written_into_others_changes_them() {
    let mut code = before();
    code.functions[2].inlined.insert(ROUTINE);
    let routines = BTreeSet::from([ROUTINE]);
    assert_eq!(code.users(&routines), BTreeSet::from([LoweredRoutineId(4)]));
    assert_eq!(code.inlined(), routines);
    assert_eq!(
        code.held(),
        BTreeSet::from([ROUTINE, LoweredRoutineId(4)]),
        "helpers are no routines"
    );
}

#[test]
fn kept_code_is_read_as_it_was_written() {
    let mut code = before();
    code.functions[1].inlined.insert(LoweredRoutineId(4));
    code.constants.name(Constant::Text(b"text".to_vec()));
    code.constants.name(Constant::Number(7));
    let mut out = Writer::default();
    code.write(&mut out);
    let mut from = Reader { rest: &out.bytes };
    assert_eq!(KeptCode::read(&mut from), Some(code));
    assert!(from.rest.is_empty());
    for end in 0..out.bytes.len() {
        let rest = &out.bytes[..end];
        assert_eq!(KeptCode::read(&mut Reader { rest }), None);
    }
}
