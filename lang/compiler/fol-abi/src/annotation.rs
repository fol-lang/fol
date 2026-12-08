//! Explicit C import contract overlay and typed builder.

use crate::json::escape;
use crate::manifest::digest;
use std::collections::{BTreeMap, BTreeSet};

/// Failure reporting convention for an imported C routine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportErrorConvention {
    Infallible,
    Status {
        success: Vec<i64>,
        failure: Vec<i64>,
        out_parameter: String,
    },
}

impl ImportErrorConvention {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Infallible => "infallible",
            Self::Status { .. } => "status",
        }
    }

    pub const fn is_recoverable(&self) -> bool {
        matches!(self, Self::Status { .. })
    }
}

/// Permitted host effects for an imported C routine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImportEffects {
    pub allocates: bool,
    pub hosted: bool,
}

/// Ownership role of a routine with respect to an opaque handle domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HandleRole {
    Produces,
    Borrows,
    Consumes,
}

impl HandleRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Produces => "produces",
            Self::Borrows => "borrows",
            Self::Consumes => "consumes",
        }
    }

    pub fn from_keyword(value: &str) -> Option<Self> {
        Some(match value {
            "produces" => Self::Produces,
            "borrows" => Self::Borrows,
            "consumes" => Self::Consumes,
            _ => return None,
        })
    }
}

/// Routine handle domain association.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HandleUse {
    pub domain: String,
    pub role: HandleRole,
}

/// Declared opaque handle domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandleDomain {
    pub name: String,
    pub destroy: Option<String>,
    pub record: Option<String>,
    pub context_setter: Option<String>,
    pub fields: Vec<String>,
    pub string_fields: Vec<String>,
    pub byte_fields: Vec<String>,
    pub array_fields: Vec<String>,
    pub void_handle: bool,
}

impl HandleDomain {
    pub fn has_any_fields(&self) -> bool {
        !self.fields.is_empty()
            || !self.string_fields.is_empty()
            || !self.byte_fields.is_empty()
            || !self.array_fields.is_empty()
    }
}

/// Builder input for one opaque handle domain.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HandleDomainSpec {
    pub destroy: Option<String>,
    pub record: Option<String>,
    pub context_setter: Option<String>,
    pub fields: Vec<String>,
    pub string_fields: Vec<String>,
    pub byte_fields: Vec<String>,
    pub array_fields: Vec<String>,
    pub void_handle: bool,
}

/// Synchronous callback declaration for an imported routine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallbackUse {
    pub parameters: Vec<String>,
    pub context: Option<CallbackContext>,
    pub context_slot: Option<crate::CallbackContextSlot>,
    pub kept_by: Option<String>,
    pub context_setter: Option<String>,
    pub strings: BTreeSet<usize>,
    pub string_lists: BTreeSet<usize>,
}

/// Callback closure context carrier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallbackContext {
    Parameter(String),
    Keeper,
}

/// Declared owned buffer domain and its release symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferDomain {
    pub name: String,
    pub destroy: String,
}

/// Ownership role for an owned buffer domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferRole {
    Produces,
    Consumes,
}

impl BufferRole {
    pub fn from_keyword(text: &str) -> Option<Self> {
        match text {
            "produces" => Some(Self::Produces),
            "consumes" => Some(Self::Consumes),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Produces => "produces",
            Self::Consumes => "consumes",
        }
    }
}

/// Routine usage of an owned buffer domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedBufferUse {
    pub domain: String,
    pub role: BufferRole,
    pub length: String,
    pub capacity: Option<String>,
}

/// Paired pointer and length parameters forming a borrowed buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferUse {
    pub parameter: String,
    pub length: String,
}

/// Pointer nullability, ownership, retention, and direction metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PointerContract {
    pub nullable: bool,
    pub transferred: bool,
    pub retained: bool,
    pub direction: Option<crate::interface::AbiDirection>,
}

/// Derived record accepted in place of a base record pointer parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upcast {
    pub parameter: String,
    pub derived: String,
}

/// Output buffer with written count reported through a length pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenBuffer {
    pub parameter: String,
    pub length: String,
    pub capacity: u64,
    pub length_in: WrittenLengthIn,
}

/// Initial value held by a written buffer's count pointer on entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WrittenLengthIn {
    #[default]
    Zero,
    Capacity,
}

impl WrittenLengthIn {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Zero => "zero",
            Self::Capacity => "capacity",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StringListUse {
    pub parameter: String,
    pub length: Option<String>,
}

/// Validated annotation for one selected C routine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineAnnotation {
    pub symbol: String,
    pub fol_name: String,
    pub error: ImportErrorConvention,
    pub effects: ImportEffects,
    pub handle: Option<HandleUse>,
    pub callback: Option<CallbackUse>,
    pub buffers: Vec<BufferUse>,
    pub bytes: BTreeSet<String>,
    pub slices: BTreeSet<String>,
    pub offset_ptrs: BTreeSet<String>,
    pub strings: BTreeSet<String>,
    pub string_lists: Vec<StringListUse>,
    pub owned_buffer: Option<OwnedBufferUse>,
    pub borrowed_array_length: Option<String>,
    pub pointers: BTreeMap<String, PointerContract>,
    pub handle_borrows: BTreeSet<String>,
    pub handle_borrow_domains: BTreeMap<String, String>,
    pub pass_null: BTreeSet<String>,
    pub string_result: bool,
    pub out_string: bool,
    pub nullable_result: bool,
    pub releases_kept: Option<String>,
    pub written: Option<WrittenBuffer>,
    pub upcasts: Vec<Upcast>,
    pub callback_table: Option<String>,
    pub loader: Option<String>,
}

/// Builder input for one C routine contract.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoutineSpec {
    pub fol_name: Option<String>,
    pub error: Option<String>,
    pub status_ok: Option<Vec<i64>>,
    pub status_error: Option<Vec<i64>>,
    pub out: Option<String>,
    pub out_string: bool,
    pub nullable_result: bool,
    pub effects: Vec<String>,
    pub handle: Option<String>,
    pub handle_role: Option<String>,
    pub handle_borrows: BTreeSet<String>,
    pub handle_borrow_domains: BTreeMap<String, String>,
    pub callback: Option<Vec<String>>,
    pub callback_context: Option<String>,
    pub callback_context_slot: Option<String>,
    pub callback_kept_by: Option<String>,
    pub callback_strings: Vec<i64>,
    pub callback_string_lists: Vec<i64>,
    pub callback_table: Option<String>,
    pub releases_kept: Option<String>,
    pub buffer: Option<Vec<String>>,
    pub buffer_length: Option<Vec<String>>,
    pub buffer_domain: Option<String>,
    pub buffer_role: Option<String>,
    pub buffer_capacity: Option<String>,
    pub borrowed_array_length: Option<String>,
    pub written_buffer: Option<String>,
    pub written_length: Option<String>,
    pub written_capacity: Option<i64>,
    pub written_length_in: Option<String>,
    pub bytes: BTreeSet<String>,
    pub slices: BTreeSet<String>,
    pub offset_ptrs: BTreeSet<String>,
    pub strings: BTreeSet<String>,
    pub string_list: Option<Vec<String>>,
    pub string_list_length: Option<Vec<String>>,
    pub string_result: bool,
    pub pass_null: BTreeSet<String>,
    pub pointers: BTreeMap<String, PointerContract>,
    pub upcast: Option<Vec<String>>,
    pub upcast_from: Option<Vec<String>>,
    pub loader: Option<String>,
}

