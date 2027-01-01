//! Projecting lowered FOL into the canonical ABI model.
//!
//! This is where a routine the build program named in its export allowlist
//! becomes a `ForeignRoutine` with real types. Anything that cannot be
//! projected is reported here, with the path to the offending piece, so the
//! backend never has to decide whether a shape is legal.

mod constants;
mod expand;
mod surface;

pub use expand::{expand_exports, AbiProblem, ExportSet};
pub use surface::{find_exported_routine, project_surface};

use crate::ids::LoweredTypeId;
use crate::types::{LoweredBuiltinType, LoweredType, LoweredTypeTable};
use fol_abi::{
    AbiClassification, AbiDirection, AbiEffects, AbiErrorContract, AbiFacing, AbiParameter,
    AbiRejection, AbiRelease, AbiResultPlace, AbiScalar, AbiSourceOrigin, AbiType, AbiTypeId,
    AbiTypeTable, BufferMode, CandidateType, ExportRequest, ExportSelection, ExportStyle,
    ForeignInterfaceTemplate, ForeignRoutine, HandleRole,
};

/// What the projection produced, or why it could not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiProjection {
    pub template: ForeignInterfaceTemplate,
    pub rejections: Vec<AbiClassification>,
}

impl AbiProjection {
    pub fn is_clean(&self) -> bool {
        self.rejections.is_empty()
    }
}

/// One named aggregate declaration, in source order.
///
/// The ordered member list is the *declaration's*, not the interned type's:
/// `LoweredType::Record` and `LoweredType::Entry` hold `BTreeMap`s because that
/// is their structural identity, and two records whose fields differ only in
/// order are the same interned type but different C structs. So order can only
/// come from the declaration, which `fol-lower/src/decls/type_decls.rs` already
/// builds in source order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbiAggregateDecl {
    Record {
        name: String,
        fields: Vec<(String, LoweredTypeId)>,
    },
    Entry {
        name: String,
        /// Each variant's tag and optional payload. `None` is a positional
        /// tag -- one nobody wrote down, which inserting a variant would
        /// renumber, and which the verifier therefore refuses to promise.
        variants: Vec<(String, Option<i64>, Option<LoweredTypeId>)>,
    },
}

impl AbiAggregateDecl {
    pub fn name(&self) -> &str {
        match self {
            Self::Record { name, .. } | Self::Entry { name, .. } => name,
        }
    }
}

/// Named aggregate declarations, keyed by the type they declare.
pub type AbiRecordMap = std::collections::BTreeMap<LoweredTypeId, AbiAggregateDecl>;

/// The type behind a loan, or the type itself.
fn peel_loan(table: &LoweredTypeTable, id: LoweredTypeId) -> LoweredTypeId {
    match table.get(id) {
        Some(LoweredType::Borrowed { inner, .. }) | Some(LoweredType::Owned { inner }) => {
            peel_loan(table, *inner)
        }
        _ => id,
    }
}

/// The type of the value that an optional may hold, or the type itself.
fn peel_optional(table: &LoweredTypeTable, id: LoweredTypeId) -> LoweredTypeId {
    match table.get(id) {
        Some(LoweredType::Optional { inner }) => *inner,
        _ => id,
    }
}

/// A FOL type that C holds as an opaque handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiHandleDomain {
    pub domain: String,
    pub type_id: LoweredTypeId,
    /// The symbol that releases a handle.
    pub destroy: String,
}

/// What a value of a handle domain does in one position of a signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiHandlePosition {
    pub domain: String,
    pub role: HandleRole,
}

/// The handles in one exported routine's signature.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AbiHandlePositions {
    pub result: Option<String>,
    /// One entry for each parameter.
    pub parameters: Vec<Option<AbiHandlePosition>>,
}

impl AbiHandlePositions {
    fn touches(&self, domain: &str, role: HandleRole) -> bool {
        if role == HandleRole::Produces {
            return self.result.as_deref() == Some(domain);
        }
        let mut positions = self.parameters.iter().flatten();
        positions.any(|position| position.domain == domain && position.role == role)
    }

