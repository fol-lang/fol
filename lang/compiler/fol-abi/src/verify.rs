//! The pre-emission verifier.
//!
//! Walks a declaration's whole type graph and reports every non-projectable
//! type with the exact path to the offending nested field. It runs before
//! backend emission so the backend never has to rediscover ABI legality --
//! which is what M4's STOP forbids.
//!
//! The walk is over a caller-supplied description rather than a compiler type,
//! because `fol-abi` may not depend on `fol-typecheck` or `fol-lower`. The
//! compiler describes what it has; this crate decides whether it is legal.

use crate::compat::{AbiClassification, AbiRejection};

/// What the compiler tells the verifier about one type.
///
/// Deliberately structural: `fol-abi` cannot see `CheckedType`, so the caller
/// projects into this and the answer comes back with a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CandidateType {
    /// A sized integer that already passed width checks.
    Int {
        spelling: String,
        bits: Option<u16>,
    },
    Float {
        spelling: String,
    },
    Bool,
    Char {
        encoding: String,
    },
    /// A UTF-8 string the caller owns and lends for the duration of one call.
    ///
    /// Legal as a parameter and not as a result. Inbound, C hands over a
    /// pointer and a length, the wrapper validates them, and FOL copies into
    /// its own owning string -- so the caller's pointer is never retained.
    /// Outbound there is nothing to lend: handing C a pointer into FOL's own
    /// string raises who-frees-it, which is the owned-buffer contract in
    /// section 12.4 rather than a borrowed view.
    BorrowedString,
    /// Elements the caller owns and lends for the duration of one call.
    Slice {
        element: Box<CandidateType>,
        mutable: bool,
    },
    /// Text or elements that the callee allocates and gives to the caller.
    /// `None` is text.
    Owned {
        element: Option<Box<CandidateType>>,
    },
    /// A value that C lends by address for the duration of one call.
    Lent {
        target: Box<CandidateType>,
        mutable: bool,
    },
    /// A value that may be missing.
    Optional {
        value: Box<CandidateType>,
    },
    /// A fixed number of elements inside a record.
    Array {
        element: Box<CandidateType>,
        len: u64,
    },
    /// A named record with its fields in declaration order.
    Record {
        name: Option<String>,
        fields: Vec<(String, CandidateType)>,
    },
    /// A named entry with its variants in declaration order.
    Entry {
        name: Option<String>,
        /// `None` on a variant means a tag with no explicit discriminant.
        variants: Vec<(String, Option<i64>, Option<CandidateType>)>,
    },
    /// A raw address token with its four contracts.
    RawPointer {
        target: Box<CandidateType>,
        mutability: Option<bool>,
        nullability: Option<bool>,
        ownership: Option<bool>,
        escape: Option<bool>,
        /// Required when ownership transfers.
        destructor: Option<String>,
    },
    /// A managed pointer: unique, shared, or weak.
    ManagedPointer {
        spelling: String,
    },
    /// An internal container with no projection.
    Container {
        spelling: String,
    },
    /// A routine, protocol, or closure object.
    /// A routine value C supplies and FOL invokes during the call.
    ///
    /// Distinct from `RoutineObject`, which is a FOL closure with an
    /// environment: a callback is a bare function pointer plus the context
    /// C hands back to it, and it is valid only for the duration of one call.
    Callback {
        parameters: Vec<CandidateType>,
        result: Box<CandidateType>,
    },
    RoutineObject {
        spelling: String,
    },
    /// A channel, eventual, mutex, or task.
    ConcurrencyObject {
        spelling: String,
    },
    /// A generic declaration or an unsubstituted parameter.
    Generic {
        name: String,
    },
    /// A packed, bitfield, or flexible-array form.
    UnsupportedLayout {
        detail: String,
    },
    Void,
}

/// Verify one type, reporting every problem found anywhere in its graph.
///
/// Returns all classifications rather than the first: a record with three bad
/// fields should report three, so one build round fixes all of them.
/// Where a type sits in a signature.
///
/// Some shapes are legal in one position and not another. A borrowed view is
/// the case that forces the distinction: a caller can lend a buffer for the
/// duration of a call, but a callee cannot lend one back without answering who
/// frees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbiPosition {
    Parameter,
    Result,
    Error,
}

impl AbiPosition {
    /// Whether a value in this position outlives the call.
    ///
    /// A parameter does not: the caller owns it and the call borrows it. A
    /// result and an error do, because the caller reads them after the call
    /// returns.
    pub const fn outlives_call(self) -> bool {
        matches!(self, Self::Result | Self::Error)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Parameter => "parameter",
            Self::Result => "result",
            Self::Error => "error",
        }
    }
}