/// Validated overlay for one C import.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnnotationOverlay {
    routines: BTreeMap<String, RoutineAnnotation>,
    handles: BTreeMap<String, HandleDomain>,
    buffers: BTreeMap<String, BufferDomain>,
}

impl AnnotationOverlay {
    pub fn handles(&self) -> impl Iterator<Item = &HandleDomain> {
        self.handles.values()
    }

    pub fn handle(&self, name: &str) -> Option<&HandleDomain> {
        self.handles.get(name)
    }

    pub fn buffers(&self) -> impl Iterator<Item = &BufferDomain> {
        self.buffers.values()
    }

    pub fn buffer(&self, name: &str) -> Option<&BufferDomain> {
        self.buffers.get(name)
    }

    pub fn routine(&self, symbol: &str) -> Option<&RoutineAnnotation> {
        self.routines.get(symbol)
    }

    pub fn routines(&self) -> impl Iterator<Item = &RoutineAnnotation> {
        self.routines.values()
    }

    pub fn len(&self) -> usize {
        self.routines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.routines.is_empty()
    }

    /// Canonical sorted JSON representation for deterministic contract fingerprinting.
    pub fn canonical_json(&self) -> String {
        let handles = self
            .handles
            .values()
            .map(render_handle_domain)
            .collect::<Vec<_>>()
            .join(",");
        let buffers = self
            .buffers
            .values()
            .map(|domain| {
                format!(
                    "{{\"destroy\":{},\"name\":{}}}",
                    quoted(&domain.destroy),
                    quoted(&domain.name)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let routines = self
            .routines
            .values()
            .map(render_routine_annotation)
            .collect::<Vec<_>>()
            .join(",");
        format!("{{\"buffers\":[{buffers}],\"handles\":[{handles}],\"routines\":[{routines}]}}")
    }

    /// SHA-256 hex digest of the canonical contract JSON.
    pub fn digest(&self) -> String {
        digest(self.canonical_json().as_bytes())
    }
}

/// Validation failure when constructing an `AnnotationOverlay`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnnotationError {
    DuplicateRoutine {
        symbol: String,
    },
    InvalidSymbol {
        symbol: String,
    },
    InvalidValue {
        symbol: String,
        key: &'static str,
        detail: String,
    },
    MissingKey {
        symbol: String,
        key: &'static str,
    },
    BufferIsItsOwnLength {
        symbol: String,
        parameter: String,
    },
    BufferPairsMismatch {
        symbol: String,
        buffers: usize,
        lengths: usize,
    },
    UpcastPairsMismatch {
        symbol: String,
        parameters: usize,
        records: usize,
    },
    WrittenStatusOut {
        symbol: String,
        out: String,
        length: String,
    },
    BufferIsBothOwnedAndBorrowed {
        symbol: String,
    },
    DuplicateBufferDomain {
        domain: String,
    },
    UnknownBufferRole {
        symbol: String,
        role: String,
    },
    UndeclaredBufferDomain {
        symbol: String,
        domain: String,
    },
    BufferConsumerIsNotTheDestroy {
        symbol: String,
        domain: String,
        destroy: String,
    },
    UnboundBufferDestroy {
        domain: String,
        destroy: String,
    },
    BufferDestroyRoleMismatch {
        domain: String,
        destroy: String,
    },
    BufferProducerCount {
        domain: String,
        found: usize,
    },
    RejectedConvention {
        symbol: String,
        convention: String,
    },
    UnusedKey {
        symbol: String,
        key: String,
    },
    EmptyStatusSet {
        symbol: String,
        key: &'static str,
    },
    OverlappingStatusCodes {
        symbol: String,
        code: i64,
    },
    UnknownEffect {
        symbol: String,
        effect: String,
    },
    UnknownHandleRole {
        symbol: String,
        role: String,
    },
    DuplicateHandle {
        domain: String,
    },
    UndeclaredHandle {
        symbol: String,
        domain: String,
    },
    UnboundDestroy {
        domain: String,
        destroy: String,
    },
    UnboundContextSetter {
        domain: String,
        setter: String,
    },
    DestroyRoleMismatch {
        domain: String,
        destroy: String,
    },
    ConsumerIsNotTheDestroy {
        symbol: String,
        domain: String,
        destroy: String,
    },
    BorrowOnlyHandleOwned {
        symbol: String,
        domain: String,
        role: &'static str,
    },
}

impl AnnotationError {
    pub const fn diagnostic_code(&self) -> &'static str {
        match self {
            Self::RejectedConvention { .. } => "A1005",
            _ => "A1004",
        }
    }
}

impl std::fmt::Display for AnnotationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DuplicateRoutine { symbol } => {
                write!(f, "routine '{symbol}' is annotated twice")
            }
            Self::InvalidSymbol { symbol } => {
                write!(f, "'{symbol}' is not a C identifier")
            }
            Self::InvalidValue {
                symbol,
                key,
                detail,
            } => write!(f, "routine '{symbol}' has invalid '{key}': {detail}"),
            Self::MissingKey { symbol, key } => {
                write!(f, "routine '{symbol}' is missing required key '{key}'")
            }
            Self::BufferIsItsOwnLength { symbol, parameter } => write!(
                f,
                "routine '{symbol}' names '{parameter}' as both its buffer and its length"
            ),
            Self::UpcastPairsMismatch {
                symbol,
                parameters,
                records,
            } => write!(
                f,
                "routine '{symbol}' lists {parameters} upcast parameter(s) but {records} \
                 upcast_from record(s); pair each parameter with the record it accepts"
            ),
            Self::WrittenStatusOut {
                symbol,
                out,
                length,
            } => write!(
                f,
                "routine '{symbol}' writes a buffer under a status convention, so its success \
                 value is the written count: 'out' must name '{length}', not '{out}'"
            ),
            Self::BufferPairsMismatch {
                symbol,
                buffers,
                lengths,
            } => write!(
                f,
                "routine '{symbol}' lists {buffers} buffer(s) but {lengths} buffer_length(s); \
                 pair each buffer with its own length, in the same order"
            ),
            Self::BufferIsBothOwnedAndBorrowed { symbol } => write!(
                f,
                "routine '{symbol}' declares both a borrowed buffer and an owned one; a buffer \
                 is lent for the call or handed over, not both"
            ),
            Self::DuplicateBufferDomain { domain } => {
                write!(f, "buffer domain '{domain}' is declared twice")
            }
            Self::UnknownBufferRole { symbol, role } => write!(
                f,
                "routine '{symbol}': '{role}' is not a buffer role; use 'produces' or 'consumes'"
            ),
            Self::UndeclaredBufferDomain { symbol, domain } => write!(
                f,
                "routine '{symbol}' uses undeclared buffer domain '{domain}'"
            ),
            Self::BufferConsumerIsNotTheDestroy {
                symbol,
                domain,
                destroy,
            } => write!(
                f,
                "routine '{symbol}' consumes buffer domain '{domain}', whose destroy is \
                 '{destroy}'; a domain has one release path"
            ),
            Self::UnboundBufferDestroy { domain, destroy } => write!(
                f,
                "buffer domain '{domain}' names destroy '{destroy}', which the overlay does \
                 not select"
            ),
            Self::BufferDestroyRoleMismatch { domain, destroy } => write!(
                f,
                "buffer domain '{domain}' names destroy '{destroy}', which does not declare \
                 itself the consumer of '{domain}'"
            ),
            Self::BufferProducerCount { domain, found } => write!(
                f,
                "buffer domain '{domain}' has {found} producers; exactly one is needed so the \
                 domain has a single origin"
            ),
            Self::RejectedConvention { symbol, convention } => write!(
                f,
                "{symbol}: error convention '{convention}' is rejected; V4 supports \
                 'infallible' and 'status' only, and never guesses errno, a last-error \
                 slot, an undocumented sentinel, unwind, or longjmp"
            ),
            Self::UnusedKey { symbol, key } => write!(
                f,
                "routine '{symbol}' sets '{key}', which its error convention does not use"
            ),
            Self::EmptyStatusSet { symbol, key } => {
                write!(f, "routine '{symbol}' declares an empty '{key}' set")
            }
            Self::OverlappingStatusCodes { symbol, code } => write!(
                f,
                "routine '{symbol}' lists status code {code} as both success and failure"
            ),
            Self::UnknownEffect { symbol, effect } => write!(
                f,
                "routine '{symbol}': unknown effect '{effect}'; expected 'allocates' or 'hosted'"
            ),
            Self::UnknownHandleRole { symbol, role } => write!(
                f,
                "routine '{symbol}': unknown handle role '{role}'; expected 'produces', \
                 'borrows', or 'consumes'"
            ),
            Self::DuplicateHandle { domain } => {
                write!(f, "handle domain '{domain}' is declared twice")
            }
            Self::UndeclaredHandle { symbol, domain } => write!(
                f,
                "routine '{symbol}' names undeclared handle domain '{domain}'"
            ),
            Self::UnboundContextSetter { domain, setter } => write!(
                f,
                "handle domain '{domain}' names context setter '{setter}', which the overlay \
                 does not select"
            ),
            Self::UnboundDestroy { domain, destroy } => write!(
                f,
                "handle domain '{domain}' names destroy symbol '{destroy}', which is not a \
                 selected routine; FOL would owe a release it cannot call"
            ),
            Self::DestroyRoleMismatch { domain, destroy } => write!(
                f,
                "'{destroy}' is the destroy for handle domain '{domain}' but does not declare \
                 handle = \"{domain}\" with handle_role = \"consumes\""
            ),
            Self::ConsumerIsNotTheDestroy {
                symbol,
                domain,
                destroy,
            } => write!(
                f,
                "routine '{symbol}' consumes handle domain '{domain}', whose declared destroy is \
                 '{destroy}'; a domain has exactly one release"
            ),
            Self::BorrowOnlyHandleOwned {
                symbol,
                domain,
                role,
            } => write!(
                f,
                "routine '{symbol}' declares handle_role = \"{role}\" for domain '{domain}', which \
                 names no destroy; a domain with no release owes none, so it can only be borrowed"
            ),
        }
    }
}

