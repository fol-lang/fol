use super::{typecheck_fixture_folder, typecheck_fixture_folder_errors};

const UNITS: &str = "
typ Distance: rec = { value: int };
typ Duration: rec = { value: int };
fun distance_value(d: Distance): int = { return d.value; };
";

#[test]
fn nominal_assignability_rejects_named_record_substitution() {
    for (surface, source) in [
        (
            "call to 'distance_value'",
            "fun main(value: Duration): int = { return distance_value(value); };",
        ),
        (
            "initializer for 'target'",
            "fun main(value: Duration): int = { var target: Distance = value; return target.value; };",
        ),
        (
            "assignment",
            "fun main(value: Duration): int = { var[mut] target: Distance = { value = 0 }; target = value; return target.value; };",
        ),
        (
            "return",
            "fun main(value: Duration): Distance = { return value; };",
        ),
        (
            "return",
            "fun main(value: Duration): opt[Distance] = { return value; };",
        ),
    ] {
        let source = format!("{UNITS}\n{source}");
        let errors = typecheck_fixture_folder_errors(&[("main.fol", &source)]);
        assert!(
            errors.iter().any(|error| {
                let message = error.message();
                message.starts_with(surface)
                    && message.contains("Distance")
                    && message.contains("Duration")
            }),
            "{surface}: {errors:#?}"
        );
    }
}

#[test]
fn nominal_assignability_preserves_aliases_and_contextual_literals() {
    let source = format!(
        "{UNITS}
ali DistanceAlias: Distance;
ali NestedAlias: DistanceAlias;
fun accepted(d: NestedAlias): opt[Distance] = {{ return d; }};
fun main(): int = {{
    var alias: NestedAlias = {{ value = 7 }};
    var canonical: Distance = alias;
    return distance_value(canonical) + distance_value({{ value = 5 }});
}};"
    );
    typecheck_fixture_folder(&[("main.fol", &source)]);
}

#[test]
fn nominal_assignability_infers_generic_arguments_without_crossing_record_types() {
    let model = "
typ Frame(T): rec = { payload: T };
typ Pallet(T): rec = { payload: T };
fun use_frame(T)(f: Frame[T]): T = { return f.payload; };
";
    let good = format!(
        "{model}
ali FrameAlias: Frame[int];
fun main(f: FrameAlias): int = {{ return use_frame(f); }};"
    );
    typecheck_fixture_folder(&[("main.fol", &good)]);
    let bad = format!("{model} fun main(p: Pallet[int]): int = {{ return use_frame(p); }};");
    let errors = typecheck_fixture_folder_errors(&[("main.fol", &bad)]);
    assert!(
        errors.iter().any(|error| {
            let message = error.message();
            message.starts_with("call to 'use_frame'")
                && message.contains("Frame")
                && message.contains("Pallet")
        }),
        "{errors:#?}"
    );
}

#[test]
fn nominal_assignability_checks_phantom_arguments_and_named_entries() {
    for (expected, actual, source) in [
        (
            "Unit[int]",
            "Unit[str]",
            "typ Unit(T): rec = { count: int };
             fun use_unit(value: Unit[int]): int = { return value.count; };
             fun main(value: Unit[str]): int = { return use_unit(value); };",
        ),
        (
            "ReadState",
            "WriteState",
            "typ ReadState: ent = { con ready; };
             typ WriteState: ent = { con ready; };
             fun use_state(value: ReadState): int = { return 1; };
             fun main(value: WriteState): int = { return use_state(value); };",
        ),
    ] {
        let errors = typecheck_fixture_folder_errors(&[("main.fol", source)]);
        assert!(
            errors.iter().any(|error| {
                let message = error.message();
                message.starts_with("call to")
                    && message.contains(expected)
                    && message.contains(actual)
            }),
            "{expected}/{actual}: {errors:#?}"
        );
    }
}