/// Verify a type in parameter position.
///
/// Kept as the plain name because most callers verify parameters, and because
/// this is the permissive position: anything legal here is legal to check
/// without knowing more.
pub fn verify_type(root: &str, candidate: &CandidateType) -> Vec<AbiClassification> {
    verify_type_at(root, candidate, AbiPosition::Parameter)
}

/// Verify a type in a known signature position.
pub fn verify_type_at(
    root: &str,
    candidate: &CandidateType,
    position: AbiPosition,
) -> Vec<AbiClassification> {
    let mut found = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    walk(&mut found, &mut seen, vec![root.to_string()], candidate);

    if position != AbiPosition::Parameter && contains_callback(candidate) {
        found.push(AbiClassification::new(
            vec![root.to_string()],
            AbiRejection::RoutineOrProtocolObject {
                spelling: format!("a callback in {} position", position.as_str()),
            },
        ));
    }
    if !matches!(candidate, CandidateType::Slice { .. }) && contains(candidate, &is_slice) {
        found.push(AbiClassification::new(
            vec![root.to_string()],
            AbiRejection::UnsupportedLayout {
                detail: "a borrowed list crosses only as a parameter of its own".to_string(),
            },
        ));
    }
    if !matches!(candidate, CandidateType::Lent { .. }) && contains(candidate, &is_lent) {
        found.push(AbiClassification::new(
            vec![root.to_string()],
            AbiRejection::UnsupportedLayout {
                detail: "a loan crosses only as a parameter of its own".to_string(),
            },
        ));
    }
    if matches!(candidate, CandidateType::Array { .. }) {
        found.push(AbiClassification::new(
            vec![root.to_string()],
            AbiRejection::UnsupportedLayout {
                detail: "an array crosses only as the field of a record, because C passes a \
                         bare one as an address without its length"
                    .to_string(),
            },
        ));
    }

    if position.outlives_call() && borrows(candidate) {
        found.push(AbiClassification::new(
            vec![root.to_string()],
            AbiRejection::BorrowedViewOutlivesCall {
                position: position.as_str().to_string(),
            },
        ));
    }
    found
}

/// Whether `test` holds for a type or anything inside it.
fn contains(candidate: &CandidateType, test: &dyn Fn(&CandidateType) -> bool) -> bool {
    if test(candidate) {
        return true;
    }
    match candidate {
        CandidateType::Record { fields, .. } => {
            fields.iter().any(|(_, field)| contains(field, test))
        }
        CandidateType::Entry { variants, .. } => variants
            .iter()
            .any(|(_, _, payload)| payload.as_ref().is_some_and(|one| contains(one, test))),
        CandidateType::RawPointer { target, .. } | CandidateType::Lent { target, .. } => {
            contains(target, test)
        }
        CandidateType::Optional { value } => contains(value, test),
        CandidateType::Array { element, .. } | CandidateType::Slice { element, .. } => {
            contains(element, test)
        }
        CandidateType::Owned {
            element: Some(element),
        } => contains(element, test),
        _ => false,
    }
}

fn is_slice(candidate: &CandidateType) -> bool {
    matches!(candidate, CandidateType::Slice { .. })
}

fn is_lent(candidate: &CandidateType) -> bool {
    matches!(candidate, CandidateType::Lent { .. })
}

/// Whether a type contains a callback anywhere in its graph.
fn contains_callback(candidate: &CandidateType) -> bool {
    contains(candidate, &|one| {
        matches!(one, CandidateType::Callback { .. })
    })
}

/// Whether a type lends memory it does not own.
fn borrows(candidate: &CandidateType) -> bool {
    contains(candidate, &|one| {
        is_slice(one) || is_lent(one) || matches!(one, CandidateType::BorrowedString)
    })
}

/// Whether a value is its bytes and nothing else, so that many of them can lie
/// in one block of memory that both sides read.
fn is_plain(candidate: &CandidateType) -> bool {
    match candidate {
        CandidateType::Int { .. }
        | CandidateType::Float { .. }
        | CandidateType::Bool
        | CandidateType::Char { .. } => true,
        CandidateType::Record { fields, .. } => fields.iter().all(|(_, field)| is_plain(field)),
        CandidateType::Array { element, .. } => is_plain(element),
        _ => false,
    }
}