impl std::error::Error for AnnotationError {}

/// Typed builder producing a validated `AnnotationOverlay`.
#[derive(Debug, Clone, Default)]
pub struct AnnotationOverlayBuilder {
    default_error: Option<String>,
    handles: BTreeMap<String, HandleDomainSpec>,
    buffers: BTreeMap<String, String>,
    routines: BTreeMap<String, RoutineSpec>,
}

impl AnnotationOverlayBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_default_error(
        &mut self,
        convention: impl Into<String>,
    ) -> Result<(), AnnotationError> {
        let convention = convention.into();
        if convention != "infallible" {
            return Err(AnnotationError::RejectedConvention {
                symbol: "default_error".to_string(),
                convention,
            });
        }
        self.default_error = Some(convention);
        Ok(())
    }

    pub fn with_default_error(
        mut self,
        convention: impl Into<String>,
    ) -> Result<Self, AnnotationError> {
        self.set_default_error(convention)?;
        Ok(self)
    }

    pub fn add_handle(
        &mut self,
        domain: impl Into<String>,
        spec: HandleDomainSpec,
    ) -> Result<(), AnnotationError> {
        let domain = domain.into();
        if !is_c_identifier(&domain) {
            return Err(AnnotationError::InvalidSymbol { symbol: domain });
        }
        if self.handles.contains_key(&domain) {
            return Err(AnnotationError::DuplicateHandle { domain });
        }
        for name in [&spec.destroy, &spec.record, &spec.context_setter]
            .into_iter()
            .flatten()
        {
            if !is_c_identifier(name) {
                return Err(AnnotationError::InvalidSymbol {
                    symbol: name.clone(),
                });
            }
        }
        for field in spec
            .fields
            .iter()
            .chain(&spec.string_fields)
            .chain(&spec.byte_fields)
            .chain(&spec.array_fields)
        {
            if !is_c_identifier(field) {
                return Err(AnnotationError::InvalidSymbol {
                    symbol: field.clone(),
                });
            }
        }
        self.handles.insert(domain, spec);
        Ok(())
    }

    pub fn add_buffer(
        &mut self,
        domain: impl Into<String>,
        destroy: impl Into<String>,
    ) -> Result<(), AnnotationError> {
        let domain = domain.into();
        let destroy = destroy.into();
        if !is_c_identifier(&domain) {
            return Err(AnnotationError::InvalidSymbol { symbol: domain });
        }
        if !is_c_identifier(&destroy) {
            return Err(AnnotationError::InvalidSymbol { symbol: destroy });
        }
        if self.buffers.contains_key(&domain) {
            return Err(AnnotationError::DuplicateBufferDomain { domain });
        }
        self.buffers.insert(domain, destroy);
        Ok(())
    }

    pub fn add_routine(
        &mut self,
        symbol: impl Into<String>,
        spec: RoutineSpec,
    ) -> Result<(), AnnotationError> {
        let symbol = symbol.into();
        if !is_c_identifier(&symbol) {
            return Err(AnnotationError::InvalidSymbol { symbol });
        }
        if self.routines.contains_key(&symbol) {
            return Err(AnnotationError::DuplicateRoutine { symbol });
        }
        self.routines.insert(symbol, spec);
        Ok(())
    }

    pub fn build(self) -> Result<AnnotationOverlay, AnnotationError> {
        let default_error = self.default_error.as_deref();
        let mut routines = BTreeMap::new();
        for (symbol, spec) in self.routines {
            routines.insert(
                symbol.clone(),
                resolve_routine(&symbol, spec, default_error)?,
            );
        }

        let mut handles = BTreeMap::new();
        for (name, spec) in self.handles {
            if spec.void_handle && spec.record.is_some() {
                return Err(AnnotationError::InvalidValue {
                    symbol: name,
                    key: "void_handle",
                    detail: "cannot combine 'void_handle = true' with 'record'".to_string(),
                });
            }
            if spec.destroy.is_none() && spec.record.is_none() && !spec.void_handle {
                return Err(AnnotationError::MissingKey {
                    symbol: name,
                    key: "destroy",
                });
            }
            let has_any_fields = !spec.fields.is_empty()
                || !spec.string_fields.is_empty()
                || !spec.byte_fields.is_empty()
                || !spec.array_fields.is_empty();
            if spec.void_handle && has_any_fields {
                return Err(AnnotationError::InvalidValue {
                    symbol: name,
                    key: "void_handle",
                    detail: "a void * handle domain cannot declare readable fields".to_string(),
                });
            }
            if has_any_fields && spec.record.is_none() && spec.destroy.is_none() {
                return Err(AnnotationError::MissingKey {
                    symbol: name,
                    key: "record",
                });
            }
            handles.insert(
                name.clone(),
                HandleDomain {
                    name,
                    destroy: spec.destroy,
                    record: spec.record,
                    context_setter: spec.context_setter,
                    fields: spec.fields,
                    string_fields: spec.string_fields,
                    byte_fields: spec.byte_fields,
                    array_fields: spec.array_fields,
                    void_handle: spec.void_handle,
                },
            );
        }

        let mut buffers = BTreeMap::new();
        for (name, destroy) in self.buffers {
            buffers.insert(name.clone(), BufferDomain { name, destroy });
        }

        validate_cross_checks(&routines, &handles, &buffers)?;
        Ok(AnnotationOverlay {
            routines,
            handles,
            buffers,
        })
    }
}