    /// The one handle that names the routine's purpose: what it makes, else
    /// what it releases, else what it borrows.
    fn main_use(&self) -> Option<fol_abi::HandleUse> {
        let of_role = |role| {
            let mut positions = self.parameters.iter().flatten();
            positions.find(move |position| position.role == role)
        };
        let (domain, role) = match &self.result {
            Some(domain) => (domain, HandleRole::Produces),
            None => of_role(HandleRole::Consumes)
                .map(|position| (&position.domain, HandleRole::Consumes))
                .or_else(|| {
                    of_role(HandleRole::Borrows)
                        .map(|position| (&position.domain, HandleRole::Borrows))
                })?,
        };
        Some(fol_abi::HandleUse {
            domain: domain.clone(),
            role,
        })
    }
}

/// Finds the handles of a signature by their FOL types: a result is made, a
/// loan is borrowed, and an owned value is released.
fn handle_positions(
    table: &LoweredTypeTable,
    request: &ExportRequest,
    params: &[(String, LoweredTypeId)],
    result: Option<LoweredTypeId>,
    domains: &std::collections::BTreeMap<String, LoweredTypeId>,
) -> Result<AbiHandlePositions, AbiClassification> {
    let reject = |reason: String| {
        AbiClassification::new(
            vec![request.routine.clone()],
            AbiRejection::InvalidExternalSymbol {
                symbol: request.symbol.clone(),
                reason,
            },
        )
    };
    let domain_of = |type_id: LoweredTypeId| {
        let mut found = domains.iter().filter(|(_, held)| **held == type_id);
        found.next().map(|(domain, _)| domain.clone())
    };
    let positions = AbiHandlePositions {
        result: result.and_then(|id| domain_of(peel_optional(table, id))),
        parameters: params
            .iter()
            .map(|(_, type_id)| {
                let lent = matches!(table.get(*type_id), Some(LoweredType::Borrowed { .. }));
                Some(AbiHandlePosition {
                    domain: domain_of(peel_loan(table, *type_id))?,
                    role: match lent {
                        true => HandleRole::Borrows,
                        false => HandleRole::Consumes,
                    },
                })
            })
            .collect(),
    };

    for (name, type_id) in params {
        let value = peel_optional(table, *type_id);
        if let Some(domain) = domain_of(value).filter(|_| value != *type_id) {
            return Err(reject(format!(
                "takes an optional handle '{domain}' as '{name}'; only a result may be one"
            )));
        }
    }

    let mut released = std::collections::BTreeSet::new();
    for position in positions.parameters.iter().flatten() {
        if position.role == HandleRole::Consumes && !released.insert(&position.domain) {
            return Err(reject(format!(
                "takes two owned values of handle domain '{}'; a call releases at most one of \
                 each domain",
                position.domain
            )));
        }
    }

    let Some(declared) = &request.handle else {
        return Ok(positions);
    };
    let domain = &declared.domain;
    if positions.touches(domain, declared.role) {
        return Ok(positions);
    }
    Err(reject(match declared.role {
        HandleRole::Produces => {
            format!("produces handle domain '{domain}' but does not return its type")
        }
        _ if !domains.contains_key(domain) => {
            format!("names handle domain '{domain}', which no exported routine produces")
        }
        HandleRole::Borrows if positions.touches(domain, HandleRole::Consumes) => {
            format!("borrower of '{domain}' must receive a loan of that type")
        }
        HandleRole::Consumes if positions.touches(domain, HandleRole::Borrows) => {
            format!("consumer of '{domain}' must receive an owned value")
        }
        _ => format!("has no parameter of handle domain '{domain}'"),
    }))
}

