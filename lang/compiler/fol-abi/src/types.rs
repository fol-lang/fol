//! The canonical ABI type vocabulary.
//!
//! This is the one model both the compiler and the interop stack agree on. A
//! type reaches here only after it has been proven projectable; anything the
//! classifier rejects never becomes an `AbiType`, so a consumer of this table
//! never has to ask whether a shape is legal.
//!
//! The book's Interop chapter lists what crosses the boundary.

use std::collections::BTreeMap;

/// A type in one `AbiTypeTable`.
///
/// Interning gives aggregates identity without recursion in the type itself,
/// which is what lets a manifest serialize a type graph as a flat table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AbiTypeId(pub usize);

impl std::fmt::Display for AbiTypeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "abi:{}", self.0)
    }
}

/// How a scalar crosses the boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AbiScalar {
    /// A sized integer. `arch`/`uarch` never reach here: they are
    /// target-dependent by construction, which a stable ABI cannot be.
    Int(fol_types::IntWidth),
    Float(fol_types::FloatWidth),
    /// `uint8_t`, valid only as 0 or 1.
    Bool,
    /// `uint32_t` holding a Unicode scalar value.
    Char,
}

impl AbiScalar {
    /// The C spelling, per the section 4.6 matrix.
    pub fn c_type(self) -> String {
        match self {
            Self::Int(width) => {
                let bits = width.bits().expect("arch widths never reach the ABI");
                if width.is_signed() {
                    format!("int{bits}_t")
                } else {
                    format!("uint{bits}_t")
                }
            }
            Self::Float(fol_types::FloatWidth::F32) => "float".to_string(),
            Self::Float(_) => "double".to_string(),
            Self::Bool => "fol_bool_t".to_string(),
            Self::Char => "fol_char_t".to_string(),
        }
    }

    /// The name of the type in C names made from it: `fol_slice_u8_t`.
    pub fn short_name(self) -> &'static str {
        match self {
            Self::Int(width) => width.as_str(),
            Self::Float(fol_types::FloatWidth::F32) => "f32",
            Self::Float(_) => "f64",
            Self::Bool => "bool",
            Self::Char => "char",
        }
    }
}

/// Whether a raw pointer may be written through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AbiMutability {
    Const,
    Mutable,
}

impl AbiMutability {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Const => "const",
            Self::Mutable => "mutable",
        }
    }

    pub fn from_keyword(text: &str) -> Option<Self> {
        match text {
            "const" => Some(Self::Const),
            "mutable" => Some(Self::Mutable),
            _ => None,
        }
    }
}

/// Whether a pointer may be null.
///
/// Section 4.8 makes optional wrapping the nullability marker: `ptr[raw, T]` is
/// non-null and `opt ptr[raw, T]` is nullable. The distinction is carried here
/// rather than left to a convention, because a C caller cannot see a comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AbiNullability {
    NonNull,
    Nullable,
}

impl AbiNullability {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NonNull => "non-null",
            Self::Nullable => "nullable",
        }
    }

    pub fn from_keyword(text: &str) -> Option<Self> {
        match text {
            "non-null" => Some(Self::NonNull),
            "nullable" => Some(Self::Nullable),
            _ => None,
        }
    }
}

/// Who releases a pointed-to resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AbiOwnership {
    /// The callee does not own it and must not release it.
    Borrowed,
    /// Ownership transfers; the receiver releases it through the paired
    /// destructor.
    Transferred,
}

impl AbiOwnership {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Borrowed => "borrowed",
            Self::Transferred => "transferred",
        }
    }

    pub fn from_keyword(text: &str) -> Option<Self> {
        match text {
            "borrowed" => Some(Self::Borrowed),
            "transferred" => Some(Self::Transferred),
            _ => None,
        }
    }
}

/// Whether a pointer may outlive the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AbiEscape {
    /// Valid only for the duration of the call.
    CallScoped,
    /// May be retained, with the ownership rule saying who releases it.
    Retained,
}