fn validate_cross_checks(
    routines: &BTreeMap<String, RoutineAnnotation>,
    handles: &BTreeMap<String, HandleDomain>,
    buffers: &BTreeMap<String, BufferDomain>,
) -> Result<(), AnnotationError> {
    for routine in routines.values() {
        if let Some(loader) = &routine.loader {
            if !routines.contains_key(loader) {
                return Err(AnnotationError::InvalidValue {
                    symbol: routine.symbol.clone(),
                    key: "loader",
                    detail: format!("loader symbol '{loader}' must also be declared in routines"),
                });
            }
            if loader == &routine.symbol {
                return Err(AnnotationError::InvalidValue {
                    symbol: routine.symbol.clone(),
                    key: "loader",
                    detail: "a routine cannot be its own loader".to_string(),
                });
            }
        }
        for domain in routine.handle_borrow_domains.values() {
            if !handles.contains_key(domain) {
                return Err(AnnotationError::UndeclaredHandle {
                    symbol: routine.symbol.clone(),
                    domain: domain.clone(),
                });
            }
        }
        let Some(use_) = &routine.handle else {
            continue;
        };
        let Some(domain) = handles.get(&use_.domain) else {
            return Err(AnnotationError::UndeclaredHandle {
                symbol: routine.symbol.clone(),
                domain: use_.domain.clone(),
            });
        };
        let Some(destroy) = domain.destroy.as_ref() else {
            if use_.role == HandleRole::Consumes {
                return Err(AnnotationError::BorrowOnlyHandleOwned {
                    symbol: routine.symbol.clone(),
                    domain: domain.name.clone(),
                    role: use_.role.as_str(),
                });
            }
            continue;
        };
        if use_.role == HandleRole::Consumes && *destroy != routine.symbol {
            return Err(AnnotationError::ConsumerIsNotTheDestroy {
                symbol: routine.symbol.clone(),
                domain: domain.name.clone(),
                destroy: destroy.clone(),
            });
        }
    }

    for domain in handles.values() {
        if let Some(setter) = domain.context_setter.as_ref() {
            if !routines.contains_key(setter) {
                return Err(AnnotationError::UnboundContextSetter {
                    domain: domain.name.clone(),
                    setter: setter.clone(),
                });
            }
        }
        let Some(named) = domain.destroy.as_ref() else {
            continue;
        };
        let Some(destroy) = routines.get(named) else {
            return Err(AnnotationError::UnboundDestroy {
                domain: domain.name.clone(),
                destroy: named.clone(),
            });
        };
        let consumes = destroy
            .handle
            .as_ref()
            .is_some_and(|use_| use_.domain == domain.name && use_.role == HandleRole::Consumes);
        if !consumes {
            return Err(AnnotationError::DestroyRoleMismatch {
                domain: domain.name.clone(),
                destroy: named.clone(),
            });
        }
    }

    for routine in routines.values() {
        let Some(use_) = &routine.owned_buffer else {
            continue;
        };
        let Some(domain) = buffers.get(&use_.domain) else {
            return Err(AnnotationError::UndeclaredBufferDomain {
                symbol: routine.symbol.clone(),
                domain: use_.domain.clone(),
            });
        };
        if use_.role == BufferRole::Consumes && domain.destroy != routine.symbol {
            return Err(AnnotationError::BufferConsumerIsNotTheDestroy {
                symbol: routine.symbol.clone(),
                domain: domain.name.clone(),
                destroy: domain.destroy.clone(),
            });
        }
    }

    for domain in buffers.values() {
        let Some(destroy) = routines.get(&domain.destroy) else {
            return Err(AnnotationError::UnboundBufferDestroy {
                domain: domain.name.clone(),
                destroy: domain.destroy.clone(),
            });
        };
        let consumes = destroy
            .owned_buffer
            .as_ref()
            .is_some_and(|use_| use_.domain == domain.name && use_.role == BufferRole::Consumes);
        if !consumes {
            return Err(AnnotationError::BufferDestroyRoleMismatch {
                domain: domain.name.clone(),
                destroy: domain.destroy.clone(),
            });
        }
        let producers = routines
            .values()
            .filter(|routine| {
                routine.owned_buffer.as_ref().is_some_and(|use_| {
                    use_.domain == domain.name && use_.role == BufferRole::Produces
                })
            })
            .count();
        if producers != 1 {
            return Err(AnnotationError::BufferProducerCount {
                domain: domain.name.clone(),
                found: producers,
            });
        }
    }

    Ok(())
}