/// Every rule a handle domain owes, checked across the whole allowlist.
///
/// A resource C can only hold as an address needs a routine that makes it and
/// a routine that releases it, and C itself can state neither.
fn verify_handle_pairing(
    requests: &[(&ExportRequest, AbiHandlePositions)],
    declared: &[AbiHandleDomain],
) -> Vec<AbiClassification> {
    let mut rejections = Vec::new();
    let mut destroys: std::collections::BTreeMap<&str, (String, &str)> = declared
        .iter()
        .map(|handle| {
            (
                handle.domain.as_str(),
                (handle.domain.clone(), handle.destroy.as_str()),
            )
        })
        .collect();
    let mut producers = std::collections::BTreeSet::new();

    for (request, _) in requests {
        let Some(handle) = &request.handle else {
            continue;
        };
        if handle.role != HandleRole::Produces {
            continue;
        }
        let domain = handle.domain.as_str();
        if !producers.insert(domain) {
            rejections.push(AbiClassification::new(
                vec![request.routine.clone()],
                AbiRejection::InvalidExternalSymbol {
                    symbol: request.symbol.clone(),
                    reason: format!(
                        "handle domain '{domain}' already has a producing routine; a domain has \
                         exactly one"
                    ),
                },
            ));
        }
        if let Some(destroy) = handle.destroy.as_deref() {
            destroys.insert(domain, (request.routine.clone(), destroy));
        } else if !destroys.contains_key(domain) {
            rejections.push(AbiClassification::new(
                vec![request.routine.clone()],
                AbiRejection::IncompletePointerContract {
                    missing: format!(
                        "a destroy symbol for handle domain '{domain}': a consumer that receives \
                         one has no way to release it otherwise"
                    ),
                },
            ));
        }
    }

    for (domain, (owner, destroy)) in &destroys {
        let mut releasing = requests
            .iter()
            .filter(|(_, positions)| positions.touches(domain, HandleRole::Consumes));
        if !releasing.any(|(request, _)| request.symbol == *destroy) {
            rejections.push(AbiClassification::new(
                vec![owner.clone()],
                AbiRejection::InvalidExternalSymbol {
                    symbol: destroy.to_string(),
                    reason: format!(
                        "is named as the destroy for handle domain '{domain}' but is not an \
                         exported routine consuming that domain"
                    ),
                },
            ));
        }
        let made = requests
            .iter()
            .any(|(_, positions)| positions.touches(domain, HandleRole::Produces));
        if !made {
            rejections.push(AbiClassification::new(
                vec![owner.clone()],
                AbiRejection::InvalidExternalSymbol {
                    symbol: destroy.to_string(),
                    reason: format!("no exported routine produces handle domain '{domain}'"),
                },
            ));
        }
    }
    rejections
}

