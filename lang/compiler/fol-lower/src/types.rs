use crate::ids::LoweredTypeId;
use fol_resolver::{PackageIdentity, SymbolId};
use fol_types::{FloatWidth, IntWidth};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LoweredBuiltinType {
    /// Width and sign survive lowering unchanged; codegen needs them to emit
    /// the right Rust primitive.
    Int(IntWidth),
    Float(FloatWidth),
    Bool,
    Char(fol_types::CharEncoding),
    Str,
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LoweredRoutineType {
    pub params: Vec<LoweredTypeId>,
    pub return_type: Option<LoweredTypeId>,
    pub error_type: Option<LoweredTypeId>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LoweredType {
    Builtin(LoweredBuiltinType),
    GenericParameter {
        name: String,
    },
    Named {
        package: PackageIdentity,
        symbol: SymbolId,
        name: String,
    },
    Owned {
        inner: LoweredTypeId,
    },
    Borrowed {
        inner: LoweredTypeId,
        mutable: bool,
    },
    Pointer {
        target: LoweredTypeId,
        shared: bool,
        /// A `ptr[weak, T]` weak handle, rendered as `std::rc::Weak<T>`.
        weak: bool,
        /// A `ptr[shared, sync, T]` uses `std::sync::Arc` (thread-safe) instead
        /// of `std::rc::Rc`, so it may cross task boundaries (V3_MEM §8.3).
        sync: bool,
        /// A foreign address token rather than a managed pointer.
        raw: bool,
        /// Whether the pointee may be written through.
        mutable: bool,
    },
    /// An opaque foreign resource. Rendered as the runtime's move-only handle,
    /// which carries the address and nothing else.
    ForeignHandle {
        alias: String,
        domain: String,
    },
    /// A C record mounted as a FOL type.
    ///
    /// Distinct from an ordinary record because the *call boundary* needs to
    /// know: FOL emits its own struct for this, with FOL's layout, and the
    /// provider's struct is built inside the adapter. Passing FOL's struct
    /// across would be passing a Rust-layout value to C.
    ForeignRecord {
        alias: String,
        name: String,
        /// Declaration order, which is what decides the C offsets.
        fields: Vec<(String, LoweredTypeId)>,
        /// A raised C alignment in bytes, rendered as `repr(align)`.
        align: Option<u64>,
    },
    Array {
        element_type: LoweredTypeId,
        size: Option<usize>,
    },
    Vector {
        element_type: LoweredTypeId,
    },
    Sequence {
        element_type: LoweredTypeId,
    },
    Channel {
        element_type: LoweredTypeId,
    },
    ChannelSender {
        element_type: LoweredTypeId,
    },
    ChannelReceiver {
        element_type: LoweredTypeId,
    },
    Eventual {
        value_type: LoweredTypeId,
        error_type: Option<LoweredTypeId>,
    },
    Set {
        member_types: Vec<LoweredTypeId>,
    },
    Map {
        key_type: LoweredTypeId,
        value_type: LoweredTypeId,
    },
    /// `rel[...]`: a relation of column tuples.
    Relation {
        columns: Vec<LoweredTypeId>,
    },
    Optional {
        inner: LoweredTypeId,
    },
    Error {
        inner: Option<LoweredTypeId>,
    },
    Record {
        fields: BTreeMap<String, LoweredTypeId>,
        /// True when the record's type claims `fin` custom finalization. This is
        /// part of the interning key so a `fin` record is a distinct move-only
        /// type from a structurally identical non-`fin` record.
        finalized: bool,
        /// The declaring type's qualified name, when the record came from a
        /// named declaration.
        ///
        /// Records are otherwise interned structurally, which collapsed two
        /// declared types with the same field list into one id -- and method
        /// dispatch, which matches a conformer by its receiver's lowered type,
        /// then called whichever conformer it found first. `typ Alpha: rec =
        /// { w: int }` and `typ Beta: rec = { w: int }` are different types, so
        /// their identity has to survive lowering.
        nominal: Option<String>,
    },
    Entry {
        variants: BTreeMap<String, Option<LoweredTypeId>>,
        /// Whether the entry's type claims `fin`, as for a record.
        finalized: bool,
        /// The declaring type's qualified name, as for a record.
        nominal: Option<String>,
    },
    Routine(LoweredRoutineType),
}

impl LoweredType {
    /// Whether the type is declared with a finalizer of its own.
    pub fn is_finalized(&self) -> bool {
        matches!(
            self,
            Self::Record {
                finalized: true,
                ..
            } | Self::Entry {
                finalized: true,
                ..
            }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoweredTypeTable {
    types: Vec<LoweredType>,
    canonical_ids: HashMap<LoweredType, LoweredTypeId>,
    /// The members of each declared record or entry in declaration order, by
    /// its `nominal` key.
    declared_members: BTreeMap<String, Vec<DeclaredMember>>,
    /// The type arguments of each instance of a generic record or entry,
    /// `Box[int]` to `[int]`, keyed by the instance's nominal type. First
    /// record wins.
    record_instances: BTreeMap<LoweredTypeId, Vec<LoweredTypeId>>,
}

/// A field of a declared record, or a variant of a declared entry with its tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredMember {
    pub name: String,
    pub discriminant: i64,
    pub explicit: bool,
}

/// The root of the declaring package, the declaration's symbol where it is
/// known, and the name in the key of a declared type.
pub fn split_nominal(nominal: &str) -> Option<(&str, Option<fol_resolver::SymbolId>, &str)> {
    let (declaration, name) = nominal.rsplit_once("::")?;
    let numbered = declaration
        .rsplit_once('#')
        .and_then(|(root, symbol)| Some((root, symbol.parse().ok()?)));
    Some(match numbered {
        Some((root, symbol)) => (root, Some(fol_resolver::SymbolId(symbol)), name),
        None => (declaration, None, name),
    })
}

impl LoweredTypeTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records the type arguments of the generic record instance `type_id`.
    pub fn note_record_instance(&mut self, type_id: LoweredTypeId, args: Vec<LoweredTypeId>) {
        self.record_instances.entry(type_id).or_insert(args);
    }

    /// The type arguments of a generic record instance, `[int]` for `Box[int]`.
    pub fn record_instance_args(&self, type_id: LoweredTypeId) -> Option<&[LoweredTypeId]> {
        self.record_instances.get(&type_id).map(Vec::as_slice)
    }

    pub fn len(&self) -> usize {
        self.types.len()
    }

    pub fn is_empty(&self) -> bool {
        self.types.is_empty()
    }

    pub fn get(&self, id: LoweredTypeId) -> Option<&LoweredType> {
        self.types.get(id.0)
    }

    /// Records the members of the type declared as `nominal`, in order.
    pub fn note_declared_members(&mut self, nominal: &str, members: Vec<DeclaredMember>) {
        self.declared_members.insert(nominal.to_string(), members);
    }

    /// The members of a declared record or entry in declaration order.
    pub fn declared_members(&self, type_id: LoweredTypeId) -> Option<&[DeclaredMember]> {
        match self.get(type_id)? {
            LoweredType::Record { nominal, .. } | LoweredType::Entry { nominal, .. } => self
                .declared_members
                .get(nominal.as_ref()?)
                .map(Vec::as_slice),
            _ => None,
        }
    }

    /// The declared name of a record or entry type, without its package.
    pub fn declared_name(&self, type_id: LoweredTypeId) -> Option<&str> {
        match self.get(type_id)? {
            LoweredType::Record { nominal, .. } | LoweredType::Entry { nominal, .. } => nominal
                .as_deref()
                .map(|name| name.rsplit("::").next().unwrap_or(name)),
            _ => None,
        }
    }

    /// The FOL surface spelling of a lowered type, for `.type_name(x)`.
    ///
    /// This mirrors the checked table's renderer used by diagnostics, with one
    /// deliberate difference: an array renders as `arr[int, 8]` rather than
    /// `[int]`, because `arr[T, N]` is how FOL actually spells the type and
    /// this string is read by programs, not only by people.
    ///
    /// A structural record with no declared name renders its fields. Nominal
    /// records short-circuit to their name, which is also what stops a
    /// self-referential type from recursing forever; `depth` is the backstop
    /// for any structural cycle that slips past that.
    pub fn render_type(&self, type_id: LoweredTypeId) -> String {
        self.render_type_at(type_id, 0)
    }

    fn render_type_at(&self, type_id: LoweredTypeId, depth: usize) -> String {
        if depth > 16 {
            return "...".to_string();
        }
        let nested = |inner: LoweredTypeId| self.render_type_at(inner, depth + 1);
        let join = |items: &[LoweredTypeId]| {
            items
                .iter()
                .map(|item| self.render_type_at(*item, depth + 1))
                .collect::<Vec<_>>()
                .join(", ")
        };
        match self.get(type_id) {
            Some(LoweredType::Builtin(builtin)) => match builtin {
                LoweredBuiltinType::Int(width) if *width == IntWidth::DEFAULT => "int".to_string(),
                LoweredBuiltinType::Int(width) => width.as_str().to_string(),
                LoweredBuiltinType::Float(width) if *width == FloatWidth::DEFAULT => {
                    "flt".to_string()
                }
                LoweredBuiltinType::Float(width) => width.as_str().to_string(),
                LoweredBuiltinType::Bool => "bol".to_string(),
                LoweredBuiltinType::Char(encoding) => encoding.fol_spelling().to_string(),
                LoweredBuiltinType::Str => "str".to_string(),
                LoweredBuiltinType::Never => "never".to_string(),
            },
            Some(LoweredType::GenericParameter { name })
            | Some(LoweredType::Named { name, .. }) => name.clone(),
            // Qualified: the alias is half the identity, so `Widget` alone
            // would name two different types in a program with two providers.
            Some(LoweredType::ForeignHandle { alias, domain }) => format!("{alias}::{domain}"),
            Some(LoweredType::ForeignRecord { alias, name, .. }) => format!("{alias}::{name}"),
            Some(LoweredType::Owned { inner }) => format!("@{}", nested(*inner)),
            Some(LoweredType::Borrowed { inner, mutable }) => {
                if *mutable {
                    format!("bor[mut, {}]", nested(*inner))
                } else {
                    format!("bor[{}]", nested(*inner))
                }
            }
            Some(LoweredType::Pointer {
                target,
                shared,
                weak,
                sync,
                ..
            }) => {
                if *weak {
                    format!("ptr[weak, {}]", nested(*target))
                } else if *shared && *sync {
                    format!("ptr[shared, sync, {}]", nested(*target))
                } else if *shared {
                    format!("ptr[shared, {}]", nested(*target))
                } else {
                    format!("ptr[{}]", nested(*target))
                }
            }
            Some(LoweredType::Array { element_type, size }) => match size {
                Some(size) => format!("arr[{}, {size}]", nested(*element_type)),
                None => format!("arr[{}]", nested(*element_type)),
            },
            Some(LoweredType::Vector { element_type }) => format!("vec[{}]", nested(*element_type)),
            Some(LoweredType::Sequence { element_type }) => {
                format!("seq[{}]", nested(*element_type))
            }
            Some(LoweredType::Channel { element_type }) => {
                format!("chn[{}]", nested(*element_type))
            }
            Some(LoweredType::ChannelSender { element_type }) => {
                format!("chn[tx, {}]", nested(*element_type))
            }
            Some(LoweredType::ChannelReceiver { element_type }) => {
                format!("chn[rx, {}]", nested(*element_type))
            }
            Some(LoweredType::Eventual {
                value_type,
                error_type,
            }) => match error_type {
                Some(error_type) => {
                    format!("evt[{} / {}]", nested(*value_type), nested(*error_type))
                }
                None => format!("evt[{}]", nested(*value_type)),
            },
            Some(LoweredType::Set { member_types }) => format!("set[{}]", join(member_types)),
            Some(LoweredType::Relation { columns }) => format!("rel[{}]", join(columns)),
            Some(LoweredType::Map {
                key_type,
                value_type,
            }) => format!("map[{}, {}]", nested(*key_type), nested(*value_type)),
            Some(LoweredType::Optional { inner }) => format!("opt[{}]", nested(*inner)),
            Some(LoweredType::Error { inner }) => match inner {
                Some(inner) => format!("err[{}]", nested(*inner)),
                None => "err[]".to_string(),
            },
            Some(LoweredType::Record {
                fields, nominal, ..
            }) => match nominal {
                // `nominal` is package-qualified, and a package identity can be
                // an absolute build path — which must never reach a
                // user-visible string. The declared name is what the source
                // wrote and what `Point` means to the reader.
                Some(name) => {
                    let short = name.rsplit("::").next().unwrap_or(name);
                    match self.record_instances.get(&type_id) {
                        Some(args) => format!("{short}[{}]", join(args)),
                        None => short.to_string(),
                    }
                }
                None => {
                    let rendered = fields
                        .iter()
                        .map(|(name, field_type)| {
                            format!("{name}: {}", self.render_type_at(*field_type, depth + 1))
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("rec {{ {rendered} }}")
                }
            },
            Some(LoweredType::Entry { variants, .. }) => {
                if let Some(name) = self.declared_name(type_id) {
                    return match self.record_instances.get(&type_id) {
                        Some(args) => format!("{name}[{}]", join(args)),
                        None => name.to_string(),
                    };
                }
                let rendered = variants
                    .iter()
                    .map(|(name, payload)| match payload {
                        Some(payload) => {
                            format!("{name}: {}", self.render_type_at(*payload, depth + 1))
                        }
                        None => name.clone(),
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("ent {{ {rendered} }}")
            }
            Some(LoweredType::Routine(routine)) => {
                let params = join(&routine.params);
                let returns = routine
                    .return_type
                    .map(|value| self.render_type_at(value, depth + 1))
                    .unwrap_or_else(|| "non".to_string());
                match routine.error_type {
                    Some(error_type) => format!(
                        "fun({params}): {returns} / {}",
                        self.render_type_at(error_type, depth + 1)
                    ),
                    None => format!("fun({params}): {returns}"),
                }
            }
            None => "?".to_string(),
        }
    }

    pub fn find(&self, ty: &LoweredType) -> Option<LoweredTypeId> {
        self.canonical_ids.get(ty).copied()
    }

    pub fn intern(&mut self, ty: LoweredType) -> LoweredTypeId {
        if let Some(id) = self.canonical_ids.get(&ty) {
            return *id;
        }

        let id = LoweredTypeId(self.types.len());
        self.types.push(ty.clone());
        self.canonical_ids.insert(ty, id);
        id
    }

    pub fn intern_builtin(&mut self, builtin: LoweredBuiltinType) -> LoweredTypeId {
        self.intern(LoweredType::Builtin(builtin))
    }

    /// Whether transferring a value of `id` consumes its source. Uniqueness is
    /// transitive: an aggregate containing an owned value, unique pointer,
    /// eventual, or receiver endpoint must move as a whole rather than clone.
    pub fn moves_on_transfer(&self, id: LoweredTypeId) -> bool {
        fn moves(
            table: &LoweredTypeTable,
            id: LoweredTypeId,
            visiting: &mut BTreeSet<LoweredTypeId>,
        ) -> bool {
            if !visiting.insert(id) {
                return false;
            }
            let result = match table.get(id) {
                // A bare generic parameter has no copy-safety proof inside
                // the generic routine. Treat it as move-only there. Concrete
                // call-site locals still use their concrete lowered type, so
                // scalar callers clone while owned and unique-pointer callers
                // move across the boundary.
                Some(LoweredType::GenericParameter { .. })
                | Some(LoweredType::Owned { .. })
                | Some(LoweredType::Pointer {
                    shared: false,
                    weak: false,
                    ..
                })
                | Some(LoweredType::Eventual { .. })
                | Some(LoweredType::Channel { .. })
                // A `chn[rx, T]` receiver is unique: move-only, never cloned.
                | Some(LoweredType::ChannelReceiver { .. })
                // A foreign handle owns a resource whose release must happen
                // exactly once, so it can never be duplicated.
                | Some(LoweredType::ForeignHandle { .. }) => true,
                // An imported C record is plain data: C itself passes a struct
                // by value, so copying one is what the provider's own calling
                // convention already does. Treating it as move-only made a use
                // after the call read a defaulted value instead of erroring.
                Some(LoweredType::ForeignRecord { .. }) => false,
                Some(LoweredType::Array { element_type, .. })
                | Some(LoweredType::Vector { element_type })
                | Some(LoweredType::Sequence { element_type })
                | Some(LoweredType::Optional {
                    inner: element_type,
                }) => moves(table, *element_type, visiting),
                Some(LoweredType::Error { inner }) => {
                    inner.is_some_and(|inner| moves(table, inner, visiting))
                }
                Some(LoweredType::Set { member_types })
                | Some(LoweredType::Relation { columns: member_types }) => member_types
                    .iter()
                    .any(|member| moves(table, *member, visiting)),
                Some(LoweredType::Map {
                    key_type,
                    value_type,
                }) => {
                    moves(table, *key_type, visiting)
                        || moves(table, *value_type, visiting)
                }
                // A `fin` record is affine: it owns a finalizable resource and
                // must move (never copy) so finalization runs exactly once.
                Some(LoweredType::Record {
                    fields, finalized, ..
                }) => {
                    *finalized || fields.values().any(|field| moves(table, *field, visiting))
                }
                Some(LoweredType::Entry {
                    variants,
                    finalized,
                    ..
                }) => {
                    *finalized
                        || variants
                            .values()
                            .flatten()
                            .any(|variant| moves(table, *variant, visiting))
                }
                Some(LoweredType::Builtin(_))
                | Some(LoweredType::Named { .. })
                | Some(LoweredType::Borrowed { .. })
                | Some(LoweredType::Pointer { shared: true, .. })
                // A weak handle (`Weak<T>`) is clonable, not move-only.
                | Some(LoweredType::Pointer { weak: true, .. })
                | Some(LoweredType::ChannelSender { .. })
                | Some(LoweredType::Routine(_))
                | None => false,
            };
            visiting.remove(&id);
            result
        }

        moves(self, id, &mut BTreeSet::new())
    }

    /// Whether `id` stores a lexical borrow anywhere in its runtime shape.
    pub fn contains_borrowed(&self, id: LoweredTypeId) -> bool {
        self.contains_matching_type(id, |ty| matches!(ty, LoweredType::Borrowed { .. }))
    }

    /// Whether `id` stores an `Rc`-backed shared pointer anywhere in its
    /// runtime shape.
    pub fn contains_shared_pointer(&self, id: LoweredTypeId) -> bool {
        self.contains_matching_type(id, |ty| {
            matches!(ty, LoweredType::Pointer { shared: true, .. })
        })
    }

    fn contains_matching_type(
        &self,
        id: LoweredTypeId,
        predicate: fn(&LoweredType) -> bool,
    ) -> bool {
        fn contains(
            table: &LoweredTypeTable,
            id: LoweredTypeId,
            predicate: fn(&LoweredType) -> bool,
            visiting: &mut BTreeSet<LoweredTypeId>,
        ) -> bool {
            if !visiting.insert(id) {
                return false;
            }
            let result = match table.get(id) {
                Some(ty) if predicate(ty) => true,
                // A C record's fields are C types all the way down.
                Some(LoweredType::ForeignRecord { .. }) => false,
                Some(LoweredType::Array { element_type, .. })
                | Some(LoweredType::Vector { element_type })
                | Some(LoweredType::Sequence { element_type })
                | Some(LoweredType::Channel { element_type })
                | Some(LoweredType::ChannelSender { element_type })
                | Some(LoweredType::ChannelReceiver { element_type })
                | Some(LoweredType::Owned {
                    inner: element_type,
                })
                | Some(LoweredType::Borrowed {
                    inner: element_type,
                    ..
                })
                | Some(LoweredType::Pointer {
                    target: element_type,
                    ..
                })
                | Some(LoweredType::Optional {
                    inner: element_type,
                }) => contains(table, *element_type, predicate, visiting),
                Some(LoweredType::Error { inner }) => {
                    inner.is_some_and(|inner| contains(table, inner, predicate, visiting))
                }
                Some(LoweredType::Eventual {
                    value_type,
                    error_type,
                }) => {
                    contains(table, *value_type, predicate, visiting)
                        || error_type
                            .is_some_and(|error| contains(table, error, predicate, visiting))
                }
                Some(LoweredType::Set { member_types })
                | Some(LoweredType::Relation {
                    columns: member_types,
                }) => member_types
                    .iter()
                    .any(|member| contains(table, *member, predicate, visiting)),
                Some(LoweredType::Map {
                    key_type,
                    value_type,
                }) => {
                    contains(table, *key_type, predicate, visiting)
                        || contains(table, *value_type, predicate, visiting)
                }
                Some(LoweredType::Record { fields, .. }) => fields
                    .values()
                    .any(|field| contains(table, *field, predicate, visiting)),
                Some(LoweredType::Entry { variants, .. }) => variants
                    .values()
                    .flatten()
                    .any(|variant| contains(table, *variant, predicate, visiting)),
                Some(LoweredType::Builtin(_))
                | Some(LoweredType::GenericParameter { .. })
                | Some(LoweredType::Named { .. })
                | Some(LoweredType::Routine(_))
                | Some(LoweredType::ForeignHandle { .. })
                | None => false,
            };
            visiting.remove(&id);
            result
        }

        contains(self, id, predicate, &mut BTreeSet::new())
    }

    /// Whether `id` mentions an unbound generic parameter anywhere in its
    /// structure. Used both to select monomorphization templates and to detect
    /// generic parameters that leaked into concrete positions.
    pub(crate) fn contains_generic_parameter(&self, id: LoweredTypeId) -> bool {
        let Some(lowered_type) = self.get(id) else {
            return false;
        };
        match lowered_type {
            LoweredType::GenericParameter { .. } => true,
            // An opaque handle carries no type parameter.
            LoweredType::ForeignRecord { .. }
            | LoweredType::ForeignHandle { .. }
            | LoweredType::Builtin(_)
            | LoweredType::Named { .. } => false,
            LoweredType::Array { element_type, .. }
            | LoweredType::Vector { element_type }
            | LoweredType::Sequence { element_type }
            | LoweredType::Channel { element_type }
            | LoweredType::ChannelSender { element_type }
            | LoweredType::ChannelReceiver { element_type }
            | LoweredType::Owned {
                inner: element_type,
            }
            | LoweredType::Borrowed {
                inner: element_type,
                ..
            }
            | LoweredType::Pointer {
                target: element_type,
                ..
            }
            | LoweredType::Optional {
                inner: element_type,
            } => self.contains_generic_parameter(*element_type),
            LoweredType::Error { inner } => {
                inner.is_some_and(|inner| self.contains_generic_parameter(inner))
            }
            LoweredType::Eventual {
                value_type,
                error_type,
            } => {
                self.contains_generic_parameter(*value_type)
                    || error_type
                        .is_some_and(|error_type| self.contains_generic_parameter(error_type))
            }
            LoweredType::Set { member_types }
            | LoweredType::Relation {
                columns: member_types,
            } => member_types
                .iter()
                .any(|member_type| self.contains_generic_parameter(*member_type)),
            LoweredType::Map {
                key_type,
                value_type,
            } => {
                self.contains_generic_parameter(*key_type)
                    || self.contains_generic_parameter(*value_type)
            }
            LoweredType::Record { fields, .. } => {
                fields
                    .values()
                    .any(|field_type| self.contains_generic_parameter(*field_type))
                    || self
                        .record_instance_args(id)
                        .into_iter()
                        .flatten()
                        .any(|arg| self.contains_generic_parameter(*arg))
            }
            LoweredType::Entry { variants, .. } => variants
                .values()
                .flatten()
                .chain(self.record_instance_args(id).into_iter().flatten())
                .any(|variant_type| self.contains_generic_parameter(*variant_type)),
            LoweredType::Routine(signature) => {
                signature
                    .params
                    .iter()
                    .any(|param| self.contains_generic_parameter(*param))
                    || signature
                        .return_type
                        .is_some_and(|return_type| self.contains_generic_parameter(return_type))
                    || signature
                        .error_type
                        .is_some_and(|error_type| self.contains_generic_parameter(error_type))
            }
        }
    }

    /// Whether `id` contains a record or entry shell that itself mentions a
    /// generic parameter (e.g. `Box[T]` lowered to `Record { value: T }`).
    ///
    /// Such a type needs a backend type declaration, but a declaration mentioning
    /// a generic parameter would require emitting a Rust generic struct, which
    /// the FOL-side monomorphization model forbids. A routine using one must be
    /// monomorphized so the structural type becomes concrete first. Bare generic
    /// parameters and runtime containers (`seq[T]`, `opt[T]`, ...) do not count:
    /// those ride the ordinary Rust-generics path.
    pub(crate) fn contains_generic_structural_type(&self, id: LoweredTypeId) -> bool {
        let Some(lowered_type) = self.get(id) else {
            return false;
        };
        match lowered_type {
            LoweredType::ForeignRecord { .. } => false,
            LoweredType::Record { .. } | LoweredType::Entry { .. } => {
                self.contains_generic_parameter(id)
            }
            LoweredType::Array { element_type, .. }
            | LoweredType::Vector { element_type }
            | LoweredType::Sequence { element_type }
            | LoweredType::Channel { element_type }
            | LoweredType::ChannelSender { element_type }
            | LoweredType::ChannelReceiver { element_type }
            | LoweredType::Owned {
                inner: element_type,
            }
            | LoweredType::Borrowed {
                inner: element_type,
                ..
            }
            | LoweredType::Pointer {
                target: element_type,
                ..
            }
            | LoweredType::Optional {
                inner: element_type,
            } => self.contains_generic_structural_type(*element_type),
            LoweredType::Error { inner } => {
                inner.is_some_and(|inner| self.contains_generic_structural_type(inner))
            }
            LoweredType::Eventual {
                value_type,
                error_type,
            } => {
                self.contains_generic_structural_type(*value_type)
                    || error_type
                        .is_some_and(|error_type| self.contains_generic_structural_type(error_type))
            }
            LoweredType::Set { member_types }
            | LoweredType::Relation {
                columns: member_types,
            } => member_types
                .iter()
                .any(|member_type| self.contains_generic_structural_type(*member_type)),
            LoweredType::Map {
                key_type,
                value_type,
            } => {
                self.contains_generic_structural_type(*key_type)
                    || self.contains_generic_structural_type(*value_type)
            }
            LoweredType::Routine(signature) => {
                signature
                    .params
                    .iter()
                    .any(|param| self.contains_generic_structural_type(*param))
                    || signature.return_type.is_some_and(|return_type| {
                        self.contains_generic_structural_type(return_type)
                    })
                    || signature
                        .error_type
                        .is_some_and(|error_type| self.contains_generic_structural_type(error_type))
            }
            LoweredType::Builtin(_)
            | LoweredType::Named { .. }
            | LoweredType::ForeignHandle { .. }
            | LoweredType::GenericParameter { .. } => false,
        }
    }

    /// Collect the names of every generic parameter mentioned by `id`.
    pub(crate) fn collect_generic_parameter_names(
        &self,
        id: LoweredTypeId,
        out: &mut std::collections::BTreeSet<String>,
    ) {
        let Some(lowered_type) = self.get(id) else {
            return;
        };
        match lowered_type {
            LoweredType::GenericParameter { name } => {
                out.insert(name.clone());
            }
            LoweredType::ForeignRecord { .. }
            | LoweredType::ForeignHandle { .. }
            | LoweredType::Builtin(_)
            | LoweredType::Named { .. } => {}
            LoweredType::Array { element_type, .. }
            | LoweredType::Vector { element_type }
            | LoweredType::Sequence { element_type }
            | LoweredType::Channel { element_type }
            | LoweredType::ChannelSender { element_type }
            | LoweredType::ChannelReceiver { element_type }
            | LoweredType::Owned {
                inner: element_type,
            }
            | LoweredType::Borrowed {
                inner: element_type,
                ..
            }
            | LoweredType::Pointer {
                target: element_type,
                ..
            }
            | LoweredType::Optional {
                inner: element_type,
            } => self.collect_generic_parameter_names(*element_type, out),
            LoweredType::Error { inner } => {
                if let Some(inner) = inner {
                    self.collect_generic_parameter_names(*inner, out);
                }
            }
            LoweredType::Eventual {
                value_type,
                error_type,
            } => {
                self.collect_generic_parameter_names(*value_type, out);
                if let Some(error_type) = error_type {
                    self.collect_generic_parameter_names(*error_type, out);
                }
            }
            LoweredType::Set { member_types }
            | LoweredType::Relation {
                columns: member_types,
            } => {
                for member_type in member_types {
                    self.collect_generic_parameter_names(*member_type, out);
                }
            }
            LoweredType::Map {
                key_type,
                value_type,
            } => {
                self.collect_generic_parameter_names(*key_type, out);
                self.collect_generic_parameter_names(*value_type, out);
            }
            LoweredType::Record { fields, .. } => {
                for field_type in fields.values() {
                    self.collect_generic_parameter_names(*field_type, out);
                }
                for arg in self.record_instance_args(id).into_iter().flatten() {
                    self.collect_generic_parameter_names(*arg, out);
                }
            }
            LoweredType::Entry { variants, .. } => {
                for variant_type in variants.values().flatten() {
                    self.collect_generic_parameter_names(*variant_type, out);
                }
                for arg in self.record_instance_args(id).into_iter().flatten() {
                    self.collect_generic_parameter_names(*arg, out);
                }
            }
            LoweredType::Routine(signature) => {
                for param in &signature.params {
                    self.collect_generic_parameter_names(*param, out);
                }
                if let Some(return_type) = signature.return_type {
                    self.collect_generic_parameter_names(return_type, out);
                }
                if let Some(error_type) = signature.error_type {
                    self.collect_generic_parameter_names(error_type, out);
                }
            }
        }
    }
}

/// The lowered id of a type symbol's own `Declared` node.
///
/// Records intern structurally, so a symbol's `declared_type` (the bare record)
/// is shared with any structural twin; only the `Declared` node carries which
/// declaration it is, and lowering stamps that name on. Every path that turns a
/// named type into a lowered id has to go through here, or one path resolves to
/// the nominal type and another to the structural one, and lookups between them
/// silently miss.
pub(crate) fn declared_node_lowered_type(
    program: &fol_typecheck::TypedProgram,
    checked_type_map: &std::collections::BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    symbol_id: fol_resolver::SymbolId,
) -> Option<LoweredTypeId> {
    let table = program.type_table();
    (0..table.len()).find_map(|raw| {
        let checked_id = fol_typecheck::CheckedTypeId(raw);
        match table.get(checked_id) {
            Some(fol_typecheck::CheckedType::Declared { symbol, args, .. })
                if *symbol == symbol_id && args.is_empty() =>
            {
                checked_type_map.get(&checked_id).copied()
            }
            _ => None,
        }
    })
}

/// The lowered type of an imported handle domain, by the path that names it.
///
/// A domain has no FOL declaration behind it, so it never becomes a `Declared`
/// node and the symbol carries no declared type -- which is why the ordinary
/// lookups miss it. `bo::Ctx` is spelled exactly `alias::domain`, and that is
/// what is matched.
pub(crate) fn foreign_handle_lowered_type(
    program: &fol_typecheck::TypedProgram,
    checked_type_map: &std::collections::BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    symbol: fol_resolver::SymbolId,
) -> Option<LoweredTypeId> {
    // By the symbol's own binding, not by how the program spelled it: a
    // program reaches an import under whatever name its `use` gave it, which
    // need not be the import's alias.
    let binding = program.resolved().foreign_handle(symbol)?;
    let table = program.type_table();
    (0..table.len()).find_map(|raw| {
        let checked_id = fol_typecheck::CheckedTypeId(raw);
        match table.get(checked_id) {
            Some(fol_typecheck::CheckedType::ForeignHandle { alias, domain, .. })
                if *alias == binding.alias && *domain == binding.domain =>
            {
                checked_type_map.get(&checked_id).copied()
            }
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{LoweredBuiltinType, LoweredRoutineType, LoweredType, LoweredTypeTable};
    use crate::ids::LoweredTypeId;
    use std::collections::BTreeMap;

    #[test]
    fn lowered_type_table_interns_builtin_shapes_canonically() {
        let mut table = LoweredTypeTable::new();

        let first = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let second = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let third = table.intern_builtin(LoweredBuiltinType::Str);

        assert_eq!(first, second);
        assert_ne!(first, third);
        assert_eq!(table.len(), 2);
    }

    #[test]
    fn lowered_type_table_canonicalizes_structural_shapes() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));

        let mut fields = BTreeMap::new();
        fields.insert("x".to_string(), int_id);
        fields.insert("y".to_string(), int_id);

        let record_first = table.intern(LoweredType::Record {
            fields: fields.clone(),
            finalized: false,
            nominal: None,
        });
        let record_second = table.intern(LoweredType::Record {
            fields,
            finalized: false,
            nominal: None,
        });
        let routine = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![record_first],
            return_type: Some(record_first),
            error_type: Some(LoweredTypeId(0)),
        }));

        assert_eq!(record_first, record_second);
        assert_ne!(record_first, routine);
        assert_eq!(
            table.get(record_first),
            Some(&LoweredType::Record {
                fields: BTreeMap::from([("x".to_string(), int_id), ("y".to_string(), int_id),]),
                finalized: false,
                nominal: None,
            })
        );
    }

    #[test]
    fn aggregate_transfer_is_move_only_when_a_field_is_unique() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let unique = table.intern(LoweredType::Pointer {
            target: int_id,
            shared: false,
            weak: false,
            sync: false,
            raw: false,
            mutable: false,
        });
        let shared = table.intern(LoweredType::Pointer {
            target: int_id,
            shared: true,
            weak: false,
            sync: false,
            raw: false,
            mutable: false,
        });
        let unique_record = table.intern(LoweredType::Record {
            fields: BTreeMap::from([("value".to_string(), unique)]),
            finalized: false,
            nominal: None,
        });
        let shared_record = table.intern(LoweredType::Record {
            fields: BTreeMap::from([("value".to_string(), shared)]),
            finalized: false,
            nominal: None,
        });
        let unique_array = table.intern(LoweredType::Array {
            element_type: unique_record,
            size: Some(1),
        });

        assert!(table.moves_on_transfer(unique_record));
        assert!(table.moves_on_transfer(unique_array));
        assert!(!table.moves_on_transfer(shared_record));
    }

    #[test]
    fn generic_parameters_transfer_conservatively_until_instantiated() {
        let mut table = LoweredTypeTable::new();
        let generic = table.intern(LoweredType::GenericParameter {
            name: "T".to_string(),
        });
        let optional_generic = table.intern(LoweredType::Optional { inner: generic });
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));

        assert!(table.moves_on_transfer(generic));
        assert!(table.moves_on_transfer(optional_generic));
        assert!(!table.moves_on_transfer(int_id));
    }

    #[test]
    fn global_storage_hazards_are_detected_transitively() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let borrowed = table.intern(LoweredType::Borrowed {
            inner: int_id,
            mutable: false,
        });
        let shared = table.intern(LoweredType::Pointer {
            target: int_id,
            shared: true,
            weak: false,
            sync: false,
            raw: false,
            mutable: false,
        });
        let nested = table.intern(LoweredType::Record {
            fields: BTreeMap::from([
                ("view".to_string(), borrowed),
                ("shared".to_string(), shared),
            ]),
            finalized: false,
            nominal: None,
        });

        assert!(table.contains_borrowed(nested));
        assert!(table.contains_shared_pointer(nested));
        assert!(!table.contains_borrowed(int_id));
        assert!(!table.contains_shared_pointer(int_id));
    }
}

