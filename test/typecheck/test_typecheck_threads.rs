use super::*;
use fol_typecheck::TypecheckCapabilityModel;

const PRELUDE: &str = "\
typ Item: rec = { value: int };
typ File()(fin): rec = { descriptor: int };
pro (File)finalize(): non = { return; };
typ Job: rec = { act: {fun (): int}, id: int };
fun[] seven(): int = { return 7; };
fun[] file(): File = { return { descriptor = 1 }; };
fun[] job(): Job = { return { act = seven, id = 1 }; };
fun[] act(): {fun (): int} = { return seven; };
fun[] wait(): int = { return 1; };
pro[] run(job: Job): non = { return; };
pro[] run_all(jobs: vec[Job]): non = { return; };
pro[] put(out: chn[tx, File]): non = { return; };
pro[] eat(input: chn[rx, int]): non = { return; };
pro[] show(item: Item[bor]): non = { return; };
pro[] work(state: mux[Item]): non = { state.lock(); state.value = 1; state.unlock(); return; };
";

/// Check `declarations` and a `main` that runs `body`.
fn check(declarations: &str, body: &str) -> Vec<TypecheckError> {
    let source = format!(
        "{PRELUDE}{declarations}\n\
         pro[] main(): int = {{\n\
             {body}\n\
             return 0;\n\
         }};\n"
    );
    let root = unique_temp_dir("threads");
    write_fixture_files(root.path(), &[("app/main.fol", source.as_str())]);
    typecheck_fixture_workspace_with_models(
        root.path(),
        "app",
        ResolverConfig::default(),
        TypecheckConfig {
            capability_model: TypecheckCapabilityModel::Std,
        },
    )
    .err()
    .unwrap_or_default()
}

fn assert_refused(cases: &[(&str, &str)], kind: TypecheckErrorKind, message: &str) {
    for (declarations, body) in cases {
        let errors = check(declarations, body);
        assert!(
            errors
                .iter()
                .any(|error| error.kind() == kind && error.message().contains(message)),
            "expected '{message}' for:\n{declarations}\n{body}\ngot: {errors:#?}"
        );
    }
}

fn assert_accepted(cases: &[(&str, &str)]) {
    for (declarations, body) in cases {
        let errors = check(declarations, body);
        assert!(
            errors.is_empty(),
            "expected no errors for:\n{declarations}\n{body}\ngot: {errors:#?}"
        );
    }
}

#[test]
fn borrowed_values_cannot_be_captured_by_a_task() {
    let owner = "var item: Item = { value = 1 }; var[bor] view: Item = [bor]item;";
    for operation in ["mov", "cln", "bor"] {
        let body = format!("{owner} [>]pro()[view[{operation}]] = {{ var x: int = view.value; }};");
        assert_refused(
            &[("", &body)],
            TypecheckErrorKind::Ownership,
            "capture 'view[",
        );
        assert_refused(
            &[("", &body)],
            TypecheckErrorKind::Ownership,
            "borrowed values cannot cross a spawn or async thread boundary",
        );
    }
    assert_refused(
        &[(
            "pro[] go(view: Item[bor]): non = { [>]pro()[view[cln]] = { var x: int = view.value; }; return; };",
            "",
        )],
        TypecheckErrorKind::Ownership,
        "cloned capture 'view[cln]' cannot enter the task",
    );
}

#[test]
fn a_refused_capture_is_marked_in_the_capture_list() {
    let errors = check(
        "",
        "var one: File = file();\n[>]pro()[one[mov]] = {\nvar x: int = one.descriptor;\n};",
    );
    let origin = errors
        .iter()
        .find(|error| error.message().contains("moved capture 'one[mov]'"))
        .and_then(|error| error.origin())
        .expect("the capture is refused with a place");
    assert_eq!((origin.column, origin.length), (10, 3));
}