/// Describe a lowered type for the classifier.
///
/// The classifier lives in `fol-abi`, which cannot see `LoweredType`, so the
/// shape is translated here and the legality decision stays there.
pub fn describe(
    table: &LoweredTypeTable,
    records: &AbiRecordMap,
    id: LoweredTypeId,
) -> CandidateType {
    match table.get(id) {
        Some(LoweredType::Builtin(builtin)) => match builtin {
            LoweredBuiltinType::Int(width) => CandidateType::Int {
                spelling: width.as_str().to_string(),
                bits: width.bits(),
            },
            LoweredBuiltinType::Float(width) => CandidateType::Float {
                spelling: width.as_str().to_string(),
            },
            LoweredBuiltinType::Bool => CandidateType::Bool,
            LoweredBuiltinType::Char(encoding) => CandidateType::Char {
                encoding: encoding.as_str().to_string(),
            },
            // A `str` crosses as a borrowed view: a pointer and a length the
            // caller owns. Whether that is legal depends on the position, and
            // the verifier decides -- inbound it is, outbound it is not.
            LoweredBuiltinType::Str => CandidateType::BorrowedString,
            LoweredBuiltinType::Never => CandidateType::Void,
        },
        // A loan of text, a list or a record is what C lends for the call.
        Some(LoweredType::Borrowed { inner, mutable }) => match table.get(*inner) {
            Some(LoweredType::Builtin(LoweredBuiltinType::Str)) if !mutable => {
                CandidateType::BorrowedString
            }
            Some(LoweredType::Vector { element_type }) => CandidateType::Slice {
                element: Box::new(describe(table, records, *element_type)),
                mutable: *mutable,
            },
            Some(
                LoweredType::Record { .. }
                | LoweredType::Entry { .. }
                | LoweredType::Builtin(
                    LoweredBuiltinType::Int(_)
                    | LoweredBuiltinType::Float(_)
                    | LoweredBuiltinType::Bool
                    | LoweredBuiltinType::Char(_),
                ),
            ) => CandidateType::Lent {
                target: Box::new(describe(table, records, *inner)),
                mutable: *mutable,
            },
            _ => CandidateType::Container {
                spelling: table.render_type(id),
            },
        },
        Some(LoweredType::Optional { inner }) => CandidateType::Optional {
            value: Box::new(describe(table, records, *inner)),
        },
        Some(LoweredType::Vector { element_type }) => CandidateType::Slice {
            element: Box::new(describe(table, records, *element_type)),
            mutable: false,
        },
        Some(LoweredType::Array {
            element_type,
            size: Some(size),
        }) => CandidateType::Array {
            element: Box::new(describe(table, records, *element_type)),
            len: *size as u64,
        },
        Some(LoweredType::Pointer {
            raw: true,
            target,
            mutable,
            ..
        }) => {
            CandidateType::RawPointer {
                target: Box::new(describe_target(table, records, *target)),
                mutability: Some(*mutable),
                // A bare `ptr[raw, T]` is non-null; `opt` wrapping is the
                // nullable form, and an `opt` never reaches here because the
                // optional wrapper is described as a container.
                nullability: Some(false),
                // Ownership and escape are declaration facts an M6 annotation
                // supplies. Until then a raw pointer in an export is refused
                // with the missing contract named, rather than defaulted.
                ownership: None,
                escape: None,
                destructor: None,
            }
        }
        Some(LoweredType::Pointer { .. }) => CandidateType::ManagedPointer {
            spelling: table.render_type(id),
        },
        // A declared aggregate projects with its source order, which is what
        // decides every offset in the generated struct and every tag value in
        // the generated union.
        Some(LoweredType::Record { .. }) | Some(LoweredType::Entry { .. }) => {
            match records.get(&id) {
                Some(AbiAggregateDecl::Record { name, fields }) => CandidateType::Record {
                    name: Some(name.clone()),
                    fields: fields
                        .iter()
                        .map(|(field, field_type)| {
                            (field.clone(), describe(table, records, *field_type))
                        })
                        .collect(),
                },
                Some(AbiAggregateDecl::Entry { name, variants }) => CandidateType::Entry {
                    name: Some(name.clone()),
                    variants: variants
                        .iter()
                        .map(|(variant, tag, payload)| {
                            (
                                variant.clone(),
                                // `None` is a tag nobody wrote down. The
                                // verifier turns it into `UnstableEntryTag`, so
                                // the entry is refused with the reason rather
                                // than shipped with a number that would move
                                // the next time a variant is inserted.
                                *tag,
                                payload.map(|id| describe(table, records, id)),
                            )
                        })
                        .collect(),
                },
                // A structural aggregate has no declared name to give the C type.
                None => CandidateType::Record {
                    name: None,
                    fields: Vec::new(),
                },
            }
        }
        Some(LoweredType::Named { name, .. }) => CandidateType::Record {
            name: Some(name.clone()),
            fields: Vec::new(),
        },
        // A routine *value* in an exported signature is what C supplies as a
        // function pointer. Whether that is legal depends on the position, and
        // the verifier decides; a routine that reports has no C shape at all,
        // because a callback has one result channel and no way to use another.
        Some(LoweredType::Routine(signature)) if signature.error_type.is_none() => {
            CandidateType::Callback {
                parameters: signature
                    .params
                    .iter()
                    .map(|param| describe(table, records, *param))
                    .collect(),
                result: Box::new(match signature.return_type {
                    Some(return_type) => describe(table, records, return_type),
                    None => CandidateType::Void,
                }),
            }
        }
        Some(LoweredType::Routine(_)) => CandidateType::RoutineObject {
            spelling: table.render_type(id),
        },
        Some(_) => CandidateType::Container {
            spelling: table.render_type(id),
        },
        None => CandidateType::Container {
            spelling: "<unknown>".to_string(),
        },
    }
}

/// Describe a type that the callee hands to C: text and lists are then values
/// that C owns and releases.
fn describe_result(
    table: &LoweredTypeTable,
    records: &AbiRecordMap,
    id: LoweredTypeId,
) -> CandidateType {
    match table.get(id) {
        Some(LoweredType::Builtin(LoweredBuiltinType::Str)) => {
            CandidateType::Owned { element: None }
        }
        Some(LoweredType::Optional { inner }) => CandidateType::Optional {
            value: Box::new(describe_result(table, records, *inner)),
        },
        Some(LoweredType::Vector { element_type }) => CandidateType::Owned {
            element: Some(Box::new(describe(table, records, *element_type))),
        },
        _ => describe(table, records, id),
    }
}

/// Intern a type that the callee hands to C.
fn intern_result(
    abi: &mut AbiTypeTable,
    table: &LoweredTypeTable,
    records: &AbiRecordMap,
    id: LoweredTypeId,
) -> Option<AbiTypeId> {
    let owned = match table.get(id)? {
        LoweredType::Builtin(LoweredBuiltinType::Str) => AbiType::OwnedString,
        LoweredType::Vector { element_type } => AbiType::OwnedSlice {
            element: intern(abi, table, records, *element_type)?,
        },
        LoweredType::Optional { inner } => AbiType::Optional {
            value: intern_result(abi, table, records, *inner)?,
        },
        _ => return intern(abi, table, records, id),
    };
    Some(abi.intern(owned))
}