fn check_c_member_name(name: &str, role: &str) -> Option<AbiRejection> {
    if crate::compat::is_c_keyword(name) {
        return Some(AbiRejection::InvalidExternalSymbol {
            symbol: name.to_string(),
            reason: format!(
                "it is a C keyword, so the generated header could not declare the {role}"
            ),
        });
    }
    crate::compat::classify_external_symbol(name)
}

fn walk(
    found: &mut Vec<AbiClassification>,
    // Names currently being walked, for by-value recursion detection.
    active: &mut Vec<String>,
    path: Vec<String>,
    candidate: &CandidateType,
) {
    let reject = |found: &mut Vec<AbiClassification>, rejection| {
        found.push(AbiClassification::new(path.clone(), rejection));
    };

    match candidate {
        CandidateType::Int { spelling, bits } => match bits {
            None => reject(
                found,
                AbiRejection::ArchitectureSizedNumeric {
                    spelling: spelling.clone(),
                },
            ),
            Some(8 | 16 | 32 | 64) => {}
            Some(128) => reject(
                found,
                AbiRejection::OversizedInteger {
                    spelling: spelling.clone(),
                },
            ),
            Some(other) => reject(
                found,
                AbiRejection::UnsupportedLayout {
                    detail: format!(
                        "integer '{spelling}' has unsupported ABI width of {other} bits; only 8, 16, 32, and 64 are supported"
                    ),
                },
            ),
        },
        CandidateType::Float { .. } | CandidateType::Bool | CandidateType::Void => {}
        CandidateType::Char { encoding } => {
            if encoding != "utf32" {
                reject(
                    found,
                    AbiRejection::UnsupportedCharacterEncoding {
                        encoding: encoding.clone(),
                    },
                );
            }
        }
        CandidateType::Generic { name } => {
            reject(found, AbiRejection::Generic { name: name.clone() })
        }
        // Structurally always fine: a pointer and a length, both validated by
        // the wrapper. Whether it is *legal here* is a position question, and
        // `verify_type_at` answers that one.
        CandidateType::BorrowedString => {}
        CandidateType::Owned { element: None } => {}
        CandidateType::Slice { element, .. }
        | CandidateType::Owned {
            element: Some(element),
        }
        | CandidateType::Array { element, .. } => {
            let is_list = !matches!(candidate, CandidateType::Array { .. });
            if is_list && !is_plain(element) {
                reject(
                    found,
                    AbiRejection::UnsupportedLayout {
                        detail: "a list crosses only when its elements are numbers, flags, \
                                 characters, or records of those"
                            .to_string(),
                    },
                );
            }
            if matches!(candidate, CandidateType::Array { len: 0, .. }) {
                let detail = "C has no array of length 0".to_string();
                reject(found, AbiRejection::UnsupportedLayout { detail });
            }
            let mut nested = path.clone();
            nested.push("<element>".to_string());
            walk(found, active, nested, element);
        }
        CandidateType::Lent { target, mutable } => {
            if *mutable && !is_plain(target) {
                reject(
                    found,
                    AbiRejection::UnsupportedLayout {
                        detail: "what a routine changes in C's memory holds only numbers, \
                                 flags, characters, or records of those"
                            .to_string(),
                    },
                );
            }
            let mut nested = path.clone();
            nested.push("*".to_string());
            walk(found, active, nested, target);
        }
        CandidateType::Optional { value } => {
            if matches!(value.as_ref(), CandidateType::Optional { .. }) {
                let detail = "an optional value inside another has no C form".to_string();
                reject(found, AbiRejection::UnsupportedLayout { detail });
            }
            let mut nested = path.clone();
            nested.push("<value>".to_string());
            walk(found, active, nested, value);
        }
        CandidateType::Container { spelling } => reject(
            found,
            AbiRejection::InternalContainer {
                spelling: spelling.clone(),
            },
        ),
        CandidateType::ManagedPointer { spelling } => reject(
            found,
            AbiRejection::UnwrappedPointer {
                spelling: spelling.clone(),
            },
        ),
        CandidateType::Callback { parameters, result } => {
            for (index, parameter) in parameters.iter().enumerate() {
                if is_slice(parameter) || is_lent(parameter) {
                    let detail = "a callback cannot borrow a value from the routine".to_string();
                    reject(found, AbiRejection::UnsupportedLayout { detail });
                }
                let mut nested = path.clone();
                nested.push(format!("<callback arg{index}>"));
                walk(found, active, nested, parameter);
            }
            if !matches!(result.as_ref(), CandidateType::Void) {
                let mut nested = path.clone();
                nested.push("<callback result>".to_string());
                if contains_callback(result) {
                    found.push(AbiClassification::new(
                        nested.clone(),
                        AbiRejection::RoutineOrProtocolObject {
                            spelling: "a callback in result position".to_string(),
                        },
                    ));
                }
                if borrows(result) {
                    found.push(AbiClassification::new(
                        nested.clone(),
                        AbiRejection::BorrowedViewOutlivesCall {
                            position: "result".to_string(),
                        },
                    ));
                }
                walk(found, active, nested, result);
            }
        }
        CandidateType::RoutineObject { spelling } => reject(
            found,
            AbiRejection::RoutineOrProtocolObject {
                spelling: spelling.clone(),
            },
        ),
        CandidateType::ConcurrencyObject { spelling } => reject(
            found,
            AbiRejection::ConcurrencyObject {
                spelling: spelling.clone(),
            },
        ),
        CandidateType::UnsupportedLayout { detail } => reject(
            found,
            AbiRejection::UnsupportedLayout {
                detail: detail.clone(),
            },
        ),
        CandidateType::RawPointer {
            target,
            mutability,
            nullability,
            ownership,
            escape,
            destructor,
        } => {
            for (value, name) in [
                (mutability, "mutability"),
                (nullability, "nullability"),
                (ownership, "ownership"),
                (escape, "escape"),
            ] {
                if value.is_none() {
                    reject(
                        found,
                        AbiRejection::IncompletePointerContract {
                            missing: name.to_string(),
                        },
                    );
                }
            }
            // Ownership transfer without a destructor names no one to release
            // the resource, which is a leak the signature cannot express.
            if ownership == &Some(true) && destructor.is_none() {
                reject(
                    found,
                    AbiRejection::IncompletePointerContract {
                        missing: "paired destroy routine".to_string(),
                    },
                );
            }
            let mut nested = path.clone();
            nested.push("*".to_string());
            walk(found, active, nested, target);
        }
        CandidateType::Record { name, fields } => {
            let Some(name) = name else {
                reject(found, AbiRejection::AnonymousAggregate);
                return;
            };
            if let Some(rejection) = check_c_member_name(name, "record") {
                reject(found, rejection);
            }
            if active.contains(name) {
                reject(found, AbiRejection::RecursiveByValue { name: name.clone() });
                return;
            }
            active.push(name.clone());
            let mut seen_fields = std::collections::BTreeSet::new();
            for (field_name, field) in fields {
                let mut nested = path.clone();
                nested.push(field_name.clone());
                if let Some(rejection) = check_c_member_name(field_name, "field") {
                    found.push(AbiClassification::new(nested.clone(), rejection));
                }
                if !seen_fields.insert(field_name.as_str()) {
                    found.push(AbiClassification::new(
                        nested.clone(),
                        AbiRejection::InvalidExternalSymbol {
                            symbol: field_name.clone(),
                            reason: format!("duplicate field '{field_name}' in record '{name}'"),
                        },
                    ));
                }
                walk(found, active, nested, field);
            }
            active.pop();
        }
        CandidateType::Entry { name, variants } => {
            let Some(name) = name else {
                reject(found, AbiRejection::AnonymousAggregate);
                return;
            };
            if let Some(rejection) = check_c_member_name(name, "entry") {
                reject(found, rejection);
            }
            if variants.iter().any(|(_, tag, _)| tag.is_none()) {
                reject(
                    found,
                    AbiRejection::UnstableEntryTag {
                        entry: name.clone(),
                    },
                );
            }
            if active.contains(name) {
                reject(found, AbiRejection::RecursiveByValue { name: name.clone() });
                return;
            }
            active.push(name.clone());
            let mut seen_variants = std::collections::BTreeSet::new();
            let mut seen_tags = std::collections::BTreeSet::new();
            for (variant_name, tag, payload) in variants {
                let mut nested = path.clone();
                nested.push(variant_name.clone());
                if let Some(rejection) = check_c_member_name(variant_name, "variant") {
                    found.push(AbiClassification::new(nested.clone(), rejection));
                }
                if !seen_variants.insert(variant_name.as_str()) {
                    found.push(AbiClassification::new(
                        nested.clone(),
                        AbiRejection::InvalidExternalSymbol {
                            symbol: variant_name.clone(),
                            reason: format!("duplicate variant '{variant_name}' in entry '{name}'"),
                        },
                    ));
                }
                if let Some(discriminant) = tag {
                    if !seen_tags.insert(*discriminant) {
                        found.push(AbiClassification::new(
                            nested.clone(),
                            AbiRejection::UnsupportedLayout {
                                detail: format!(
                                    "duplicate discriminant {discriminant} in entry '{name}'"
                                ),
                            },
                        ));
                    }
                }
                if let Some(payload) = payload {
                    walk(found, active, nested, payload);
                }
            }
            active.pop();
        }
    }
}