impl AbiEscape {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CallScoped => "call-scoped",
            Self::Retained => "retained",
        }
    }

    pub fn from_keyword(text: &str) -> Option<Self> {
        match text {
            "call-scoped" => Some(Self::CallScoped),
            "retained" => Some(Self::Retained),
            _ => None,
        }
    }
}

/// One field of a POD record.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AbiField {
    pub name: String,
    pub type_id: AbiTypeId,
}

/// One variant of an entry.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AbiVariant {
    pub name: String,
    /// The stable discriminant. Explicit rather than positional, so inserting a
    /// variant cannot silently renumber the ones after it.
    pub discriminant: i64,
    /// The payload, or `None` for a tag-only variant.
    pub payload: Option<AbiTypeId>,
}

/// A canonical ABI type.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AbiType {
    Scalar(AbiScalar),
    /// No value. Only valid as a return, where the wrapper still returns a
    /// status.
    Void,
    /// A raw address token.
    Pointer {
        target: AbiTypeId,
        mutability: AbiMutability,
        nullability: AbiNullability,
        ownership: AbiOwnership,
        escape: AbiEscape,
        /// The paired destroy symbol, when ownership transfers.
        destructor: Option<String>,
    },
    /// A named POD record. Fields are in **source declaration order**, which
    /// decides every offset.
    Record {
        name: String,
        fields: Vec<AbiField>,
        /// A minimum alignment in bytes beyond the fields' own -- C's
        /// `aligned(64)` on libsodium's hash state. `None` is the natural one.
        align: Option<u64>,
    },
    /// A named entry: an explicit tag plus a payload union.
    Entry {
        name: String,
        /// Fixed tag width, so the discriminant's size is not a guess.
        tag: fol_types::IntWidth,
        variants: Vec<AbiVariant>,
    },
    /// A borrowed UTF-8 string: `{const uint8_t *ptr; size_t len;}`.
    BorrowedString,
    /// A NUL-terminated C string: `const char *`.
    ///
    /// Distinct from `BorrowedString`, which is a pointer *and* a length. This
    /// one carries its extent in its own bytes, which is what a C API taking a
    /// filename or a format expects, and what nothing in the type says: C has
    /// no way to distinguish text from any other `char *`, so the overlay
    /// declares it.
    CString {
        mutability: AbiMutability,
    },
    /// A list of NUL-terminated strings (`const char *const *`) passed to C.
    CStringList {
        counted: bool,
    },
    /// An unpaired byte buffer (`const void *` / `void *`) with no length parameter.
    RawBytes {
        mutability: AbiMutability,
    },
    /// An unpaired typed pointer slice (`const T *` / `T *`) with no length parameter.
    RawSlice {
        element: AbiTypeId,
        mutability: AbiMutability,
    },
    /// A `const void *` parameter carrying an integer byte offset (e.g. OpenGL VBO offsets).
    OffsetPointer,
    /// A C array copied out into an owned FOL `vec[T]` at the call boundary.
    CopiedSlice {
        element: AbiTypeId,
    },
    /// A NUL-terminated C string the generated call copies out of.
    ///
    /// The result position, where `CString` cannot stand: a returned
    /// `const char *` points into memory the provider owns and may reuse on
    /// its next call -- `sqlite3_errmsg` says so outright -- so lending it to
    /// FOL would be lending something with no lifetime. Copying at the
    /// boundary makes the question moot, because FOL never holds the
    /// provider's address at all.
    ///
    /// A distinct type rather than `CString` read differently by position: the
    /// same spelling meaning borrowed here and owned there is how the borrowed
    /// handle came to be passed by value.
    CopiedString,
    /// A NULL-terminated list of NUL-terminated strings, `const char **`,
    /// copied element by element at the boundary for the same reason one
    /// string is. Inside callback signatures only: it is how a parser hands
    /// a handler an element's attributes.
    CopiedStringList,
    /// A fixed-size C array, `T[N]`, inside a record.
    ///
    /// Only inside a record: as a parameter an array decays to a pointer whose
    /// length C does not carry, and that is refused. As a field it is `N`
    /// elements laid out inline at the field's offset, which is exactly what
    /// FOL's `arr[T, N]` is -- so the record it sits in still crosses by
    /// address, with nothing copied out.
    Array {
        element: AbiTypeId,
        len: u64,
    },
    /// A borrowed slice of `element`.
    BorrowedSlice {
        element: AbiTypeId,
        mutability: AbiMutability,
    },
    /// UTF-8 text that the callee allocated and the caller releases with the
    /// library's own routine: `{const uint8_t *ptr; size_t len;}`.
    OwnedString,
    /// Elements that the callee allocated and the caller releases, as text is.
    OwnedSlice {
        element: AbiTypeId,
    },
    /// A value that may be missing: `{fol_bool_t has_value; T value;}`. One of
    /// an opaque handle is the address alone, null when it is missing.
    Optional {
        value: AbiTypeId,
    },
    /// An opaque handle a consumer may only pass back.
    OpaqueHandle {
        name: String,
    },
    /// A synchronous callback the provider invokes during one call.
    ///
    /// The C shape is a function pointer plus a separate `void *` context, and
    /// the function pointer hands that context back as its first or its last
    /// parameter. Neither is a FOL-visible parameter: FOL supplies the context
    /// itself, so `parameters` here is what a FOL routine value receives.
    Callback {
        parameters: Vec<AbiTypeId>,
        result: AbiTypeId,
        /// Where the provider hands the context back.
        context: CallbackContextSlot,
        /// The record a first-position context points at, when the context is
        /// not an opaque `void *` but the caller-owned record that keeps the
        /// callback -- libuv's `uv_timer_cb(uv_timer_t *handle)`.
        keeper_record: Option<String>,
    },
}

