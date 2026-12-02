#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IntrinsicId(usize);

impl IntrinsicId {
    pub const fn new(index: usize) -> Self {
        Self(index)
    }

    pub const fn index(self) -> usize {
        self.0
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum IntrinsicCategory {
    Comparison,
    Boolean,
    Conversion,
    Query,
    Diagnostic,
    /// Terminal, clock, environment, process, and filesystem access.
    Host,
    Recoverable,
    Memory,
    Pointer,
    Arithmetic,
    Bitwise,
    Introspection,
    NativeAbi,
    Device,
}

impl IntrinsicCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Comparison => "comparison",
            Self::Boolean => "boolean",
            Self::Conversion => "conversion",
            Self::Query => "query",
            Self::Diagnostic => "diagnostic",
            Self::Host => "host",
            Self::Recoverable => "recoverable",
            Self::Memory => "memory",
            Self::Pointer => "pointer",
            Self::Arithmetic => "arithmetic",
            Self::Bitwise => "bitwise",
            Self::Introspection => "introspection",
            Self::NativeAbi => "native-abi",
            Self::Device => "device",
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum IntrinsicSurface {
    DotRootCall,
    KeywordCall,
    Postfix,
}

impl IntrinsicSurface {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DotRootCall => "dot-root-call",
            Self::KeywordCall => "keyword-call",
            Self::Postfix => "postfix",
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum IntrinsicBackendRole {
    PureOp,
    ControlEffect,
    RuntimeHook,
    TargetHelper,
}

impl IntrinsicBackendRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PureOp => "pure-op",
            Self::ControlEffect => "control-effect",
            Self::RuntimeHook => "runtime-hook",
            Self::TargetHelper => "target-helper",
        }
    }
}
