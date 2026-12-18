use std::collections::{BTreeMap, HashMap};
use std::thread;

use crate::{
    from_reader, from_slice, from_str, from_value, json, json_enum, json_struct, to_raw_value,
    to_string, to_string_pretty, to_value, to_writer, Category, Map, RawValue, Reader, Value,
};

#[derive(Debug, PartialEq)]
struct SkipTarget {
    keep: i32,
}

json_struct! {
    SkipTarget {
        keep: "keep",
    }
}

#[derive(Debug, PartialEq)]
struct InnerOk {
    x: i32,
}

json_struct! {
    InnerOk {
        x: "x",
    }
}

#[derive(Debug, PartialEq)]
struct InnerColliding {
    kind: String,
    x: i32,
}

json_struct! {
    InnerColliding {
        kind: "kind",
        x: "x",
    }
}

#[derive(Debug, PartialEq)]
struct InnerOptColliding {
    kind: Option<String>,
    x: i32,
}

json_struct! {
    InnerOptColliding {
        kind: "kind" [default, skip_if = Option::is_none],
        x: "x",
    }
}

#[derive(Debug, PartialEq)]
enum StrictInternal {
    Dot,
    OkWrap(InnerOk),
    Collide(InnerColliding),
    OptCollide(InnerOptColliding),
    Pair { a: i32, b: String },
    StructCollide { kind: String, x: i32 },
    StructOptCollide { kind: Option<String>, x: i32 },
}

json_enum! {
    #[tag = "kind"] #[deny_unknown_fields]
    StrictInternal {
        Dot: "dot",
        OkWrap: "ok_wrap" (_),
        Collide: "collide" (_),
        OptCollide: "opt_collide" (_),
        Pair: "pair" { a: "a", b: "b" },
        StructCollide: "struct_collide" { kind: "kind", x: "x" },
        StructOptCollide: "struct_opt_collide" {
            kind: "kind" [default, skip_if = Option::is_none],
            x: "x",
        },
    }
}

#[derive(Debug, PartialEq)]
enum LaxInternal {
    Dot,
    MapWrap(BTreeMap<String, i32>),
}

json_enum! {
    #[tag = "kind"] #[de_only]
    LaxInternal {
        Dot: "dot",
        MapWrap: "map_wrap" (_),
    }
}

#[derive(Debug, PartialEq)]
enum UntaggedVal {
    Empty,
    StrictObj { x: i32 },
    Pair(i32, String),
    Num(i64),
    Text(String),
}

json_enum! {
    #[untagged] #[deny_unknown_fields]
    UntaggedVal {
        Empty: "empty",
        StrictObj: "strict_obj" { x: "x" },
        Pair: "pair" (_, _),
        Num: "num" (_),
        Text: "text" (_),
    }
}

#[derive(Debug, PartialEq)]
enum ExternalEnum {
    Unit,
    Newtype(i32),
    Tuple(i32, bool),
    Struct { name: String },
}

json_enum! {
    #[deny_unknown_fields]
    ExternalEnum {
        Unit: "unit",
        Newtype: "newtype" (_),
        Tuple: "tuple" (_, _),
        Struct: "struct" { name: "name" },
    }
}

#[derive(Debug, PartialEq)]
enum AdjacentEnum {
    Unit,
    Data(i32),
    Pair(i32, String),
    Rec { flag: bool },
}

json_enum! {
    #[tag = "t"] #[content = "c"] #[deny_unknown_fields]
    AdjacentEnum {
        Unit: "unit",
        Data: "data" (_),
        Pair: "pair" (_, _),
        Rec: "rec" { flag: "flag" },
    }
}