fn resolve_routine(
    symbol: &str,
    spec: RoutineSpec,
    default_error: Option<&str>,
) -> Result<RoutineAnnotation, AnnotationError> {
    let convention = spec
        .error
        .or_else(|| default_error.map(str::to_string))
        .ok_or_else(|| AnnotationError::MissingKey {
            symbol: symbol.to_string(),
            key: "error",
        })?;
    if convention != "infallible" && convention != "status" {
        return Err(AnnotationError::RejectedConvention {
            symbol: symbol.to_string(),
            convention,
        });
    }
    let error = match convention.as_str() {
        "infallible" => {
            for (present, key) in [
                (spec.status_ok.is_some(), "status_ok"),
                (spec.status_error.is_some(), "status_error"),
                (spec.out.is_some(), "out"),
            ] {
                if present {
                    return Err(AnnotationError::UnusedKey {
                        symbol: symbol.to_string(),
                        key: key.to_string(),
                    });
                }
            }
            ImportErrorConvention::Infallible
        }
        _ => {
            let success = spec.status_ok.ok_or_else(|| AnnotationError::MissingKey {
                symbol: symbol.to_string(),
                key: "status_ok",
            })?;
            let failure = spec
                .status_error
                .ok_or_else(|| AnnotationError::MissingKey {
                    symbol: symbol.to_string(),
                    key: "status_error",
                })?;
            let out_parameter = spec.out.ok_or_else(|| AnnotationError::MissingKey {
                symbol: symbol.to_string(),
                key: "out",
            })?;
            for (set, key) in [(&success, "status_ok"), (&failure, "status_error")] {
                if set.is_empty() {
                    return Err(AnnotationError::EmptyStatusSet {
                        symbol: symbol.to_string(),
                        key,
                    });
                }
            }
            if let Some(code) = success.iter().find(|code| failure.contains(code)) {
                return Err(AnnotationError::OverlappingStatusCodes {
                    symbol: symbol.to_string(),
                    code: *code,
                });
            }
            ImportErrorConvention::Status {
                success,
                failure,
                out_parameter,
            }
        }
    };

    let mut effects = ImportEffects::default();
    for effect in spec.effects {
        match effect.as_str() {
            "allocates" => effects.allocates = true,
            "hosted" => effects.hosted = true,
            _ => {
                return Err(AnnotationError::UnknownEffect {
                    symbol: symbol.to_string(),
                    effect,
                })
            }
        }
    }

    let parsed_handle_role = match spec.handle_role {
        Some(role) => Some(HandleRole::from_keyword(&role).ok_or_else(|| {
            AnnotationError::UnknownHandleRole {
                symbol: symbol.to_string(),
                role,
            }
        })?),
        None => None,
    };
    let handle = match (spec.handle, parsed_handle_role) {
        (Some(domain), Some(role)) => Some(HandleUse { domain, role }),
        (Some(_), None) => {
            return Err(AnnotationError::MissingKey {
                symbol: symbol.to_string(),
                key: "handle_role",
            })
        }
        (None, Some(_)) => {
            return Err(AnnotationError::MissingKey {
                symbol: symbol.to_string(),
                key: "handle",
            })
        }
        (None, None) => None,
    };

    let mut callback_strings = BTreeSet::new();
    for position in spec.callback_strings {
        let index = usize::try_from(position).map_err(|_| AnnotationError::InvalidValue {
            symbol: symbol.to_string(),
            key: "callback_strings",
            detail: format!("negative position {position}"),
        })?;
        callback_strings.insert(index);
    }
    let mut callback_string_lists = BTreeSet::new();
    for position in spec.callback_string_lists {
        let index = usize::try_from(position).map_err(|_| AnnotationError::InvalidValue {
            symbol: symbol.to_string(),
            key: "callback_string_lists",
            detail: format!("negative position {position}"),
        })?;
        callback_string_lists.insert(index);
    }

    let parsed_context_slot = match spec.callback_context_slot.as_deref() {
        Some("first") => Some(crate::CallbackContextSlot::First),
        Some("last") => Some(crate::CallbackContextSlot::Last),
        Some(other) => {
            return Err(AnnotationError::InvalidValue {
                symbol: symbol.to_string(),
                key: "callback_context_slot",
                detail: format!("expected 'first' or 'last', found '{other}'"),
            })
        }
        None => None,
    };

    if spec.callback.is_none() && spec.callback_kept_by.is_some() {
        return Err(AnnotationError::MissingKey {
            symbol: symbol.to_string(),
            key: "callback",
        });
    }
    if parsed_context_slot.is_some()
        && !matches!(
            spec.callback_context.as_deref(),
            Some(context) if context != "none" && context != "keeper"
        )
    {
        return Err(AnnotationError::InvalidValue {
            symbol: symbol.to_string(),
            key: "callback_context_slot",
            detail: "requires a named callback_context parameter".to_string(),
        });
    }

    let callback = match (spec.callback, spec.callback_context) {
        (Some(parameters), Some(context)) if context == "none" => Some(CallbackUse {
            parameters,
            context: None,
            context_slot: None,
            kept_by: spec.callback_kept_by,
            context_setter: None,
            strings: callback_strings,
            string_lists: callback_string_lists,
        }),
        (Some(parameters), Some(context)) if context == "keeper" => Some(CallbackUse {
            parameters,
            context: Some(CallbackContext::Keeper),
            context_slot: None,
            kept_by: spec.callback_kept_by,
            context_setter: None,
            strings: callback_strings,
            string_lists: callback_string_lists,
        }),
        (Some(parameters), Some(context)) => Some(CallbackUse {
            parameters,
            context: Some(CallbackContext::Parameter(context)),
            context_slot: parsed_context_slot,
            kept_by: spec.callback_kept_by,
            context_setter: None,
            strings: callback_strings,
            string_lists: callback_string_lists,
        }),
        (Some(_), None) => {
            return Err(AnnotationError::MissingKey {
                symbol: symbol.to_string(),
                key: "callback_context",
            })
        }
        (None, Some(_)) => {
            return Err(AnnotationError::MissingKey {
                symbol: symbol.to_string(),
                key: "callback",
            })
        }
        (None, None) => None,
    };

    let parsed_buffer_role = match spec.buffer_role {
        Some(role) => Some(BufferRole::from_keyword(&role).ok_or_else(|| {
            AnnotationError::UnknownBufferRole {
                symbol: symbol.to_string(),
                role,
            }
        })?),
        None => None,
    };
    let owned_buffer = match (spec.buffer_domain, parsed_buffer_role) {
        (Some(domain), Some(role)) => {
            if spec.buffer.is_some() {
                return Err(AnnotationError::BufferIsBothOwnedAndBorrowed {
                    symbol: symbol.to_string(),
                });
            }
            let lengths =
                spec.buffer_length
                    .clone()
                    .ok_or_else(|| AnnotationError::MissingKey {
                        symbol: symbol.to_string(),
                        key: "buffer_length",
                    })?;
            let [length] = <[String; 1]>::try_from(lengths.clone()).map_err(|_| {
                AnnotationError::BufferPairsMismatch {
                    symbol: symbol.to_string(),
                    buffers: 1,
                    lengths: lengths.len(),
                }
            })?;
            Some(OwnedBufferUse {
                domain,
                role,
                length,
                capacity: spec.buffer_capacity,
            })
        }
        (Some(_), None) => {
            return Err(AnnotationError::MissingKey {
                symbol: symbol.to_string(),
                key: "buffer_role",
            })
        }
        (None, Some(_)) => {
            return Err(AnnotationError::MissingKey {
                symbol: symbol.to_string(),
                key: "buffer_domain",
            })
        }
        (None, None) => None,
    };

    let buffers = match (
        spec.buffer,
        if owned_buffer.is_some() {
            None
        } else {
            spec.buffer_length
        },
    ) {
        (Some(parameters), Some(lengths)) => {
            if parameters.len() != lengths.len() {
                return Err(AnnotationError::BufferPairsMismatch {
                    symbol: symbol.to_string(),
                    buffers: parameters.len(),
                    lengths: lengths.len(),
                });
            }
            let mut pairs = Vec::new();
            for (parameter, length) in parameters.into_iter().zip(lengths) {
                if parameter == length {
                    return Err(AnnotationError::BufferIsItsOwnLength {
                        symbol: symbol.to_string(),
                        parameter,
                    });
                }
                pairs.push(BufferUse { parameter, length });
            }
            pairs
        }
        (Some(_), None) => {
            return Err(AnnotationError::MissingKey {
                symbol: symbol.to_string(),
                key: "buffer_length",
            })
        }
        (None, Some(_)) => {
            return Err(AnnotationError::MissingKey {
                symbol: symbol.to_string(),
                key: "buffer",
            })
        }
        (None, None) => Vec::new(),
    };

    let parsed_length_in = match spec.written_length_in.as_deref() {
        Some("capacity") => Some(WrittenLengthIn::Capacity),
        Some(other) => {
            return Err(AnnotationError::InvalidValue {
                symbol: symbol.to_string(),
                key: "written_length_in",
                detail: format!("expected 'capacity', found '{other}'"),
            })
        }
        None => None,
    };
    let parsed_capacity = match spec.written_capacity {
        Some(value) if value > 0 => Some(value as u64),
        Some(value) => {
            return Err(AnnotationError::InvalidValue {
                symbol: symbol.to_string(),
                key: "written_capacity",
                detail: format!("expected positive integer, found {value}"),
            })
        }
        None => None,
    };
    let written = match (spec.written_buffer, spec.written_length, parsed_capacity) {
        (None, None, None) if parsed_length_in.is_none() => None,
        (Some(parameter), Some(length), Some(capacity)) => Some(WrittenBuffer {
            parameter,
            length,
            capacity,
            length_in: parsed_length_in.unwrap_or_default(),
        }),
        (parameter, length, _) => {
            return Err(AnnotationError::MissingKey {
                symbol: symbol.to_string(),
                key: if parameter.is_none() {
                    "written_buffer"
                } else if length.is_none() {
                    "written_length"
                } else {
                    "written_capacity"
                },
            })
        }
    };
    if let (Some(written), ImportErrorConvention::Status { out_parameter, .. }) = (&written, &error)
    {
        if out_parameter != &written.length {
            return Err(AnnotationError::WrittenStatusOut {
                symbol: symbol.to_string(),
                out: out_parameter.clone(),
                length: written.length.clone(),
            });
        }
    }

    let upcast_params = spec.upcast.unwrap_or_default();
    let upcast_records = spec.upcast_from.unwrap_or_default();
    if upcast_params.len() != upcast_records.len() {
        return Err(AnnotationError::UpcastPairsMismatch {
            symbol: symbol.to_string(),
            parameters: upcast_params.len(),
            records: upcast_records.len(),
        });
    }
    let upcasts = upcast_params
        .into_iter()
        .zip(upcast_records)
        .map(|(parameter, derived)| Upcast { parameter, derived })
        .collect();

    if spec.callback_table.is_some() && callback.is_none() {
        return Err(AnnotationError::MissingKey {
            symbol: symbol.to_string(),
            key: "callback",
        });
    }

    let string_lists = match (spec.string_list, spec.string_list_length) {
        (Some(parameters), Some(lengths)) => {
            if parameters.len() != lengths.len() {
                return Err(AnnotationError::InvalidValue {
                    symbol: symbol.to_string(),
                    key: "string_list_length",
                    detail: format!(
                        "{} string_list parameter(s) paired with {} string_list_length parameter(s)",
                        parameters.len(),
                        lengths.len()
                    ),
                });
            }
            parameters
                .into_iter()
                .zip(lengths)
                .map(|(parameter, length)| StringListUse {
                    parameter,
                    length: Some(length),
                })
                .collect()
        }
        (Some(parameters), None) => parameters
            .into_iter()
            .map(|parameter| StringListUse {
                parameter,
                length: None,
            })
            .collect(),
        (None, Some(_)) => {
            return Err(AnnotationError::MissingKey {
                symbol: symbol.to_string(),
                key: "string_list",
            });
        }
        (None, None) => Vec::new(),
    };

    let mut handle_borrows = spec.handle_borrows;
    for param in spec.handle_borrow_domains.keys() {
        handle_borrows.insert(param.clone());
    }

    if spec.out_string && !matches!(error, ImportErrorConvention::Status { .. }) {
        return Err(AnnotationError::UnusedKey {
            symbol: symbol.to_string(),
            key: "out_string".to_string(),
        });
    }
    if spec.borrowed_array_length.is_some() && owned_buffer.is_some() {
        return Err(AnnotationError::BufferIsBothOwnedAndBorrowed {
            symbol: symbol.to_string(),
        });
    }

    Ok(RoutineAnnotation {
        symbol: symbol.to_string(),
        fol_name: spec.fol_name.unwrap_or_else(|| symbol.to_string()),
        error,
        effects,
        handle,
        callback,
        buffers,
        bytes: spec.bytes,
        slices: spec.slices,
        offset_ptrs: spec.offset_ptrs,
        strings: spec.strings,
        string_lists,
        owned_buffer,
        borrowed_array_length: spec.borrowed_array_length,
        pointers: spec.pointers,
        handle_borrows,
        handle_borrow_domains: spec.handle_borrow_domains,
        pass_null: spec.pass_null,
        string_result: spec.string_result,
        out_string: spec.out_string,
        nullable_result: spec.nullable_result,
        releases_kept: spec.releases_kept,
        written,
        upcasts,
        callback_table: spec.callback_table,
        loader: spec.loader,
    })
}