#[test]
fn values_tied_to_their_thread_cannot_reach_a_task() {
    assert_refused(
        &[
            (
                "",
                "var one: File = file(); [>]pro()[one[mov]] = { var x: int = one.descriptor; };",
            ),
            (
                "",
                "var files: chn[File]; [>]pro()[files[tx]] = { return; };",
            ),
            ("", "var files: chn[File]; [>]put(files[tx]);"),
            ("", "var one = file() | async;"),
        ],
        TypecheckErrorKind::Ownership,
        "a 'fin' value cannot cross a spawn or async task boundary",
    );
    assert_refused(
        &[
            ("", "[>]run(job());"),
            ("", "var one: Job = job(); [>]run([mov]one);"),
            ("", "var jobs: vec[Job] = {job()}; [>]run_all([mov]jobs);"),
            (
                "",
                "var one: Job = job(); [>]pro()[one[mov]] = { var x: int = one.id; };",
            ),
            ("", "var jobs: chn[Job]; [>]pro()[jobs[tx]] = { return; };"),
            ("", "var one = act() | async;"),
            ("", "var one = job() | async;"),
        ],
        TypecheckErrorKind::Ownership,
        "a routine value cannot cross a spawn or async thread boundary",
    );
}

#[test]
fn routine_values_do_not_satisfy_send() {
    assert_refused(
        &[(
            "pro[] take(T: send)(value: T): non = { return; };",
            "var one: Job = job(); take([mov]one);",
        )],
        TypecheckErrorKind::IncompatibleType,
        "to satisfy the 'send' capability",
    );
}

#[test]
fn an_eventual_cannot_be_captured_by_a_detached_task() {
    assert_refused(
        &[(
            "",
            "var later = wait() | async; [spn, det]pro()[later[mov]] = { var x: int = later | await; };",
        )],
        TypecheckErrorKind::Ownership,
        "an eventual handle cannot enter a detached task",
    );
    assert_accepted(&[(
        "",
        "var later = wait() | async; [>]pro()[later[mov]] = { var x: int = later | await; };",
    )]);
}

#[test]
fn a_mutex_is_reached_only_through_its_lock() {
    for operation in ["mov", "cpy", "cln", "bor"] {
        let body = format!(
            "var state: mux[Item] = {{ value = 1 }}; [>]pro()[state[{operation}]] = {{ var x: int = state.value; }};"
        );
        assert_refused(
            &[("", &body)],
            TypecheckErrorKind::Ownership,
            "mutex 'state' cannot be captured",
        );
    }
    assert_refused(
        &[
            ("typ Shared: rec = { state: mux[Item] };", ""),
            ("typ Either: ent = { con State: mux[Item]; };", ""),
            ("pro[] make(): mux[Item] = { return { value = 1 }; };", ""),
            ("", "var many: vec[mux[Item]] = {};"),
            ("", "var one: opt[mux[Item]] = nil;"),
            ("", "var line: chn[mux[Item]];"),
            ("", "var one: ptr[shared, sync, mux[Item]];"),
        ],
        TypecheckErrorKind::Unsupported,
        "'mux[T]' can only be the type of a parameter or of a local binding",
    );
    assert_refused(
        &[(
            "pro[] peek(T)(state: mux[Item], other: T): int = { return state.value; };",
            "",
        )],
        TypecheckErrorKind::InvalidInput,
        "requires 'state.lock()'",
    );
    assert_refused(
        &[
            ("", "var state: mux[File] = { descriptor = 1 };"),
            ("pro[] use_file(state: mux[File]): non = { return; };", ""),
        ],
        TypecheckErrorKind::Unsupported,
        "mutex 'state' cannot guard 'File'",
    );
    assert_accepted(&[
        ("", "var state: mux[Item] = { value = 1 }; [>]work(state); [>]work(state);"),
        (
            "pro[] bump(T)(state: mux[Item], other: T): non = { state.lock(); state.value = 2; state.unlock(); return; };",
            "var state: mux[Item] = { value = 1 }; [>]bump(state, 1);",
        ),
    ]);
}