/// Describe what a raw pointer points at. An instance of a generic type is
/// described by its name alone, as it can point at itself.
fn describe_target(
    table: &LoweredTypeTable,
    records: &AbiRecordMap,
    id: LoweredTypeId,
) -> CandidateType {
    match (table.record_instance_args(id), table.declared_name(id)) {
        (Some(_), Some(name)) => CandidateType::Record {
            name: Some(name.to_string()),
            fields: Vec::new(),
        },
        _ => describe(table, records, id),
    }
}

/// Intern a lowered type into the ABI table, assuming it already verified.
fn intern(
    abi: &mut AbiTypeTable,
    table: &LoweredTypeTable,
    records: &AbiRecordMap,
    id: LoweredTypeId,
) -> Option<AbiTypeId> {
    // An aggregate interns its members first, in declaration order, so the ABI
    // table's list is the one the C type is generated from.
    if matches!(
        table.get(id),
        Some(LoweredType::Record { .. }) | Some(LoweredType::Entry { .. })
    ) {
        return match records.get(&id)? {
            AbiAggregateDecl::Record { name, fields } => {
                let mut interned = Vec::with_capacity(fields.len());
                for (field, field_type) in fields {
                    interned.push(fol_abi::AbiField {
                        name: field.clone(),
                        type_id: intern(abi, table, records, *field_type)?,
                    });
                }
                Some(abi.intern(AbiType::Record {
                    name: name.clone(),
                    fields: interned,
                    align: None,
                }))
            }
            AbiAggregateDecl::Entry { name, variants } => {
                let mut interned = Vec::with_capacity(variants.len());
                for (index, (variant, tag, payload)) in variants.iter().enumerate() {
                    interned.push(fol_abi::AbiVariant {
                        name: variant.clone(),
                        // Interning happens only after the verifier accepted
                        // the entry, and it accepts none whose tags are
                        // positional; the fallback keeps this total.
                        discriminant: tag.unwrap_or(index as i64),
                        payload: match payload {
                            Some(payload) => Some(intern(abi, table, records, *payload)?),
                            None => None,
                        },
                    });
                }
                Some(abi.intern(AbiType::Entry {
                    name: name.clone(),
                    // A fixed 32-bit tag, matching C's `int` enum convention.
                    // Fixed rather than derived from the values present, so
                    // adding a variant cannot silently widen the tag and
                    // change the struct's layout.
                    tag: fol_types::IntWidth::I32,
                    variants: interned,
                }))
            }
        };
    }

    let scalar = match table.get(id)? {
        LoweredType::Builtin(LoweredBuiltinType::Int(width)) => AbiScalar::Int(*width),
        LoweredType::Builtin(LoweredBuiltinType::Float(width)) => AbiScalar::Float(*width),
        LoweredType::Builtin(LoweredBuiltinType::Bool) => AbiScalar::Bool,
        LoweredType::Builtin(LoweredBuiltinType::Char(_)) => AbiScalar::Char,
        LoweredType::Builtin(LoweredBuiltinType::Never) => return Some(abi.intern(AbiType::Void)),
        LoweredType::Borrowed { inner, mutable } => match table.get(*inner)? {
            LoweredType::Vector { element_type } => {
                let element = intern(abi, table, records, *element_type)?;
                let mutability = match mutable {
                    true => fol_abi::AbiMutability::Mutable,
                    false => fol_abi::AbiMutability::Const,
                };
                return Some(abi.intern(AbiType::BorrowedSlice {
                    element,
                    mutability,
                }));
            }
            LoweredType::Builtin(LoweredBuiltinType::Str) => {
                return Some(abi.intern(AbiType::BorrowedString))
            }
            _ => {
                let target = intern(abi, table, records, *inner)?;
                let mutability = match mutable {
                    true => fol_abi::AbiMutability::Mutable,
                    false => fol_abi::AbiMutability::Const,
                };
                return Some(abi.intern(AbiType::Pointer {
                    target,
                    mutability,
                    nullability: fol_abi::AbiNullability::NonNull,
                    ownership: fol_abi::AbiOwnership::Borrowed,
                    escape: fol_abi::AbiEscape::CallScoped,
                    destructor: None,
                }));
            }
        },
        LoweredType::Vector { element_type } => {
            let element = intern(abi, table, records, *element_type)?;
            return Some(abi.intern(AbiType::BorrowedSlice {
                element,
                mutability: fol_abi::AbiMutability::Const,
            }));
        }
        LoweredType::Array {
            element_type,
            size: Some(size),
        } => {
            let element = intern(abi, table, records, *element_type)?;
            return Some(abi.intern(AbiType::Array {
                element,
                len: *size as u64,
            }));
        }
        LoweredType::Optional { inner } => {
            let value = intern(abi, table, records, *inner)?;
            return Some(abi.intern(AbiType::Optional { value }));
        }
        LoweredType::Routine(signature) if signature.error_type.is_none() => {
            let mut parameters = Vec::new();
            for param in &signature.params {
                parameters.push(intern(abi, table, records, *param)?);
            }
            let result = match signature.return_type {
                Some(return_type) => intern(abi, table, records, return_type)?,
                None => abi.intern(AbiType::Void),
            };
            // An exported callback always carries a context: FOL supplies it
            // itself, with the address of the closure it is lending.
            return Some(abi.intern(AbiType::Callback {
                parameters,
                result,
                context: fol_abi::CallbackContextSlot::First,
                keeper_record: None,
            }));
        }
        LoweredType::Builtin(LoweredBuiltinType::Str) => {
            return Some(abi.intern(AbiType::BorrowedString))
        }
        _ => return None,
    };
    Some(abi.intern(AbiType::Scalar(scalar)))
}