/// Which of a callback's own parameters is the context handed back.
///
/// `Absent` is `qsort`'s comparator and `lua_CFunction`: no context at all.
/// The closure is still recovered from a thread-local slot, so what is lost is
/// one liveness signal, not the mechanism. `First` is expat's and SQLite's
/// `f(void *user_data, ...)`; `Last` is libgit2's `f(..., void *payload)` and
/// curl's `write_callback(..., void *userdata)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CallbackContextSlot {
    Absent,
    First,
    Last,
}

/// The name prefix of a record field that is opaque filler, not a C member:
/// the bytes of a union behind a pointer past its tag.
pub const OPAQUE_FIELD_PREFIX: &str = "__fol_opaque_";

impl CallbackContextSlot {
    pub fn is_present(self) -> bool {
        self != Self::Absent
    }
}

impl AbiType {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Scalar(_) => "scalar",
            Self::Void => "void",
            Self::Pointer { .. } => "pointer",
            Self::Record { .. } => "record",
            Self::Entry { .. } => "entry",
            Self::BorrowedString => "borrowed-string",
            Self::CString { .. } => "c-string",
            Self::CStringList { .. } => "c-string-list",
            Self::RawBytes { .. } => "raw-bytes",
            Self::RawSlice { .. } => "raw-slice",
            Self::OffsetPointer => "offset-pointer",
            Self::CopiedSlice { .. } => "copied-slice",
            Self::CopiedString => "copied-string",
            Self::CopiedStringList => "copied-string-list",
            Self::Array { .. } => "array",
            Self::BorrowedSlice { .. } => "borrowed-slice",
            Self::OwnedString => "owned-string",
            Self::OwnedSlice { .. } => "owned-slice",
            Self::Optional { .. } => "optional",
            Self::OpaqueHandle { .. } => "opaque-handle",
            Self::Callback { .. } => "callback",
        }
    }

    pub fn referenced_type_ids(&self) -> Vec<AbiTypeId> {
        match self {
            Self::Pointer { target, .. } => vec![*target],
            Self::Optional { value } => vec![*value],
            Self::Record { fields, .. } => fields.iter().map(|field| field.type_id).collect(),
            Self::Entry { variants, .. } => variants
                .iter()
                .filter_map(|variant| variant.payload)
                .collect(),
            Self::RawSlice { element, .. }
            | Self::CopiedSlice { element }
            | Self::Array { element, .. }
            | Self::OwnedSlice { element }
            | Self::BorrowedSlice { element, .. } => vec![*element],
            Self::Callback {
                parameters, result, ..
            } => {
                let mut ids = parameters.clone();
                ids.push(*result);
                ids
            }
            Self::Scalar(_)
            | Self::Void
            | Self::BorrowedString
            | Self::OwnedString
            | Self::CString { .. }
            | Self::CStringList { .. }
            | Self::RawBytes { .. }
            | Self::OffsetPointer
            | Self::CopiedString
            | Self::CopiedStringList
            | Self::OpaqueHandle { .. } => Vec::new(),
        }
    }
}