#[test]
fn borrows_taken_through_a_guard_end_before_it() {
    let refused = |rest: &str| {
        format!(
            "var state: mux[Item] = {{ value = 1 }}; var[mut, bor] guard: Item = ([bor]state).lock(); {rest}"
        )
    };
    let holder = "typ Holder: rec = { item: Item[bor] };";
    for rest in [
        "var[bor] kept: Item = [bor]guard; [end]guard; var x: int = kept.value;",
        "var kept: Holder = { item = guard }; [end]guard; var x: int = kept.item.value;",
        "var kept: Holder = { item = [bor]guard }; [end]guard; var x: int = kept.item.value;",
        "var kept: vec[Item[bor]] = {[bor]guard}; [end]guard; var x: int = kept[0].value;",
    ] {
        assert_refused(
            &[(holder, &refused(rest))],
            TypecheckErrorKind::Ownership,
            "mutex guard 'guard' cannot end here, because 'kept' still borrows",
        );
    }
    for rest in [
        "var[bor] kept: Item = [bor]guard; var x: int = kept.value; [end]guard;",
        "show(guard); guard.value = 2; [end]guard;",
        "var kept: Holder = { item = [bor]guard }; var x: int = kept.item.value; [end]guard;",
    ] {
        assert_accepted(&[(holder, &refused(rest))]);
    }
}

#[test]
fn a_guard_cannot_be_held_while_a_channel_is_iterated() {
    assert_refused(
        &[(
            "",
            "var state: mux[Item] = { value = 1 }; var line: chn[int]; \
             var[mut, bor] guard: Item = ([bor]state).lock(); \
             for (value in line[rx]) { guard.value = value; };",
        )],
        TypecheckErrorKind::Ownership,
        "a mutex guard cannot cross blocking channel iteration",
    );
}

#[test]
fn a_receiver_is_handed_over_once() {
    assert_refused(
        &[
            ("", "var line: chn[int]; eat(line[rx]); eat(line[rx]);"),
            ("", "var line: chn[int]; eat(line[rx]); var one: opt[int] = line[rx];"),
            ("", "var line: chn[int]; eat(line[rx]); for (value in line[rx]) { };"),
            ("", "var line: chn[int]; eat(line[rx]); select { when line as value { } * { } };"),
            (
                "",
                "var line: chn[int]; if (true) { eat(line[rx]); } else {}; var one: opt[int] = line[rx];",
            ),
            (
                "",
                "var line: chn[int]; var input: chn[rx, int] = line[rx]; var other: chn[rx, int] = line[rx];",
            ),
        ],
        TypecheckErrorKind::Ownership,
        "use of moved channel receiver binding 'line'",
    );
    assert_refused(
        &[(
            "",
            "var line: chn[int]; var[mut] turn: int = 0; loop (turn < 2) { eat(line[rx]); turn = turn + 1; };",
        )],
        TypecheckErrorKind::Ownership,
        "'line' is moved in a loop, and the next round would find it empty",
    );
}

#[test]
fn a_capture_moves_its_owner_once() {
    assert_refused(
        &[(
            "",
            "var seed: int = 1; var owned: ptr[int] = [ref]seed; var[mut] turn: int = 0; \
             loop (turn < 2) { [>]pro()[owned[mov]] = { return; }; turn = turn + 1; };",
        )],
        TypecheckErrorKind::Ownership,
        "'owned' is moved in a loop, and the next round would find it empty",
    );
}

#[test]
fn a_moved_value_is_sent_through_a_sender_value() {
    assert_accepted(&[(
        "pro[] give(out: chn[tx, ptr[int]], owned: ptr[int]): non = { var sent: err[ptr[int]] = [mov]owned | out; return; };",
        "var line: chn[ptr[int]]; var out: chn[tx, ptr[int]] = line[tx]; var seed: int = 1; \
         var owned: ptr[int] = [ref]seed; var sent: err[ptr[int]] = [mov]owned | out;",
    )]);
    assert_refused(
        &[(
            "",
            "var line: chn[ptr[int]]; var out: chn[tx, ptr[int]] = line[tx]; var seed: int = 1; \
             var owned: ptr[int] = [ref]seed; var sent: err[ptr[int]] = [mov]owned | out; var again: ptr[int] = [mov]owned;",
        )],
        TypecheckErrorKind::Ownership,
        "use of moved",
    );
}