#[cfg(test)]
mod render_type_tests {
    use super::*;

    #[test]
    fn renders_builtins_and_containers_in_fol_spelling() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let str_id = table.intern_builtin(LoweredBuiltinType::Str);
        assert_eq!(table.render_type(int_id), "int");
        assert_eq!(table.render_type(str_id), "str");

        let vec_id = table.intern(LoweredType::Vector {
            element_type: int_id,
        });
        assert_eq!(table.render_type(vec_id), "vec[int]");
        let map_id = table.intern(LoweredType::Map {
            key_type: str_id,
            value_type: vec_id,
        });
        assert_eq!(table.render_type(map_id), "map[str, vec[int]]");
        let opt_id = table.intern(LoweredType::Optional { inner: int_id });
        assert_eq!(table.render_type(opt_id), "opt[int]");
    }

    // An array keeps its length, unlike the diagnostic renderer's `[int]`.
    #[test]
    fn renders_arrays_with_their_declared_length() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let sized = table.intern(LoweredType::Array {
            element_type: int_id,
            size: Some(8),
        });
        let unsized_array = table.intern(LoweredType::Array {
            element_type: int_id,
            size: None,
        });
        assert_eq!(table.render_type(sized), "arr[int, 8]");
        assert_eq!(table.render_type(unsized_array), "arr[int]");
    }

    // A package identity can be an absolute build path; only the declared name
    // may reach a user-visible string.
    #[test]
    fn nominal_records_render_the_declared_name_without_the_package_path() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let record = table.intern(LoweredType::Record {
            fields: BTreeMap::from([("x".to_string(), int_id)]),
            finalized: false,
            nominal: Some("/tmp/build/scratch/pkg::Point".to_string()),
        });
        assert_eq!(table.render_type(record), "Point");
    }

    #[test]
    fn structural_records_render_their_fields() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let record = table.intern(LoweredType::Record {
            fields: BTreeMap::from([("x".to_string(), int_id)]),
            finalized: false,
            nominal: None,
        });
        assert_eq!(table.render_type(record), "rec { x: int }");
    }

    #[test]
    fn entries_of_one_shape_keep_their_declared_names_apart() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let variants = BTreeMap::from([("DARK".to_string(), Some(int_id))]);
        let mut entry = |nominal: Option<&str>| {
            table.intern(LoweredType::Entry {
                variants: variants.clone(),
                finalized: false,
                nominal: nominal.map(str::to_string),
            })
        };
        let (plain, shade, other) = (
            entry(None),
            entry(Some("app::Shade")),
            entry(Some("app::Other")),
        );
        assert_ne!(shade, other);
        assert_eq!(table.render_type(plain), "ent { DARK: int }");
        assert_eq!(table.render_type(shade), "Shade");
        assert_eq!(table.render_type(other), "Other");
        table.note_record_instance(other, vec![int_id]);
        assert_eq!(table.render_type(other), "Other[int]");
    }

    // Borrows are peeled at the call site, not here, so the renderer must still
    // spell them out when asked directly.
    #[test]
    fn renders_loans_and_pointers_distinctly() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let shared = table.intern(LoweredType::Borrowed {
            inner: int_id,
            mutable: false,
        });
        let unique = table.intern(LoweredType::Borrowed {
            inner: int_id,
            mutable: true,
        });
        let weak = table.intern(LoweredType::Pointer {
            target: int_id,
            shared: false,
            weak: true,
            sync: false,
            raw: false,
            mutable: false,
        });
        let sync = table.intern(LoweredType::Pointer {
            target: int_id,
            shared: true,
            weak: false,
            sync: true,
            raw: false,
            mutable: false,
        });
        assert_eq!(table.render_type(shared), "bor[int]");
        assert_eq!(table.render_type(unique), "bor[mut, int]");
        assert_eq!(table.render_type(weak), "ptr[weak, int]");
        assert_eq!(table.render_type(sync), "ptr[shared, sync, int]");
    }
}
