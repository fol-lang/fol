use crate::ids::{
    IdTable, LoweredBlockId, LoweredGlobalId, LoweredInstrId, LoweredLocalId, LoweredRoutineId,
    LoweredTypeId,
};
use crate::keys::RoutineKey;
use fol_intrinsics::IntrinsicId;
use fol_parser::ast::{Promise, SyntaxOrigin};
use fol_resolver::{PackageIdentity, SourceUnitId, SymbolId};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoweredOperand {
    Local(LoweredLocalId),
    Global(LoweredGlobalId),
    Int(i128),
    /// An unsigned constant above `i128::MAX`, which only `uint[128]` holds.
    UInt(u128),
    Float(u64),
    Bool(bool),
    Char(char),
    Str(String),
    Nil,
}

impl LoweredOperand {
    /// The operand for an integer literal's magnitude.
    pub fn integer(magnitude: u128) -> Self {
        match i128::try_from(magnitude) {
            Ok(value) => Self::Int(value),
            Err(_) => Self::UInt(magnitude),
        }
    }

    /// The operand negated as a constant. `-(2^127)` is the one negative value
    /// whose magnitude does not fit `i128`.
    pub fn negated(self) -> Self {
        match self {
            Self::Int(value) => Self::Int(-value),
            Self::UInt(value) if value == 1 << 127 => Self::Int(i128::MIN),
            Self::Float(bits) => Self::Float((-f64::from_bits(bits)).to_bits()),
            other => other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredLocal {
    pub id: LoweredLocalId,
    pub type_id: Option<LoweredTypeId>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoweredLinearKind {
    Array,
    Vector,
    Sequence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoweredBinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Xor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoweredUnaryOp {
    Neg,
    Not,
}

/// A `rel[...]` method reached through method syntax.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelationOp {
    /// `.add(v0, ...)`: insert a tuple.
    Add,
    /// `.remove(v0, ...)`: delete a tuple.
    Remove,
    /// `.has(v0, ...)`: membership, as `bol`.
    Has,
    /// `.len()`: distinct tuples, as `int`.
    Len,
}

/// What a relation query reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoweredQueryRelation {
    /// A `log` rule set, by its relation in the package's relation table.
    Rules {
        package: PackageIdentity,
        relation: fol_logic::RelId,
    },
    /// A `rel[...]` value held in a local.
    Value(LoweredLocalId),
}

/// How a container yields the `fin` values it owns.
/// Growable-container operations reachable through method syntax. Growth is
/// allocation, so every variant here lands in the `memo` runtime tier and above.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoweredPlaceProj {
    Field(String),
    /// An element of an array, vector or sequence.
    Index(LoweredLocalId),
    /// The value that a map holds under a key. Faults if there is none.
    Key(LoweredLocalId),
    /// What a pointer points to, or what a shell holds. Faults on an empty shell.
    Payload,
}

impl LoweredPlaceProj {
    /// The local that says which element the step goes to.
    pub fn selector(&self) -> Option<LoweredLocalId> {
        match self {
            Self::Index(local) | Self::Key(local) => Some(*local),
            Self::Field(_) | Self::Payload => None,
        }
    }

    pub fn selector_mut(&mut self) -> Option<&mut LoweredLocalId> {
        match self {
            Self::Index(local) | Self::Key(local) => Some(local),
            Self::Field(_) | Self::Payload => None,
        }
    }

    /// The name of the field that the step goes to.
    pub fn field_name(&self) -> Option<&str> {
        match self {
            Self::Field(name) => Some(name),
            Self::Index(_) | Self::Key(_) | Self::Payload => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerMutateOp {
    VecPush,
    VecPop,
    VecInsertAt,
    VecRemoveAt,
    VecClear,
    VecTruncate,
    VecSort,
    VecSwap,
    VecReserve,
    MapInsert,
    MapGet,
    MapRemove,
    MapContains,
    MapClear,
    MapKeys,
    MapValues,
}

impl ContainerMutateOp {
    pub fn method_name(self) -> &'static str {
        match self {
            Self::VecPush => "push",
            Self::VecPop => "pop",
            Self::VecInsertAt => "insert_at",
            Self::VecRemoveAt => "remove_at",
            Self::VecClear | Self::MapClear => "clear",
            Self::VecTruncate => "truncate",
            Self::VecSort => "sort",
            Self::VecSwap => "swap",
            Self::VecReserve => "reserve",
            Self::MapInsert => "insert",
            Self::MapGet => "get",
            Self::MapRemove => "remove",
            Self::MapContains => "contains",
            Self::MapKeys => "keys",
            Self::MapValues => "values",
        }
    }

    /// Number of explicit arguments the method takes, receiver excluded.
    pub fn arity(self) -> usize {
        match self {
            Self::VecPop
            | Self::VecClear
            | Self::VecSort
            | Self::MapClear
            | Self::MapKeys
            | Self::MapValues => 0,
            Self::VecPush
            | Self::VecRemoveAt
            | Self::VecTruncate
            | Self::VecReserve
            | Self::MapGet
            | Self::MapRemove
            | Self::MapContains => 1,
            Self::VecInsertAt | Self::VecSwap | Self::MapInsert => 2,
        }
    }

    /// Whether the operation yields a value. The rest are statements.
    pub fn yields_value(self) -> bool {
        !matches!(
            self,
            Self::VecPush
                | Self::VecInsertAt
                | Self::VecClear
                | Self::VecTruncate
                | Self::VecSort
                | Self::VecSwap
                | Self::VecReserve
                | Self::MapClear
        )
    }

    /// Whether the operation only reads. Reads still route through this
    /// instruction because they address the binding's own local, but they do not
    /// require a mutable place.
    pub fn is_read_only(self) -> bool {
        matches!(
            self,
            Self::MapGet | Self::MapContains | Self::MapKeys | Self::MapValues
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinalizeEachForm {
    /// `vec`/`seq`: `into_vec()`.
    Linear,
    /// `arr`: a plain Rust array.
    Array,
    /// `set`: `into_set()`.
    Set,
    /// `map`, finalizing the key side.
    MapKey,
    /// `map`, finalizing the value side.
    MapValue,
    /// `map`, finalizing both key and value in a single pass.
    MapKeyValue,
    /// `opt`: the present payload.
    OptionalPayload,
    /// `err`: the error payload.
    ErrorPayload,
}

/// A foreign call's callback arguments: which they are, how the trampoline
/// finds each closure, and what keeps or releases it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ForeignCallbacks {
    /// The positions in `args` holding routine values the provider will
    /// invoke, in the order they are declared. Several share one context.
    ///
    /// Carried here because the backend cannot tell a callback from any
    /// other routine-valued argument by its lowered type alone: both are
    /// `Rc<dyn Fn>`. Only the import manifest knows, and this is where that
    /// knowledge reaches codegen.
    pub callback_args: Vec<usize>,
    /// Whether the provider's callback takes an opaque context.
    ///
    /// A context-free provider still gets a trampoline and still recovers
    /// its closure from the thread-local slot; it simply has no pointer to
    /// be handed and no null check to make.
    pub callback_context: bool,
    /// Whether that context is the callback's last parameter, not its first.
    pub callback_context_last: bool,
    /// The caller-owned record that keeps the callback, when the keeper is
    /// one rather than a handle.
    pub callback_keeper_record: Option<String>,
    /// The position in `args` holding the handle that keeps the callback
    /// past this call, or `None` when the closure is lent only for its
    /// duration. A kept closure is boxed into storage that handle owns.
    pub callback_kept_by: Option<usize>,
    pub callback_kept_by_return: bool,
    pub callback_table_kept: bool,
    /// The position in `args` of the record whose kept callbacks this call
    /// releases once it returns.
    pub releases_kept: Option<usize>,
    /// The position in `args` of an output buffer whose written count comes
    /// back through the adapter; the call site shortens the vector to it.
    pub written_arg: Option<usize>,
    /// Whether the kept closure is found by its keeper rather than through
    /// a context parameter: the callback's first argument is the keeper
    /// handle, forwarded to the closure and used as the registry key.
    pub callback_keeper_context: bool,
    /// The adapter function that installs the keeper's user data before
    /// the call, when the kept closure is found through it. The keeper's
    /// own address is what is installed.
    pub callback_context_setter: Option<String>,
    pub raw_bytes_args: Vec<usize>,
    pub string_list_args: Vec<(usize, bool)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredForeignCall {
    pub alias: String,
    pub adapter: String,
    pub symbol: String,
    pub args: Vec<LoweredLocalId>,
    pub error_type: Option<LoweredTypeId>,
    pub callbacks: Box<ForeignCallbacks>,
    pub buffer_args: Vec<usize>,
    pub string_args: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredQuery {
    pub relation: LoweredQueryRelation,
    pub rel_args: Vec<LoweredLocalId>,
    pub args: Vec<LoweredLocalId>,
    pub free_mask: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoweredInstrKind {
    Const(LoweredOperand),
    LoadGlobal {
        global: LoweredGlobalId,
    },
    LoadLocal {
        local: LoweredLocalId,
    },
    /// Duplicate a local whose type moves on transfer, leaving it usable.
    CloneLocal {
        local: LoweredLocalId,
    },
    CheckRecoverable {
        operand: LoweredLocalId,
    },
    /// Consume a checked recoverable carrier and extract its success value.
    /// The carrier is single-use even when both payload types are clone-safe.
    UnwrapRecoverable {
        operand: LoweredLocalId,
    },
    /// Consume a checked recoverable carrier and extract its error value.
    /// The carrier is single-use even when both payload types are clone-safe.
    ExtractRecoverableError {
        operand: LoweredLocalId,
    },
    StoreLocal {
        local: LoweredLocalId,
        value: LoweredLocalId,
    },
    StoreGlobal {
        global: LoweredGlobalId,
        value: LoweredLocalId,
    },
    /// End a move-only local's lexical lifetime after deferred bodies have
    /// run. Backend transfers leave the named slot holding a default sentinel,
    /// so this drops either the live value or that inert moved-from sentinel.
    DropLocal {
        local: LoweredLocalId,
    },
    /// Assign into a field of a mutable place path.
    StoreField {
        base: LoweredLocalId,
        path: Vec<LoweredPlaceProj>,
        field: String,
        value: LoweredLocalId,
    },
    /// Replace one element of a positional container reached via a place path.
    StoreIndex {
        base: LoweredLocalId,
        path: Vec<LoweredPlaceProj>,
        index: LoweredLocalId,
        value: LoweredLocalId,
    },
    /// Mutate or query a growable container reached via a place path.
    ContainerMutate {
        base: LoweredLocalId,
        path: Vec<LoweredPlaceProj>,
        op: ContainerMutateOp,
        args: Vec<LoweredLocalId>,
    },
    /// Non-cloning path projection read: clones only the final leaf value.
    ReadPlace {
        base: LoweredLocalId,
        path: Vec<LoweredPlaceProj>,
    },
    /// Non-cloning length observation along a place path.
    LengthOfPlace {
        base: LoweredLocalId,
        path: Vec<LoweredPlaceProj>,
    },
    Call {
        callee: LoweredRoutineId,
        args: Vec<LoweredLocalId>,
        error_type: Option<LoweredTypeId>,
    },
    /// A call into an imported C provider.
    ///
    /// Deliberately not a `Call`: there is no `LoweredRoutineId` because there
    /// is no FOL routine, and the backend has to reach a generated adapter
    /// rather than an internal path. Section 4.13 keeps the C error convention
    /// inside that adapter, so this instruction carries only which adapter to
    /// call and whether the result is recoverable.
    ForeignCall(Box<LoweredForeignCall>),
    SpawnCall {
        callee: LoweredRoutineId,
        args: Vec<LoweredLocalId>,
        /// True for a `[spn, det]` detached task: the backend spawns it without
        /// registering a join handle, so it is not joined at scope/process exit.
        detached: bool,
    },
    AsyncCall {
        callee: LoweredRoutineId,
        args: Vec<LoweredLocalId>,
        error_type: Option<LoweredTypeId>,
    },
    AwaitEventual {
        eventual: LoweredLocalId,
        error_type: Option<LoweredTypeId>,
    },
    InitChannel {
        channel: LoweredLocalId,
    },
    ChannelSender {
        channel: LoweredLocalId,
    },
    /// Transfer a channel's unique receiver as a first-class `chn[rx, T]` value.
    ChannelReceiver {
        channel: LoweredLocalId,
    },
    ChannelSend {
        channel: LoweredLocalId,
        value: LoweredLocalId,
    },
    ChannelReceiveOptional {
        channel: LoweredLocalId,
    },
    ChannelTryReceive {
        channel: LoweredLocalId,
    },
    ChannelIsClosed {
        channel: LoweredLocalId,
    },
    ProcessorYield,
    MutexLock {
        mutex: LoweredLocalId,
    },
    MutexUnlock {
        mutex: LoweredLocalId,
    },
    /// Replace the whole guarded value through a held guard. A guard binding is
    /// an alias of its mutex local, so assigning to it looks exactly like
    /// initialising the mutex -- and initialising takes the lock, which a held
    /// guard already owns. Writing through the guard is the only safe form.
    StoreMutexValue {
        mutex: LoweredLocalId,
        value: LoweredLocalId,
    },
    OptionalHasValue {
        operand: LoweredLocalId,
    },
    IntrinsicCall {
        intrinsic: IntrinsicId,
        args: Vec<LoweredLocalId>,
    },
    RuntimeHook {
        intrinsic: IntrinsicId,
        args: Vec<LoweredLocalId>,
        /// Set when the hook reports through the error channel rather than
        /// always producing a value, which makes its result local a
        /// `FolRecover` exactly as a fallible call does.
        error_type: Option<LoweredTypeId>,
    },
    LengthOf {
        operand: LoweredLocalId,
    },
    /// `.type_name(x)` and `.size_of(x)`. Neither carries a `LoweredTypeId`:
    /// the backend reads the operand local's type instead, which is what makes
    /// them correct after monomorphization — `instantiate_template` substitutes
    /// every local's type, so a templated copy sees its concrete type with no
    /// arm needed in `mono.rs`. Baking the answer in at lowering time would
    /// freeze the generic parameter's spelling instead.
    TypeNameOf {
        operand: LoweredLocalId,
    },
    SizeOfValue {
        operand: LoweredLocalId,
    },
    ConstructRecord {
        type_id: LoweredTypeId,
        fields: Vec<(String, LoweredLocalId)>,
    },
    ConstructEntry {
        type_id: LoweredTypeId,
        variant: String,
        payload: Option<LoweredLocalId>,
    },
    ConstructLinear {
        kind: LoweredLinearKind,
        type_id: LoweredTypeId,
        elements: Vec<LoweredLocalId>,
    },
    ConstructSet {
        type_id: LoweredTypeId,
        members: Vec<LoweredLocalId>,
    },
    ConstructMap {
        type_id: LoweredTypeId,
        entries: Vec<(LoweredLocalId, LoweredLocalId)>,
    },
    /// A `rel[...]` literal: one value per column for each tuple.
    ConstructRelation {
        type_id: LoweredTypeId,
        tuples: Vec<Vec<LoweredLocalId>>,
    },
    /// `.add`, `.remove`, `.has`, or `.len` on a relation binding's own local
    /// (or a field of it), like `ContainerMutate`.
    RelationOp {
        base: LoweredLocalId,
        field: Option<String>,
        op: RelationOp,
        values: Vec<LoweredLocalId>,
    },
    /// A relation query, `r(args)`. `args` holds the bound column values in
    /// column order; bit `c` of `free_mask` marks column `c` as `_`. Fully
    /// bound it yields `bol`, one free column `set[T]`, several `rel[...]`.
    Query(Box<LoweredQuery>),
    ConstructOptional {
        type_id: LoweredTypeId,
        value: Option<LoweredLocalId>,
    },
    ConstructOwned {
        type_id: LoweredTypeId,
        value: LoweredLocalId,
    },
    ConsumeOwned {
        value: LoweredLocalId,
    },
    ConstructBorrow {
        type_id: LoweredTypeId,
        owner: LoweredLocalId,
        path: Vec<LoweredPlaceProj>,
        mutable: bool,
    },
    ReadBorrow {
        borrow: LoweredLocalId,
    },
    ConstructPointer {
        type_id: LoweredTypeId,
        value: LoweredLocalId,
        shared: bool,
    },
    /// `[weak]shared`: downgrade a shared pointer to a weak handle
    /// (`std::rc::Rc::downgrade`).
    WeakDowngrade {
        type_id: LoweredTypeId,
        pointer: LoweredLocalId,
    },
    /// `[upg]weak`: upgrade a weak handle to an optional shared pointer
    /// (`std::rc::Weak::upgrade`).
    WeakUpgrade {
        type_id: LoweredTypeId,
        pointer: LoweredLocalId,
    },
    DerefPointer {
        pointer: LoweredLocalId,
        /// True when dereferencing transfers a move-only pointee out of its
        /// unique pointer. False is an observational, clone-safe read.
        consuming: bool,
    },
    StoreDeref {
        pointer: LoweredLocalId,
        value: LoweredLocalId,
    },
    GiveBackBorrow {
        borrow: LoweredLocalId,
    },
    ConstructError {
        type_id: LoweredTypeId,
        value: Option<LoweredLocalId>,
    },
    FieldAccess {
        base: LoweredLocalId,
        field: String,
    },
    /// Run a `fin` element's finalizer for every value a container holds, at
    /// scope exit. A record field can be named and called directly; a container
    /// holds a runtime number of values, so releasing them needs iteration the
    /// rest of the instruction set does not express.
    FinalizeEach {
        container: LoweredLocalId,
        /// The index of the first element to finalize, for `vec` alone.
        start: Option<LoweredLocalId>,
        callee: LoweredRoutineId,
        secondary_callee: Option<LoweredRoutineId>,
        form: FinalizeEachForm,
    },
    IndexAccess {
        container: LoweredLocalId,
        index: LoweredLocalId,
    },
    SliceAccess {
        container: LoweredLocalId,
        start: LoweredLocalId,
        end: LoweredLocalId,
    },
    Cast {
        operand: LoweredLocalId,
        target_type: LoweredTypeId,
    },
    UnwrapShell {
        operand: LoweredLocalId,
    },
    BinaryOp {
        op: LoweredBinaryOp,
        left: LoweredLocalId,
        right: LoweredLocalId,
    },
    UnaryOp {
        op: LoweredUnaryOp,
        operand: LoweredLocalId,
    },
    RoutineRef {
        routine: LoweredRoutineId,
    },
    /// A first-class routine value with a captured environment: wraps
    /// `routine` (whose leading parameters are the captures) together with the
    /// materialized `env` values into a callable that re-supplies them on
    /// every invocation.
    ClosureRef {
        routine: LoweredRoutineId,
        env: Vec<LoweredLocalId>,
    },
    CallIndirect {
        callee: LoweredLocalId,
        args: Vec<LoweredLocalId>,
        error_type: Option<LoweredTypeId>,
    },
    /// A method call on a constrained generic parameter. The concrete callee
    /// is resolved during monomorphization (args[0] is the root of the
    /// receiver's place); this variant must never survive into backend emission.
    ConstraintCall {
        receiver: Box<ConstraintReceiver>,
        args: Vec<LoweredLocalId>,
        error_type: Option<LoweredTypeId>,
        default_callee: Option<LoweredRoutineId>,
    },
}

/// The receiver of a call through a constraint, before it is known whether the
/// callee borrows it or takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstraintReceiver {
    pub method: String,
    /// The way to the receiver inside the first argument of the call.
    pub path: Vec<LoweredPlaceProj>,
    pub type_id: LoweredTypeId,
    /// Whether the place may be lent to a routine that changes it.
    pub mutable: bool,
    /// Where the payload lies that the first argument looks at.
    pub payload: Option<PayloadPlace>,
    /// The receiver as the program writes it, when it names a place.
    pub name: Option<String>,
    /// The type parameter of the receiver.
    pub parameter: String,
    pub origin: Option<SyntaxOrigin>,
}

/// Where the payload lies that an arm of a `when` looks at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadPlace {
    pub owner: LoweredLocalId,
    /// The fields that lead to the shell inside `owner`.
    pub fields: Vec<String>,
    /// The type of the shell; without one, `owner` is the payload itself.
    pub shell: Option<LoweredTypeId>,
}

/// The source line that code was lowered from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourcePlace {
    pub file: std::sync::Arc<str>,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredInstr {
    pub id: LoweredInstrId,
    pub result: Option<LoweredLocalId>,
    pub kind: LoweredInstrKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoweredSwitchCase {
    Int(i64),
    EntryVariant {
        variant: String,
        payload_binding: Option<LoweredLocalId>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoweredTerminator {
    Jump {
        target: LoweredBlockId,
    },
    Branch {
        condition: LoweredLocalId,
        then_block: LoweredBlockId,
        else_block: LoweredBlockId,
    },
    Switch {
        scrutinee: LoweredLocalId,
        cases: Vec<(LoweredSwitchCase, LoweredBlockId)>,
        default: Option<LoweredBlockId>,
    },
    Return {
        value: Option<LoweredLocalId>,
    },
    Report {
        value: Option<LoweredLocalId>,
    },
    Panic {
        value: Option<LoweredLocalId>,
        place: Option<SourcePlace>,
    },
    Unreachable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredBlock {
    pub id: LoweredBlockId,
    pub instructions: Vec<LoweredInstrId>,
    pub terminator: Option<LoweredTerminator>,
}

impl LoweredBlock {
    pub fn is_terminated(&self) -> bool {
        self.terminator.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredAsmArm {
    pub arch: String,
    pub features: Vec<String>,
    pub body: String,
    pub body_line: usize,
    pub body_col: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredAsmSpec {
    pub link_symbol: String,
    pub abi: Option<String>,
    pub allow_unsaved: bool,
    pub inline_hint: bool,
    pub param_names: Vec<String>,
    pub arms: Vec<LoweredAsmArm>,
    pub layout_consts: BTreeMap<String, i64>,
    pub has_fallback: bool,
    pub external_file: Option<String>,
}

/// Why an instruction runs without a check for a fault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Witness {
    /// The theorem that proves its routine to end without a fault.
    Theorem(std::sync::Arc<str>),
    /// The bounds of the loop around it.
    Loop,
}

impl std::fmt::Display for Witness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Theorem(path) => write!(f, "theorem {path}"),
            Self::Loop => f.write_str("the bounds of its loop"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredRoutine {
    pub id: LoweredRoutineId,
    pub name: String,
    pub symbol_id: Option<SymbolId>,
    pub source_unit_id: Option<SourceUnitId>,
    pub signature: Option<LoweredTypeId>,
    pub receiver_type: Option<LoweredTypeId>,
    /// The linear fields of an owned linear receiver, which the routine gives
    /// up without a finalizer, as it does the receiver itself.
    pub linear_receiver: Option<BTreeSet<String>>,
    pub params: Vec<LoweredLocalId>,
    pub mutex_params: BTreeSet<LoweredLocalId>,
    pub local_symbols: BTreeMap<SymbolId, LoweredLocalId>,
    pub locals: IdTable<LoweredLocalId, LoweredLocal>,
    pub blocks: IdTable<LoweredBlockId, LoweredBlock>,
    pub instructions: IdTable<LoweredInstrId, LoweredInstr>,
    pub entry_block: LoweredBlockId,
    pub body_result: Option<LoweredLocalId>,
    /// The header block of each source `loop`, keyed by the loop's syntax node.
    pub loop_headers: Vec<(fol_parser::ast::SyntaxNodeId, LoweredBlockId)>,
    /// Capability bounds declared on this routine's generic parameters, keyed by
    /// the parameter name the backend renders. Only capabilities with a Rust
    /// equivalent become emitted trait bounds; the rest stay FOL-side
    /// obligations checked at the call site.
    pub generic_bounds: BTreeMap<String, BTreeSet<String>>,
    /// The instructions that run without a check for a fault, with the reason.
    pub proven_safe_instrs: BTreeMap<LoweredInstrId, Witness>,
    /// The source places of the instructions, by their ids.
    places: Vec<Option<SourcePlace>>,
    /// Native assembly specification when this routine is declared with `asm`; bypasses Rust codegen.
    pub asm_spec: Option<LoweredAsmSpec>,
    /// The values that the source releases with `[fin]`.
    pub released: BTreeSet<LoweredLocalId>,
    pub origins: RoutineOrigins,
    /// Whether the routine is declared `[exp]`.
    pub exported: bool,
    /// What the routine promises never to do.
    pub promises: BTreeSet<Promise>,
    /// Whether the source has a body that the parser left out.
    pub body_left_out: bool,
    /// Where the routine is declared.
    pub declared_at: Option<fol_parser::ast::SyntaxOrigin>,
    /// What the routine is, or nothing for a copy made for a proof.
    pub key: Option<RoutineKey>,
    recoverable_locals: RecoverableLocals,
}

/// Where a generic routine and the bindings in its locals are declared.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RoutineOrigins {
    pub routine: Option<fol_parser::ast::SyntaxOrigin>,
    pub locals: BTreeMap<LoweredLocalId, fol_parser::ast::SyntaxOrigin>,
}

/// The error type of each local holding a still-wrapped recoverable result,
/// derived from a routine's instructions on first use. A clone starts empty and
/// equality ignores it.
#[derive(Debug, Default)]
struct RecoverableLocals(std::sync::OnceLock<BTreeMap<LoweredLocalId, LoweredTypeId>>);

impl Clone for RecoverableLocals {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for RecoverableLocals {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for RecoverableLocals {}

impl LoweredRoutine {
    pub fn new(id: LoweredRoutineId, name: impl Into<String>, entry_block: LoweredBlockId) -> Self {
        Self {
            id,
            name: name.into(),
            symbol_id: None,
            source_unit_id: None,
            signature: None,
            receiver_type: None,
            linear_receiver: None,
            params: Vec::new(),
            mutex_params: BTreeSet::new(),
            local_symbols: BTreeMap::new(),
            locals: IdTable::new(),
            blocks: IdTable::new(),
            instructions: IdTable::new(),
            entry_block,
            body_result: None,
            loop_headers: Vec::new(),
            generic_bounds: BTreeMap::new(),
            proven_safe_instrs: BTreeMap::new(),
            places: Vec::new(),
            asm_spec: None,
            released: BTreeSet::new(),
            origins: RoutineOrigins::default(),
            exported: false,
            promises: BTreeSet::new(),
            body_left_out: false,
            declared_at: None,
            key: None,
            recoverable_locals: RecoverableLocals::default(),
        }
    }

    /// The source place an instruction was lowered from.
    pub fn place(&self, instr: LoweredInstrId) -> Option<&SourcePlace> {
        self.places.get(instr.0)?.as_ref()
    }

    pub fn set_place(&mut self, instr: LoweredInstrId, place: Option<SourcePlace>) {
        if self.places.len() <= instr.0 {
            if place.is_none() {
                return;
            }
            self.places.resize(instr.0 + 1, None);
        }
        self.places[instr.0] = place;
    }

    /// Replaces the places of all instructions, in the order of their ids.
    pub fn set_places(&mut self, places: Vec<Option<SourcePlace>>) {
        self.places = places;
    }

    /// The error type `local_id` carries when it holds a still-wrapped
    /// recoverable result: set by the call that produced it, or reached through
    /// the `StoreLocal` joins a chained fallback writes. Derived once per
    /// routine, after which the routine's instructions must not change.
    pub fn recoverable_error_type(&self, local_id: LoweredLocalId) -> Option<LoweredTypeId> {
        self.recoverable_locals
            .0
            .get_or_init(|| self.derive_recoverable_locals())
            .get(&local_id)
            .copied()
    }

    fn derive_recoverable_locals(&self) -> BTreeMap<LoweredLocalId, LoweredTypeId> {
        let mut found = BTreeMap::new();
        let mut joins = Vec::new();
        for instr in self.instructions.iter() {
            match &instr.kind {
                LoweredInstrKind::Call { error_type, .. }
                | LoweredInstrKind::CallIndirect { error_type, .. }
                | LoweredInstrKind::AwaitEventual { error_type, .. }
                | LoweredInstrKind::RuntimeHook { error_type, .. } => {
                    if let (Some(result), Some(error_type)) = (instr.result, *error_type) {
                        found.entry(result).or_insert(error_type);
                    }
                }
                LoweredInstrKind::ForeignCall(fc) => {
                    if let (Some(result), Some(error_type)) = (instr.result, fc.error_type) {
                        found.entry(result).or_insert(error_type);
                    }
                }
                LoweredInstrKind::StoreLocal { local, value } => joins.push((*local, *value)),
                _ => {}
            }
        }
        // A join's source may itself be a join, in any instruction order.
        let mut changed = true;
        while changed {
            changed = false;
            for (local, value) in &joins {
                if found.contains_key(local) {
                    continue;
                }
                if let Some(error_type) = found.get(value).copied() {
                    found.insert(*local, error_type);
                    changed = true;
                }
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::{
        LoweredBlock, LoweredInstr, LoweredInstrKind, LoweredLocal, LoweredOperand, LoweredRoutine,
        LoweredTerminator,
    };
    use crate::ids::{LoweredBlockId, LoweredInstrId, LoweredLocalId, LoweredRoutineId};

    #[test]
    fn lowered_routine_shell_keeps_entry_block_and_named_locals() {
        let mut routine = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        let local_id = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: None,
            name: Some("tmp".to_string()),
        });

        assert_eq!(routine.entry_block, LoweredBlockId(0));
        assert_eq!(local_id, LoweredLocalId(0));
        assert_eq!(
            routine
                .locals
                .get(local_id)
                .and_then(|local| local.name.as_deref()),
            Some("tmp")
        );
    }

    #[test]
    fn lowered_blocks_and_terminators_form_a_control_shell() {
        let block = LoweredBlock {
            id: LoweredBlockId(1),
            instructions: vec![LoweredInstrId(0)],
            terminator: Some(LoweredTerminator::Return {
                value: Some(LoweredLocalId(0)),
            }),
        };
        let instr = LoweredInstr {
            id: LoweredInstrId(0),
            result: Some(LoweredLocalId(0)),
            kind: LoweredInstrKind::Const(LoweredOperand::Int(42)),
        };

        assert_eq!(block.id, LoweredBlockId(1));
        assert_eq!(block.instructions, vec![LoweredInstrId(0)]);
        assert!(block.is_terminated());
        assert_eq!(instr.result, Some(LoweredLocalId(0)));
    }

    #[test]
    fn lowered_blocks_report_missing_terminators_explicitly() {
        let block = LoweredBlock {
            id: LoweredBlockId(2),
            instructions: Vec::new(),
            terminator: None,
        };

        assert!(!block.is_terminated());
    }
}