/// Verify a whole export set: every type, every symbol, and uniqueness.
pub fn verify_export_set(exports: &[(String, String, CandidateType)]) -> Vec<AbiClassification> {
    let mut found = Vec::new();
    for (fol_path, symbol, candidate) in exports {
        if let Some(rejection) = crate::compat::classify_external_symbol(symbol) {
            found.push(AbiClassification::new(vec![fol_path.clone()], rejection));
        }
        found.extend(verify_type(fol_path, candidate));
    }
    let symbols: Vec<String> = exports
        .iter()
        .map(|(_, symbol, _)| symbol.clone())
        .collect();
    found.extend(crate::compat::classify_duplicate_symbols(&symbols));
    found
}

#[cfg(test)]
mod code_tests {
    use crate::compat::AbiRejection;

    /// Every rejection reports under a registered code, and each of the three
    /// codes has at least one producer.
    #[test]
    fn every_rejection_maps_to_a_registered_code() {
        let cases = [
            (
                AbiRejection::InternalContainer {
                    spelling: String::new(),
                },
                "A1001",
            ),
            (
                AbiRejection::Generic {
                    name: String::new(),
                },
                "A1001",
            ),
            (AbiRejection::AnonymousAggregate, "A1001"),
            (
                AbiRejection::InvalidExternalSymbol {
                    symbol: String::new(),
                    reason: String::new(),
                },
                "A1002",
            ),
            (
                AbiRejection::IncompletePointerContract {
                    missing: String::new(),
                },
                "A1003",
            ),
        ];
        for (rejection, expected) in cases {
            assert_eq!(rejection.diagnostic_code(), expected);
        }
    }