pub fn is_c_identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", escape(value))
}

fn opt_str(value: &Option<String>) -> String {
    match value {
        Some(text) => quoted(text),
        None => "null".to_string(),
    }
}

fn str_list<'a>(values: impl IntoIterator<Item = &'a String>) -> String {
    values
        .into_iter()
        .map(|value| quoted(value))
        .collect::<Vec<_>>()
        .join(",")
}

fn render_handle_domain(domain: &HandleDomain) -> String {
    let extra_array = if domain.array_fields.is_empty() {
        String::new()
    } else {
        format!("\"array_fields\":[{}],", str_list(&domain.array_fields))
    };
    let extra_byte = if domain.byte_fields.is_empty() {
        String::new()
    } else {
        format!("\"byte_fields\":[{}],", str_list(&domain.byte_fields))
    };
    let extra_string = if domain.string_fields.is_empty() {
        String::new()
    } else {
        format!(",\"string_fields\":[{}]", str_list(&domain.string_fields))
    };
    let extra_void = if domain.void_handle {
        ",\"void_handle\":true"
    } else {
        ""
    };
    format!(
        "{{{extra_array}{extra_byte}\"context_setter\":{},\"destroy\":{},\"fields\":[{}],\"name\":{},\"record\":{}{extra_string}{extra_void}}}",
        opt_str(&domain.context_setter),
        opt_str(&domain.destroy),
        str_list(&domain.fields),
        quoted(&domain.name),
        opt_str(&domain.record),
    )
}