/// A flat, interned table of ABI types.
///
/// Flat because a manifest has to serialize the whole type graph
/// deterministically, and a nested representation would have no stable order
/// for shared sub-types.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AbiTypeTable {
    types: Vec<AbiType>,
    index: BTreeMap<AbiType, AbiTypeId>,
}

impl AbiTypeTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Intern a type, returning the existing id when it is already present.
    pub fn intern(&mut self, ty: AbiType) -> AbiTypeId {
        if let Some(existing) = self.index.get(&ty) {
            return *existing;
        }
        let id = AbiTypeId(self.types.len());
        self.types.push(ty.clone());
        self.index.insert(ty, id);
        id
    }

    pub fn get(&self, id: AbiTypeId) -> Option<&AbiType> {
        self.types.get(id.0)
    }

    pub fn len(&self) -> usize {
        self.types.len()
    }

    pub fn is_empty(&self) -> bool {
        self.types.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (AbiTypeId, &AbiType)> {
        self.types
            .iter()
            .enumerate()
            .map(|(index, ty)| (AbiTypeId(index), ty))
    }

    /// What an owned value or a slice element is called in a C name.
    pub fn short_name(&self, id: AbiTypeId) -> String {
        match self.get(id) {
            Some(AbiType::Scalar(scalar)) => scalar.short_name().to_string(),
            Some(AbiType::Record { name, .. } | AbiType::Entry { name, .. }) => name.to_lowercase(),
            Some(AbiType::OwnedString) => "str".to_string(),
            Some(AbiType::BorrowedString) => "str_view".to_string(),
            Some(AbiType::OwnedSlice { element }) => self.short_name(*element),
            _ => "value".to_string(),
        }
    }

    /// The C name of a type that exists for the boundary alone: a `{ptr, len}`
    /// or an optional value. `None` for any other.
    pub fn c_span_name(&self, id: AbiTypeId) -> Option<String> {
        Some(match self.get(id)? {
            AbiType::BorrowedString => "fol_str_view_t".to_string(),
            AbiType::BorrowedSlice {
                element,
                mutability,
            } => {
                let kind = match mutability {
                    AbiMutability::Const => "slice",
                    AbiMutability::Mutable => "slice_mut",
                };
                format!("fol_{kind}_{}_t", self.short_name(*element))
            }
            AbiType::OwnedString | AbiType::OwnedSlice { .. } => {
                format!("fol_owned_{}_t", self.short_name(id))
            }
            AbiType::Optional { value } => match self.get(*value)? {
                AbiType::OpaqueHandle { .. } => return None,
                AbiType::OwnedString | AbiType::OwnedSlice { .. } => {
                    format!("fol_opt_owned_{}_t", self.short_name(*value))
                }
                _ => format!("fol_opt_{}_t", self.short_name(*value)),
            },
            _ => return None,
        })
    }

    /// Convenience for the common scalar cases.
    pub fn intern_int(&mut self, width: fol_types::IntWidth) -> AbiTypeId {
        self.intern(AbiType::Scalar(AbiScalar::Int(width)))
    }
}