    #[test]
    fn rejects_nested_callbacks_keywords_duplicates_and_invalid_int_widths() {
        use super::{verify_type, verify_type_at, AbiPosition, CandidateType};

        let i32_ty = CandidateType::Int {
            spelling: "i32".to_string(),
            bits: Some(32),
        };
        let nested_cb = CandidateType::Record {
            name: Some("Carrier".to_string()),
            fields: vec![(
                "cb".to_string(),
                CandidateType::Callback {
                    parameters: vec![i32_ty.clone()],
                    result: Box::new(CandidateType::Void),
                },
            )],
        };
        assert!(!verify_type_at("ret", &nested_cb, AbiPosition::Result).is_empty());

        let kw_record = CandidateType::Record {
            name: Some("struct".to_string()),
            fields: vec![("x".to_string(), i32_ty.clone())],
        };
        assert!(!verify_type("r", &kw_record).is_empty());

        let dup_fields = CandidateType::Record {
            name: Some("Dup".to_string()),
            fields: vec![
                ("x".to_string(), i32_ty.clone()),
                ("x".to_string(), i32_ty.clone()),
            ],
        };
        assert!(!verify_type("r", &dup_fields).is_empty());

        let dup_entry = CandidateType::Entry {
            name: Some("Status".to_string()),
            variants: vec![
                ("Ok".to_string(), Some(1), None),
                ("Err".to_string(), Some(1), None),
            ],
        };
        assert!(!verify_type("e", &dup_entry).is_empty());

        let kw_variant = CandidateType::Entry {
            name: Some("switch".to_string()),
            variants: vec![
                ("default".to_string(), Some(0), None),
                ("default".to_string(), Some(1), None),
            ],
        };
        assert!(verify_type("e", &kw_variant).len() >= 3);

        for bad_bits in [0u16, 24u16] {
            let bad_int = CandidateType::Int {
                spelling: format!("i{bad_bits}"),
                bits: Some(bad_bits),
            };
            assert!(!verify_type("n", &bad_int).is_empty());
        }

        let c_kw_field = CandidateType::Record {
            name: Some("Pair".to_string()),
            fields: vec![("long".to_string(), i32_ty)],
        };
        let kw_errors = verify_type("p", &c_kw_field);
        assert!(
            kw_errors.iter().any(|item| matches!(
                &item.rejection,
                AbiRejection::InvalidExternalSymbol { symbol, reason }
                    if symbol == "long" && reason.contains("C keyword")
            )),
            "C keyword field 'long' should report C keyword reason: {kw_errors:?}"
        );
    }
}