fn render_routine_annotation(routine: &RoutineAnnotation) -> String {
    let error = match &routine.error {
        ImportErrorConvention::Infallible => "{\"kind\":\"infallible\"}".to_string(),
        ImportErrorConvention::Status {
            success,
            failure,
            out_parameter,
        } => format!(
            "{{\"failure\":[{}],\"kind\":\"status\",\"out\":{},\"success\":[{}]}}",
            failure
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(","),
            quoted(out_parameter),
            success
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(","),
        ),
    };
    let handle = match &routine.handle {
        Some(use_) => format!(
            "{{\"domain\":{},\"role\":{}}}",
            quoted(&use_.domain),
            quoted(use_.role.as_str())
        ),
        None => "null".to_string(),
    };
    let callback = match &routine.callback {
        Some(use_) => {
            let context = match &use_.context {
                Some(CallbackContext::Parameter(name)) => {
                    format!("{{\"kind\":\"parameter\",\"name\":{}}}", quoted(name))
                }
                Some(CallbackContext::Keeper) => "{\"kind\":\"keeper\"}".to_string(),
                None => "null".to_string(),
            };
            let slot = match use_.context_slot {
                Some(crate::CallbackContextSlot::First) => quoted("first"),
                Some(crate::CallbackContextSlot::Last) => quoted("last"),
                Some(crate::CallbackContextSlot::Absent) | None => "null".to_string(),
            };
            let strings = use_
                .strings
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let string_lists = use_
                .string_lists
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(",");
            format!(
                "{{\"context\":{context},\"context_setter\":{},\"context_slot\":{slot},\
                 \"kept_by\":{},\"parameters\":[{}],\"string_lists\":[{string_lists}],\"strings\":[{strings}]}}",
                opt_str(&use_.context_setter),
                opt_str(&use_.kept_by),
                str_list(&use_.parameters),
            )
        }
        None => "null".to_string(),
    };
    let buffers = routine
        .buffers
        .iter()
        .map(|use_| {
            format!(
                "{{\"length\":{},\"parameter\":{}}}",
                quoted(&use_.length),
                quoted(&use_.parameter)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let owned_buffer = match &routine.owned_buffer {
        Some(use_) => format!(
            "{{\"capacity\":{},\"domain\":{},\"length\":{},\"role\":{}}}",
            opt_str(&use_.capacity),
            quoted(&use_.domain),
            quoted(&use_.length),
            quoted(use_.role.as_str()),
        ),
        None => "null".to_string(),
    };
    let pointers = routine
        .pointers
        .iter()
        .map(|(name, contract)| {
            let direction = match contract.direction {
                Some(dir) => quoted(dir.as_str()),
                None => "null".to_string(),
            };
            format!(
                "{{\"direction\":{direction},\"name\":{},\"nullable\":{},\"retained\":{},\"transferred\":{}}}",
                quoted(name),
                contract.nullable,
                contract.retained,
                contract.transferred,
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let written = match &routine.written {
        Some(w) => format!(
            "{{\"capacity\":{},\"length\":{},\"length_in\":{},\"parameter\":{}}}",
            w.capacity,
            quoted(&w.length),
            quoted(w.length_in.as_str()),
            quoted(&w.parameter),
        ),
        None => "null".to_string(),
    };
    let upcasts = routine
        .upcasts
        .iter()
        .map(|u| {
            format!(
                "{{\"derived\":{},\"parameter\":{}}}",
                quoted(&u.derived),
                quoted(&u.parameter)
            )
        })
        .collect::<Vec<_>>()
        .join(",");

    let handle_borrow_domains = if routine.handle_borrow_domains.is_empty() {
        String::new()
    } else {
        let pairs = routine
            .handle_borrow_domains
            .iter()
            .map(|(k, v)| format!("{}:{}", quoted(k), quoted(v)))
            .collect::<Vec<_>>()
            .join(",");
        format!(",\"handle_borrow_domains\":{{{pairs}}}")
    };

    let extra_bytes = if routine.bytes.is_empty() {
        String::new()
    } else {
        format!(",\"bytes\":[{}]", str_list(&routine.bytes))
    };
    let extra_string_lists = if routine.string_lists.is_empty() {
        String::new()
    } else {
        let items = routine
            .string_lists
            .iter()
            .map(|u| {
                format!(
                    "{{\"length\":{},\"parameter\":{}}}",
                    opt_str(&u.length),
                    quoted(&u.parameter)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(",\"string_lists\":[{items}]")
    };
    let extra_loader = match &routine.loader {
        Some(loader) => format!(",\"loader\":{}", quoted(loader)),
        None => String::new(),
    };
    let extra_borrowed_array = match &routine.borrowed_array_length {
        Some(len) => format!(",\"borrowed_array_length\":{}", quoted(len)),
        None => String::new(),
    };
    let extra_nullable = if routine.nullable_result {
        ",\"nullable_result\":true"
    } else {
        ""
    };
    let extra_offset_ptrs = if routine.offset_ptrs.is_empty() {
        String::new()
    } else {
        format!(",\"offset_ptrs\":[{}]", str_list(&routine.offset_ptrs))
    };
    let extra_out_string = if routine.out_string {
        ",\"out_string\":true"
    } else {
        ""
    };
    let extra_slices = if routine.slices.is_empty() {
        String::new()
    } else {
        format!(",\"slices\":[{}]", str_list(&routine.slices))
    };

    format!(
        "{{\"buffers\":[{buffers}]{extra_borrowed_array}{extra_bytes},\"callback\":{callback},\"callback_table\":{},\
         \"effects\":{{\"allocates\":{},\"hosted\":{}}},\"error\":{error},\"fol_name\":{},\
         \"handle\":{handle},\"handle_borrows\":[{}]{handle_borrow_domains}{extra_loader}{extra_nullable}{extra_offset_ptrs}{extra_out_string},\"owned_buffer\":{owned_buffer},\
         \"pass_null\":[{}],\"pointers\":[{pointers}],\"releases_kept\":{}{extra_slices},\
         \"string_result\":{},\"strings\":[{}]{extra_string_lists},\"symbol\":{},\"upcasts\":[{upcasts}],\
         \"written\":{written}}}",
        opt_str(&routine.callback_table),
        routine.effects.allocates,
        routine.effects.hosted,
        quoted(&routine.fol_name),
        str_list(&routine.handle_borrows),
        str_list(&routine.pass_null),
        opt_str(&routine.releases_kept),
        routine.string_result,
        str_list(&routine.strings),
        quoted(&routine.symbol),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn infallible() -> RoutineSpec {
        RoutineSpec {
            error: Some("infallible".to_string()),
            ..RoutineSpec::default()
        }
    }

    #[test]
    fn builder_accepts_infallible_and_status_routines_and_canonical_digest_is_stable() {
        let mut a = AnnotationOverlayBuilder::new();
        a.add_routine(
            "c_math_add_one",
            RoutineSpec {
                fol_name: Some("add_one".to_string()),
                error: Some("infallible".to_string()),
                ..RoutineSpec::default()
            },
        )
        .unwrap();
        a.add_routine(
            "c_math_checked_div",
            RoutineSpec {
                fol_name: Some("checked_div".to_string()),
                error: Some("status".to_string()),
                status_ok: Some(vec![0]),
                status_error: Some(vec![1, 2]),
                out: Some("result".to_string()),
                effects: vec!["allocates".to_string()],
                ..RoutineSpec::default()
            },
        )
        .unwrap();

        let mut b = AnnotationOverlayBuilder::new();
        b.add_routine(
            "c_math_checked_div",
            RoutineSpec {
                fol_name: Some("checked_div".to_string()),
                error: Some("status".to_string()),
                status_ok: Some(vec![0]),
                status_error: Some(vec![1, 2]),
                out: Some("result".to_string()),
                effects: vec!["allocates".to_string()],
                ..RoutineSpec::default()
            },
        )
        .unwrap();
        b.add_routine(
            "c_math_add_one",
            RoutineSpec {
                fol_name: Some("add_one".to_string()),
                error: Some("infallible".to_string()),
                ..RoutineSpec::default()
            },
        )
        .unwrap();

        let first = a.build().unwrap();
        let second = b.build().unwrap();
        assert_eq!(first, second);
        assert_eq!(first.canonical_json(), second.canonical_json());
        assert_eq!(first.digest(), second.digest());
        assert_eq!(first.len(), 2);
        assert!(first.routine("unmentioned").is_none());
    }

    #[test]
    fn default_error_fills_omitted_routine_error_and_allows_status_override() {
        let mut builder = AnnotationOverlayBuilder::new()
            .with_default_error("infallible")
            .unwrap();
        builder
            .add_routine("pure_fn", RoutineSpec::default())
            .unwrap();
        builder
            .add_routine(
                "fallible_fn",
                RoutineSpec {
                    error: Some("status".to_string()),
                    status_ok: Some(vec![0]),
                    status_error: Some(vec![-1]),
                    out: Some("dst".to_string()),
                    ..RoutineSpec::default()
                },
            )
            .unwrap();
        let overlay = builder.build().unwrap();
        assert_eq!(
            overlay.routine("pure_fn").unwrap().error,
            ImportErrorConvention::Infallible
        );
        assert!(overlay
            .routine("fallible_fn")
            .unwrap()
            .error
            .is_recoverable());
    }

    #[test]
    fn rejected_error_conventions_report_a1005() {
        for bad in [
            "errno",
            "last_error",
            "sentinel",
            "null_sentinel",
            "unwind",
            "exception",
            "longjmp",
            "made_up",
        ] {
            let mut builder = AnnotationOverlayBuilder::new();
            builder
                .add_routine(
                    "f",
                    RoutineSpec {
                        error: Some(bad.to_string()),
                        ..RoutineSpec::default()
                    },
                )
                .unwrap();
            let err = builder.build().unwrap_err();
            assert_eq!(err.diagnostic_code(), "A1005");
            assert!(matches!(err, AnnotationError::RejectedConvention { .. }));
        }
        let err = AnnotationOverlayBuilder::new()
            .with_default_error("errno")
            .unwrap_err();
        assert_eq!(err.diagnostic_code(), "A1005");
    }

    #[test]
    fn written_buffer_checks_capacity_and_status_out_alignment() {
        let mut builder = AnnotationOverlayBuilder::new();
        builder
            .add_routine(
                "compress",
                RoutineSpec {
                    error: Some("status".to_string()),
                    status_ok: Some(vec![0]),
                    status_error: Some(vec![-4, -5]),
                    out: Some("destLen".to_string()),
                    buffer: Some(vec!["source".to_string()]),
                    buffer_length: Some(vec!["sourceLen".to_string()]),
                    written_buffer: Some("dest".to_string()),
                    written_length: Some("destLen".to_string()),
                    written_length_in: Some("capacity".to_string()),
                    written_capacity: Some(64),
                    ..RoutineSpec::default()
                },
            )
            .unwrap();
        let overlay = builder.build().unwrap();
        let written = overlay
            .routine("compress")
            .unwrap()
            .written
            .as_ref()
            .unwrap();
        assert_eq!(written.length_in, WrittenLengthIn::Capacity);
        assert_eq!(written.capacity, 64);

        let mut mismatch = AnnotationOverlayBuilder::new();
        mismatch
            .add_routine(
                "compress",
                RoutineSpec {
                    error: Some("status".to_string()),
                    status_ok: Some(vec![0]),
                    status_error: Some(vec![-5]),
                    out: Some("dest".to_string()),
                    written_buffer: Some("dest".to_string()),
                    written_length: Some("destLen".to_string()),
                    written_capacity: Some(64),
                    ..RoutineSpec::default()
                },
            )
            .unwrap();
        assert!(matches!(
            mismatch.build().unwrap_err(),
            AnnotationError::WrittenStatusOut { .. }
        ));
    }

    #[test]
    fn handle_and_buffer_domain_cross_checks_reject_incoherent_contracts() {
        let mut valid = AnnotationOverlayBuilder::new();
        valid
            .add_handle(
                "Widget",
                HandleDomainSpec {
                    destroy: Some("widget_free".to_string()),
                    ..HandleDomainSpec::default()
                },
            )
            .unwrap();
        valid
            .add_routine(
                "widget_new",
                RoutineSpec {
                    handle: Some("Widget".to_string()),
                    handle_role: Some("produces".to_string()),
                    ..infallible()
                },
            )
            .unwrap();
        valid
            .add_routine(
                "widget_free",
                RoutineSpec {
                    handle: Some("Widget".to_string()),
                    handle_role: Some("consumes".to_string()),
                    ..infallible()
                },
            )
            .unwrap();
        assert!(valid.build().is_ok());

        let mut borrow_only_consumed = AnnotationOverlayBuilder::new();
        borrow_only_consumed
            .add_handle(
                "Ctx",
                HandleDomainSpec {
                    record: Some("ctx_s".to_string()),
                    ..HandleDomainSpec::default()
                },
            )
            .unwrap();
        borrow_only_consumed
            .add_routine(
                "ctx_drop",
                RoutineSpec {
                    handle: Some("Ctx".to_string()),
                    handle_role: Some("consumes".to_string()),
                    ..infallible()
                },
            )
            .unwrap();
        assert!(matches!(
            borrow_only_consumed.build().unwrap_err(),
            AnnotationError::BorrowOnlyHandleOwned { .. }
        ));

        let mut unbound_destroy = AnnotationOverlayBuilder::new();
        unbound_destroy
            .add_handle(
                "Widget",
                HandleDomainSpec {
                    destroy: Some("missing_free".to_string()),
                    ..HandleDomainSpec::default()
                },
            )
            .unwrap();
        assert!(matches!(
            unbound_destroy.build().unwrap_err(),
            AnnotationError::UnboundDestroy { .. }
        ));
    }
}