#[test]
fn rfc8259_primitives_whitespace_and_rejection() {
    assert_eq!(from_str::<Value>(" \t\r\nnull\n ").unwrap(), Value::Null);
    assert_eq!(from_str::<Value>("true").unwrap(), Value::Bool(true));
    assert_eq!(from_str::<Value>("false").unwrap(), Value::Bool(false));
    assert_eq!(from_str::<Value>("\"a\\nb\\t\\u0041\"").unwrap(), "a\nb\tA");
    assert_eq!(from_str::<Value>("[1,2,3]").unwrap(), json!([1, 2, 3]));
    assert_eq!(
        from_str::<Value>(r#"{"a":1,"b":[true,null]}"#).unwrap(),
        json!({"a": 1, "b": [true, null]})
    );

    let invalid = [
        "",
        " ",
        "true false",
        "[1,]",
        r#"{"a":1,}"#,
        "01",
        "-01",
        ".5",
        "1.",
        "1e",
        "+1",
        "\"raw\nnewline\"",
        "\"raw\x00nul\"",
        r#""\x41""#,
        r#""\u123""#,
        r#""\uZZZZ""#,
        "{1: 2}",
        "tru",
        "fals",
        "nul",
    ];
    for input in invalid {
        let err = from_str::<Value>(input).unwrap_err();
        assert!(
            err.is_syntax() || err.is_eof(),
            "expected syntax/eof for {input:?}, got {err:?}"
        );
    }

    let bad_utf8 = b"\"\xff\"";
    assert!(from_slice::<Value>(bad_utf8).unwrap_err().is_syntax());
}

#[test]
fn pretty_writer_reader_pointer_and_raw_value() {
    let val = json!({"a/b": [10, {"c~d": "ok"}]});
    assert_eq!(val.pointer("/a~1b/1/c~0d"), Some(&json!("ok")));

    let pretty = to_string_pretty(&val).unwrap();
    let parsed: Value = from_reader(pretty.as_bytes()).unwrap();
    assert_eq!(parsed, val);

    let mut sink = Vec::new();
    to_writer(&mut sink, &val).unwrap();
    assert_eq!(from_slice::<Value>(&sink).unwrap(), val);

    let raw = to_raw_value(&val).unwrap();
    let validated = RawValue::from_string(format!("  {}  ", raw.get())).unwrap();
    assert_eq!(validated.get(), raw.get());
}

#[test]
fn exact_ieee754_float_conversion_and_overflow() {
    let exact_cases = [
        "0.0",
        "-0.0",
        "0.1",
        "0.2",
        "0.3",
        "1e22",
        "1e23",
        "1e-22",
        "1e-23",
        "1.7976931348623157e308",
        "-1.7976931348623157e308",
        "2.2250738585072014e-308",
        "2.225073858507201e-308",
        "5e-324",
        "-5e-324",
        "1e-400",
        "-1e-400",
        "9007199254740992.0",
        "9007199254740993.0",
        "9007199254740995.0",
        "18446744073709551616",
        "123456789012345678901234567890",
        "1.2345678901234567890123456789",
        "72057594037927931e-1",
        "10000000000000000000000000000000000000000e-35",
        "0.00000000000000000000000000001",
    ];
    for text in exact_cases {
        let expected: f64 = text.parse().unwrap();
        let got: f64 = from_str(text).unwrap();
        assert_eq!(
            got.to_bits(),
            expected.to_bits(),
            "bit mismatch for {text}: got {got:?}, expected {expected:?}"
        );
        let round_tripped: f64 = from_str(&to_string(&got).unwrap()).unwrap();
        assert_eq!(round_tripped.to_bits(), got.to_bits());
    }

    let overflow_cases = [
        "1e400",
        "-1e400",
        "1.7976931348623159e308",
        "-1.7976931348623159e308",
        "1e9999999999",
        &format!("1{}", "0".repeat(400)),
    ];
    for text in overflow_cases {
        let err = from_str::<f64>(text).unwrap_err();
        assert!(err.is_syntax(), "expected syntax error for {text}");
        assert!(
            err.to_string().contains("number out of range"),
            "unexpected error for {text}: {err}"
        );
        let err_val = from_str::<Value>(text).unwrap_err();
        assert!(err_val.to_string().contains("number out of range"));
    }

    let mut value_reader = Reader::for_value(b"1e400");
    let err = value_reader.read_f64("f64").unwrap_err();
    assert!(err.to_string().contains("number out of range"));
}

#[test]
fn utf16_surrogates_validated_in_parsed_and_skipped_strings() {
    assert_eq!(from_str::<String>(r#""\uD83D\uDE00""#).unwrap(), "😀");
    let ok_skip: SkipTarget = from_str(r#"{"skip":"\uD83D\uDE00","keep":7}"#).unwrap();
    assert_eq!(ok_skip, SkipTarget { keep: 7 });
    assert!(RawValue::from_string(r#""\uD83D\uDE00""#.to_string()).is_ok());

    let bad_escapes = [
        r#""\uD800""#,
        r#""\uDBFF""#,
        r#""\uDC00""#,
        r#""\uDFFF""#,
        r#""\uD800abc""#,
        r#""\uD800\u0041""#,
        r#""\uD800\uD800""#,
        r#""\uD800\n""#,
    ];
    for bad in bad_escapes {
        assert!(
            from_str::<String>(bad).is_err(),
            "parsed string should reject {bad}"
        );
        let skipped = format!(r#"{{"ignored":{bad},"keep":1}}"#);
        assert!(
            from_str::<SkipTarget>(&skipped).is_err(),
            "skipped field should reject {bad}"
        );
        assert!(
            RawValue::from_string(bad.to_string()).is_err(),
            "RawValue should reject {bad}"
        );
    }
}

#[test]
fn recursion_depth_enforced_across_containers_raw_token_and_for_value() {
    let deep_arr = format!("{}{}", "[".repeat(200), "]".repeat(200));
    let err = from_str::<Value>(&deep_arr).unwrap_err();
    assert!(err.is_syntax());
    assert!(err.to_string().contains("recursion limit exceeded"));

    let mut raw_payload = format!("{}1{}", "[".repeat(120), "]".repeat(120));
    for _ in 0..4 {
        let escaped = to_string(&raw_payload).unwrap();
        raw_payload = format!(
            "{}{{\"$serde_json::private::RawValue\":{escaped}}}{}",
            "[".repeat(120),
            "]".repeat(120)
        );
    }
    let err = from_str::<Value>(&raw_payload).unwrap_err();
    assert!(err.is_syntax(), "expected syntax error, got {err:?}");
    assert!(
        err.to_string().contains("recursion limit exceeded"),
        "unexpected error: {err}"
    );

    let mut nested_raw = "1".to_string();
    for _ in 0..10 {
        let escaped = to_string(&nested_raw).unwrap();
        nested_raw = format!(r#"{{"$serde_json::private::RawValue":{escaped}}}"#);
    }
    let boundary_payload = format!("{}{nested_raw}{}", "[".repeat(120), "]".repeat(120));
    let err_boundary = from_str::<Value>(&boundary_payload).unwrap_err();
    assert!(err_boundary.is_syntax());
    assert!(err_boundary
        .to_string()
        .contains("recursion limit exceeded"));

    let single_raw: Value = from_str(r#"{"$serde_json::private::RawValue":"[1,2,3]"}"#).unwrap();
    assert_eq!(single_raw, json!([1, 2, 3]));

    let mut value_reader = Reader::for_value(deep_arr.as_bytes());
    let err = value_reader.read_value().unwrap_err();
    assert!(err.to_string().contains("recursion limit exceeded"));
}

#[test]
fn iterative_value_drop_handles_50000_deep_trees_on_small_stack() {
    thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut arr = Value::Null;
            for _ in 0..50_000 {
                arr = Value::Array(vec![arr]);
            }
            drop(arr);

            let mut obj = Value::Null;
            for _ in 0..50_000 {
                let mut map = Map::new();
                map.insert(String::from("k"), obj);
                obj = Value::Object(map);
            }
            drop(obj);

            let mut mixed = Value::Bool(true);
            for i in 0..50_000 {
                mixed = if i % 2 == 0 {
                    Value::Array(vec![mixed])
                } else {
                    let mut map = Map::new();
                    map.insert(String::from("n"), mixed);
                    Value::Object(map)
                };
            }
            drop(mixed);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn u128_and_i128_precision_and_diagnostics() {
    let u_max = u128::MAX;
    assert_eq!(
        from_str::<u128>(&to_string(&u_max).unwrap()).unwrap(),
        u_max
    );
    assert_eq!(from_str::<u128>("0").unwrap(), 0);
    assert_eq!(
        from_str::<i128>(&to_string(&i128::MIN).unwrap()).unwrap(),
        i128::MIN
    );
    assert_eq!(
        from_str::<i128>(&to_string(&i128::MAX).unwrap()).unwrap(),
        i128::MAX
    );

    assert!(from_str::<u128>("340282366920938463463374607431768211456")
        .unwrap_err()
        .to_string()
        .contains("number out of range"));
    assert!(from_str::<i128>("170141183460469231731687303715884105728")
        .unwrap_err()
        .to_string()
        .contains("number out of range"));
    assert!(from_str::<i128>("-170141183460469231731687303715884105729")
        .unwrap_err()
        .to_string()
        .contains("number out of range"));

    let err_vec_u = from_str::<Vec<u128>>("[1.5]").unwrap_err();
    assert_eq!(err_vec_u.classify(), Category::Data);
    assert!(err_vec_u
        .to_string()
        .contains("invalid type: floating point"));

    let err_vec_i = from_str::<Vec<i128>>("[1.5]").unwrap_err();
    assert_eq!(err_vec_i.classify(), Category::Data);
    assert!(err_vec_i
        .to_string()
        .contains("invalid type: floating point"));

    let err_exp_u = from_str::<u128>("1e2").unwrap_err();
    assert_eq!(err_exp_u.classify(), Category::Data);
    assert!(err_exp_u
        .to_string()
        .contains("invalid type: floating point"));

    let err_exp_i = from_str::<i128>("1e2").unwrap_err();
    assert_eq!(err_exp_i.classify(), Category::Data);
    assert!(err_exp_i
        .to_string()
        .contains("invalid type: floating point"));

    let err_str_u = from_str::<u128>(r#""abc""#).unwrap_err();
    assert_eq!(err_str_u.classify(), Category::Data);
    assert!(err_str_u.to_string().contains("invalid type: string"));

    let err_str_i = from_str::<i128>(r#""abc""#).unwrap_err();
    assert_eq!(err_str_i.classify(), Category::Data);
    assert!(err_str_i.to_string().contains("invalid type: string"));

    let err_neg_abc_u = from_str::<u128>("-abc").unwrap_err();
    assert_eq!(err_neg_abc_u.classify(), Category::Syntax);
    assert!(err_neg_abc_u.to_string().contains("invalid number"));

    let err_neg_abc_i = from_str::<i128>("-abc").unwrap_err();
    assert_eq!(err_neg_abc_i.classify(), Category::Syntax);
    assert!(err_neg_abc_i.to_string().contains("invalid number"));

    let err_neg_u = from_str::<u128>("-1").unwrap_err();
    assert_eq!(err_neg_u.classify(), Category::Data);
    assert!(err_neg_u.to_string().contains("invalid value"));

    let err_neg_zero_u = from_str::<u128>("-0").unwrap_err();
    assert_eq!(err_neg_zero_u.classify(), Category::Data);
    assert!(err_neg_zero_u
        .to_string()
        .contains("invalid type: floating point"));

    let err_neg_zero_i = from_str::<i128>("-0").unwrap_err();
    assert_eq!(err_neg_zero_i.classify(), Category::Data);
    assert!(err_neg_zero_i
        .to_string()
        .contains("invalid type: floating point"));

    let mut big_map = BTreeMap::new();
    big_map.insert(u128::MAX, 1i32);
    let encoded = to_string(&big_map).unwrap();
    assert_eq!(from_str::<BTreeMap<u128, i32>>(&encoded).unwrap(), big_map);
}

#[test]
fn char_map_keys_round_trip_and_validate() {
    let mut map = BTreeMap::new();
    map.insert('a', 1i32);
    map.insert('€', 2);
    map.insert('😀', 3);
    map.insert('\n', 4);
    map.insert('"', 5);

    let encoded = to_string(&map).unwrap();
    assert_eq!(from_str::<BTreeMap<char, i32>>(&encoded).unwrap(), map);

    let as_val = to_value(&map).unwrap();
    assert_eq!(from_value::<BTreeMap<char, i32>>(as_val).unwrap(), map);

    let hmap: HashMap<char, i32> = from_str(&encoded).unwrap();
    assert_eq!(hmap.len(), 5);
    assert_eq!(hmap.get(&'😀'), Some(&3));

    assert!(from_str::<BTreeMap<char, i32>>(r#"{"":1}"#).is_err());
    assert!(from_str::<BTreeMap<char, i32>>(r#"{"ab":1}"#).is_err());
    assert!(from_value::<BTreeMap<char, i32>>(json!({"": 1})).is_err());
    assert!(from_value::<BTreeMap<char, i32>>(json!({"ab": 1})).is_err());
}

#[test]
fn internal_enum_deny_unknown_fields_and_tag_collisions() {
    assert_eq!(
        from_str::<StrictInternal>(r#"{"kind":"dot"}"#).unwrap(),
        StrictInternal::Dot
    );
    assert_eq!(
        from_value::<StrictInternal>(json!({"kind": "dot"})).unwrap(),
        StrictInternal::Dot
    );

    let err_fast = from_str::<StrictInternal>(r#"{"kind":"dot","extra":1}"#).unwrap_err();
    assert!(err_fast.to_string().contains("unknown field `extra`"));

    let err_scan = from_str::<StrictInternal>(r#"{"extra":1,"kind":"dot"}"#).unwrap_err();
    assert!(err_scan.to_string().contains("unknown field `extra`"));

    let err_val = from_value::<StrictInternal>(json!({"kind": "dot", "extra": 1})).unwrap_err();
    assert!(err_val.to_string().contains("unknown field `extra`"));

    assert_eq!(
        from_str::<LaxInternal>(r#"{"kind":"dot","extra":1}"#).unwrap(),
        LaxInternal::Dot
    );
    assert_eq!(
        from_value::<LaxInternal>(json!({"kind": "dot", "extra": 1})).unwrap(),
        LaxInternal::Dot
    );

    let ok_wrap = StrictInternal::OkWrap(InnerOk { x: 42 });
    let s = to_string(&ok_wrap).unwrap();
    assert_eq!(from_str::<StrictInternal>(&s).unwrap(), ok_wrap);
    let v = to_value(&ok_wrap).unwrap();
    assert_eq!(from_value::<StrictInternal>(v).unwrap(), ok_wrap);

    let colliding = StrictInternal::Collide(InnerColliding {
        kind: String::from("other"),
        x: 7,
    });
    let err_str = to_string(&colliding).unwrap_err();
    let err_val = to_value(&colliding).unwrap_err();
    assert!(err_str.to_string().contains("duplicate field `kind`"));
    assert!(err_val.to_string().contains("duplicate field `kind`"));

    let opt_ok = StrictInternal::OptCollide(InnerOptColliding { kind: None, x: 9 });
    assert_eq!(
        from_str::<StrictInternal>(&to_string(&opt_ok).unwrap()).unwrap(),
        opt_ok
    );
    assert_eq!(
        from_value::<StrictInternal>(to_value(&opt_ok).unwrap()).unwrap(),
        opt_ok
    );

    let opt_bad = StrictInternal::OptCollide(InnerOptColliding {
        kind: Some(String::from("clash")),
        x: 9,
    });
    assert!(to_string(&opt_bad)
        .unwrap_err()
        .to_string()
        .contains("duplicate field `kind`"));
    assert!(to_value(&opt_bad)
        .unwrap_err()
        .to_string()
        .contains("duplicate field `kind`"));

    let struct_bad = StrictInternal::StructCollide {
        kind: String::from("clash"),
        x: 3,
    };
    assert!(to_string(&struct_bad)
        .unwrap_err()
        .to_string()
        .contains("duplicate field `kind`"));
    assert!(to_value(&struct_bad)
        .unwrap_err()
        .to_string()
        .contains("duplicate field `kind`"));

    let struct_opt_ok = StrictInternal::StructOptCollide { kind: None, x: 4 };
    assert_eq!(
        from_str::<StrictInternal>(&to_string(&struct_opt_ok).unwrap()).unwrap(),
        struct_opt_ok
    );
    assert_eq!(
        from_value::<StrictInternal>(to_value(&struct_opt_ok).unwrap()).unwrap(),
        struct_opt_ok
    );

    let struct_opt_bad = StrictInternal::StructOptCollide {
        kind: Some(String::from("clash")),
        x: 4,
    };
    assert!(to_string(&struct_opt_bad)
        .unwrap_err()
        .to_string()
        .contains("duplicate field `kind`"));
    assert!(to_value(&struct_opt_bad)
        .unwrap_err()
        .to_string()
        .contains("duplicate field `kind`"));

    let dup_unit = from_str::<StrictInternal>(r#"{"kind":"dot","kind":"dot"}"#).unwrap_err();
    assert!(dup_unit.to_string().contains("duplicate field `kind`"));
    assert!(
        dup_unit.line() >= 1 && dup_unit.column() > 0,
        "tagged_unit error must retain fixed position, got line={} col={}",
        dup_unit.line(),
        dup_unit.column()
    );
}

#[test]
fn internal_map_variant_and_has_key_reject_duplicate_tag() {
    let ok: LaxInternal = from_str(r#"{"kind":"map_wrap","a":1,"b":2}"#).unwrap();
    let mut expected = BTreeMap::new();
    expected.insert(String::from("a"), 1);
    expected.insert(String::from("b"), 2);
    assert_eq!(ok, LaxInternal::MapWrap(expected));

    let dup =
        from_str::<LaxInternal>(r#"{"kind":"map_wrap","a":1,"kind":"map_wrap"}"#).unwrap_err();
    assert!(dup.to_string().contains("duplicate field `kind`"));

    let mut reader = Reader::from_str(r#"{"kind":"map_wrap","a":1,"kind":"map_wrap"}"#);
    reader.tagged_newtype(super::read::Body::AtMap("kind"));
    let mut it = reader.begin_map(&"map").unwrap();
    assert!(reader.has_key(&mut it).unwrap());
    assert_eq!(reader.string_key().unwrap(), "a");
    reader.colon().unwrap();
    assert_eq!(reader.read_signed(i64::MIN, i64::MAX, "i64").unwrap(), 1);
    let dup_key = reader.has_key(&mut it).unwrap_err();
    assert!(dup_key.to_string().contains("duplicate field `kind`"));
}

#[test]
fn untagged_external_and_adjacent_enums_round_trip_via_str_and_value() {
    let untagged_cases = [
        UntaggedVal::Empty,
        UntaggedVal::StrictObj { x: 11 },
        UntaggedVal::Pair(3, String::from("hi")),
        UntaggedVal::Num(-42),
        UntaggedVal::Text(String::from("hello")),
    ];
    for case in untagged_cases {
        let text = to_string(&case).unwrap();
        assert_eq!(from_str::<UntaggedVal>(&text).unwrap(), case);
        let val = to_value(&case).unwrap();
        assert_eq!(from_value::<UntaggedVal>(val).unwrap(), case);
    }

    let err_extra = from_value::<UntaggedVal>(json!({"x": 1, "extra": 2})).unwrap_err();
    assert!(err_extra
        .to_string()
        .contains("data did not match any variant of untagged enum UntaggedVal"));
    let err_bool = from_value::<UntaggedVal>(json!(true)).unwrap_err();
    assert!(err_bool
        .to_string()
        .contains("data did not match any variant of untagged enum UntaggedVal"));

    let ext_cases = [
        ExternalEnum::Unit,
        ExternalEnum::Newtype(5),
        ExternalEnum::Tuple(1, true),
        ExternalEnum::Struct {
            name: String::from("fol"),
        },
    ];
    for case in ext_cases {
        let text = to_string(&case).unwrap();
        assert_eq!(from_str::<ExternalEnum>(&text).unwrap(), case);
        let val = to_value(&case).unwrap();
        assert_eq!(from_value::<ExternalEnum>(val).unwrap(), case);
    }

    let adj_cases = [
        AdjacentEnum::Unit,
        AdjacentEnum::Data(9),
        AdjacentEnum::Pair(2, String::from("two")),
        AdjacentEnum::Rec { flag: true },
    ];
    for case in adj_cases {
        let text = to_string(&case).unwrap();
        assert_eq!(from_str::<AdjacentEnum>(&text).unwrap(), case);
        let val = to_value(&case).unwrap();
        assert_eq!(from_value::<AdjacentEnum>(val).unwrap(), case);
    }
}