/// A routine's parameters, result, and error type.
pub type LoweredSignature = (
    Vec<(String, LoweredTypeId)>,
    Option<LoweredTypeId>,
    Option<LoweredTypeId>,
);

/// Project a set of allowlisted routines into a foreign interface template.
///
/// `resolve` maps a fully qualified FOL path to its lowered signature. The
/// caller supplies it because how a path resolves is a workspace question, and
/// this function's job is the ABI decision.
pub fn project_exports(
    table: &LoweredTypeTable,
    records: &AbiRecordMap,
    requests: &[ExportRequest],
    declared: &[AbiHandleDomain],
    prefix: &str,
    resolve: impl Fn(&str) -> Option<LoweredSignature>,
) -> AbiProjection {
    let mut template = ForeignInterfaceTemplate::new();
    let mut rejections = Vec::new();

    // The FOL type of each handle domain: declared, or the result of the
    // routine that is said to produce it.
    let mut domains: std::collections::BTreeMap<String, LoweredTypeId> = declared
        .iter()
        .map(|handle| (handle.domain.clone(), handle.type_id))
        .collect();
    for request in requests {
        let made = request.handle.as_ref();
        let made = made.filter(|handle| handle.role == HandleRole::Produces);
        if let (Some(handle), Some((_, Some(result), _))) = (made, resolve(&request.routine)) {
            domains.insert(handle.domain.clone(), peel_optional(table, result));
        }
    }

    let mut placed = Vec::with_capacity(requests.len());
    for request in requests {
        if let Some(rejection) = fol_abi::classify_external_symbol(&request.symbol) {
            rejections.push(AbiClassification::new(
                vec![request.routine.clone()],
                rejection,
            ));
            continue;
        }

        let Some((params, result, error)) = resolve(&request.routine) else {
            rejections.push(AbiClassification::new(
                vec![request.routine.clone()],
                AbiRejection::InvalidExternalSymbol {
                    symbol: request.symbol.clone(),
                    reason: format!(
                        "no routine named '{}' is visible in this artifact",
                        request.routine
                    ),
                },
            ));
            continue;
        };

        // Which positions carry a handle, decided before any type is verified.
        // A handle's FOL type is an ordinary FOL value that C may not look
        // inside, so verifying it would refuse a shape that is legal.
        let handles = match handle_positions(table, request, &params, result, &domains) {
            Ok(found) => found,
            Err(rejection) => {
                rejections.push(rejection);
                continue;
            }
        };
        placed.push((request, handles.clone()));

        // Verify every type before interning any of them, so a rejected export
        // leaves no partial entry in the table.
        let mut clean = true;
        for (index, (name, type_id)) in params.iter().enumerate() {
            if handles.parameters[index].is_some() {
                continue;
            }
            let found = fol_abi::verify_type_at(
                &format!("{}.{name}", request.routine),
                &describe(table, records, *type_id),
                fol_abi::AbiPosition::Parameter,
            );
            clean &= found.is_empty();
            rejections.extend(found);
        }
        if let Some(result) = result.filter(|_| handles.result.is_none()) {
            let found = fol_abi::verify_type_at(
                &format!("{}.<result>", request.routine),
                &describe_result(table, records, result),
                fol_abi::AbiPosition::Result,
            );
            clean &= found.is_empty();
            rejections.extend(found);
        }
        if let Some(error) = error {
            let found = fol_abi::verify_type_at(
                &format!("{}.<error>", request.routine),
                &describe_result(table, records, error),
                fol_abi::AbiPosition::Error,
            );
            clean &= found.is_empty();
            rejections.extend(found);
        }
        let is_c_string = |name: &str| {
            let mut wanted = request.c_strings.iter();
            wanted.any(|one| one.eq_ignore_ascii_case(name))
        };
        for wanted in &request.c_strings {
            let named = |(name, _): &&(String, LoweredTypeId)| name.eq_ignore_ascii_case(wanted);
            let ty = params
                .iter()
                .find(named)
                .map(|(_, id)| match table.get(*id) {
                    Some(LoweredType::Borrowed {
                        inner,
                        mutable: false,
                    }) => *inner,
                    _ => *id,
                });
            let text = LoweredType::Builtin(LoweredBuiltinType::Str);
            if ty.and_then(|id| table.get(id)) != Some(&text) {
                clean = false;
                rejections.push(AbiClassification::new(
                    vec![request.routine.clone()],
                    AbiRejection::UnsupportedLayout {
                        detail: format!("c_string names '{wanted}', which is no text parameter"),
                    },
                ));
            }
        }
        if !clean {
            continue;
        }

        // `verify` above accepted every type, so `intern` should handle all of
        // them. The two lists are maintained separately, though, and a
        // divergence must surface as a diagnostic: dropping the parameter
        // would emit a wrapper whose signature silently disagrees with the
        // header, and defaulting a result to `void` would discard a value.
        let mut parameters = Vec::new();
        let mut internable = true;
        for (index, (name, type_id)) in params.iter().enumerate() {
            // The handle position is a name, not a shape: C receives an address
            // and may only hand it back, so nothing about the FOL value behind
            // it is described.
            if let Some(handle) = &handles.parameters[index] {
                let name_of = handle.domain.clone();
                parameters.push(AbiParameter {
                    name: name.clone(),
                    type_id: template
                        .types
                        .intern(AbiType::OpaqueHandle { name: name_of }),
                    direction: match (handle.role, table.get(*type_id)) {
                        (HandleRole::Consumes, _) => AbiDirection::Take,
                        (_, Some(LoweredType::Borrowed { mutable: true, .. })) => {
                            AbiDirection::InOut
                        }
                        _ => AbiDirection::In,
                    },
                });
                continue;
            }
            if is_c_string(name) {
                let mutability = fol_abi::AbiMutability::Const;
                parameters.push(AbiParameter {
                    name: name.clone(),
                    type_id: template.types.intern(AbiType::CString { mutability }),
                    direction: AbiDirection::In,
                });
                continue;
            }
            match intern(&mut template.types, table, records, *type_id) {
                Some(abi_id) => parameters.push(AbiParameter {
                    name: name.clone(),
                    type_id: abi_id,
                    direction: match table.get(*type_id) {
                        Some(LoweredType::Borrowed { mutable: true, .. }) => AbiDirection::InOut,
                        _ => AbiDirection::In,
                    },
                }),
                None => {
                    internable = false;
                    rejections.push(AbiClassification::new(
                        vec![request.routine.clone()],
                        AbiRejection::UnsupportedLayout {
                            detail: format!(
                                "parameter '{name}' passed verification but has no ABI \
                                 projection; this is a compiler inconsistency"
                            ),
                        },
                    ));
                }
            }
        }
        let result_id = if let Some(domain) = &handles.result {
            let handle = template.types.intern(AbiType::OpaqueHandle {
                name: domain.clone(),
            });
            match result.and_then(|id| table.get(id)) {
                Some(LoweredType::Optional { .. }) => {
                    template.types.intern(AbiType::Optional { value: handle })
                }
                _ => handle,
            }
        } else {
            match result {
                Some(id) => match intern_result(&mut template.types, table, records, id) {
                    Some(abi_id) => abi_id,
                    None => {
                        internable = false;
                        rejections.push(AbiClassification::new(
                            vec![request.routine.clone()],
                            AbiRejection::UnsupportedLayout {
                                detail:
                                    "the result passed verification but has no ABI projection; \
                                     this is a compiler inconsistency"
                                        .to_string(),
                            },
                        ));
                        template.types.intern(AbiType::Void)
                    }
                },
                None => template.types.intern(AbiType::Void),
            }
        };
        if !internable {
            continue;
        }
        let error_contract =
            match error.and_then(|id| intern_result(&mut template.types, table, records, id)) {
                Some(error_type) => AbiErrorContract::Recoverable { error_type },
                None => AbiErrorContract::Infallible,
            };

        let is_owned = matches!(
            template.types.get(result_id),
            Some(AbiType::OwnedString | AbiType::OwnedSlice { .. })
        );
        let refused = match (request.style, request.buffer) {
            (ExportStyle::Direct, _) if error.is_some() => {
                Some("style \"direct\" has no place for what the routine reports")
            }
            (ExportStyle::Direct, BufferMode::Caller) => {
                Some("buffer_mode \"caller\" needs the status that style \"direct\" leaves out")
            }
            (_, BufferMode::Caller) if !is_owned => {
                Some("buffer_mode is for a routine that returns text or a list")
            }
            _ => None,
        };
        if let Some(detail) = refused {
            let detail = detail.to_string();
            rejections.push(AbiClassification::new(
                vec![request.routine.clone()],
                AbiRejection::UnsupportedLayout { detail },
            ));
            continue;
        }
        let result_place = match (request.style, request.buffer) {
            (ExportStyle::Direct, _) => AbiResultPlace::Returned,
            (_, BufferMode::Library) => AbiResultPlace::OutPointer,
            (_, BufferMode::Caller) => AbiResultPlace::CallerBuffer,
        };

        template.push_routine(ForeignRoutine {
            handle: handles.main_use(),
            fol_path: request.routine.clone(),
            symbol: request.symbol.clone(),
            facing: AbiFacing::Export,
            convention: Default::default(),
            parameters,
            result: result_id,
            result_place,
            error: error_contract,
            selection: ExportSelection {
                package_visible: true,
                abi_selected: true,
            },
            effects: AbiEffects {
                allocates: false,
                may_panic: true,
                reports_error: error.is_some(),
            },
            origin: AbiSourceOrigin::default(),
        });
    }

    if rejections.is_empty() {
        rejections.extend(verify_handle_pairing(&placed, declared));
    }

    template.releases = release_routines(&template, prefix);

    // Duplicates are checked across the whole set rather than per entry.
    let mut symbols: Vec<String> = requests.iter().map(|r| r.symbol.clone()).collect();
    symbols.extend(template.releases.iter().map(|one| one.symbol.clone()));
    rejections.extend(fol_abi::classify_duplicate_symbols(&symbols));

    AbiProjection {
        template,
        rejections,
    }
}

/// One release for each kind of value that the routines allocate for C.
fn release_routines(template: &ForeignInterfaceTemplate, prefix: &str) -> Vec<AbiRelease> {
    let results = template.routines.iter().filter_map(|routine| {
        (routine.result_place != AbiResultPlace::CallerBuffer).then_some(routine.result)
    });
    let errors = template
        .routines
        .iter()
        .filter_map(|routine| match routine.error {
            AbiErrorContract::Recoverable { error_type } => Some(error_type),
            AbiErrorContract::Infallible => None,
        });
    let held = |id: AbiTypeId| match template.types.get(id) {
        Some(AbiType::Optional { value }) => *value,
        _ => id,
    };
    let given: std::collections::BTreeSet<AbiTypeId> = results.chain(errors).map(held).collect();
    let is_owned = |id: &AbiTypeId| {
        matches!(
            template.types.get(*id),
            Some(AbiType::OwnedString | AbiType::OwnedSlice { .. })
        )
    };
    given
        .into_iter()
        .filter(is_owned)
        .map(|type_id| AbiRelease {
            symbol: format!("{prefix}free_{}", template.types.short_name(type_id)),
            type_id,
        })
        .collect()
}
