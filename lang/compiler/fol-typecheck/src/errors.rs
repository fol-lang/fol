use fol_diagnostics::{
    Diagnostic, DiagnosticCode, DiagnosticLocation, ToDiagnostic, ToDiagnosticLocation,
};
use fol_parser::ast::SyntaxOrigin;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypecheckErrorKind {
    InvalidInput,
    Unsupported,
    IncompatibleType,
    Internal,
    ScopeResolutionFailed,
    TypeImportFailed,
    SymbolTableCorrupted,
    UnsupportedSyntax,
    /// A `fun` body performs an effect, which only a `pro` may.
    Effect,
    Ownership,
    OwnerBorrowed,
    BorrowConflict,
    BorrowMutability,
    BorrowReturned,
    Uninitialized,
    /// Q1001: a clause variable no positive goal binds.
    LogicUnsafeVariable,
    /// Q1002: negation inside a recursive component.
    LogicNegationCycle,
    /// Q1003: a computed value reaches a recursive head or goal.
    LogicValueInvention,
    /// Q1004: a relation parameter changes inside a recursive component.
    LogicParamChanged,
    /// Q1005: a goal or query passes the wrong number of arguments.
    LogicArity,
    /// Q1006: a relation column type is not an ordered scalar.
    LogicUnorderedColumn,
    /// Q1007: a construct outside the Datalog subset of an exec `log`.
    LogicOutsideDatalog,
    /// Exec code names a ghost or proof declaration.
    GhostInExec,
    /// Assembly syntax, encoding, or ABI diagnostic from `asma`.
    AsmDiagnostic,
    /// Stands for errors that the typed program already holds.
    Reported,
}

impl TypecheckErrorKind {
    pub fn diagnostic_code(self) -> DiagnosticCode {
        match self {
            Self::InvalidInput => DiagnosticCode::new("T1001"),
            Self::Unsupported => DiagnosticCode::new("T1002"),
            Self::IncompatibleType => DiagnosticCode::new("T1003"),
            Self::Internal | Self::Reported => DiagnosticCode::new("T1099"),
            Self::ScopeResolutionFailed => DiagnosticCode::new("T1004"),
            Self::TypeImportFailed => DiagnosticCode::new("T1005"),
            Self::SymbolTableCorrupted => DiagnosticCode::new("T1006"),
            Self::UnsupportedSyntax => DiagnosticCode::new("T1007"),
            Self::Effect => DiagnosticCode::new("T1008"),
            Self::LogicUnsafeVariable => DiagnosticCode::new("Q1001"),
            Self::LogicNegationCycle => DiagnosticCode::new("Q1002"),
            Self::LogicValueInvention => DiagnosticCode::new("Q1003"),
            Self::LogicParamChanged => DiagnosticCode::new("Q1004"),
            Self::LogicArity => DiagnosticCode::new("Q1005"),
            Self::LogicUnorderedColumn => DiagnosticCode::new("Q1006"),
            Self::LogicOutsideDatalog => DiagnosticCode::new("Q1007"),
            Self::GhostInExec => DiagnosticCode::new("V1001"),
            Self::AsmDiagnostic => DiagnosticCode::new("M1001"),
            Self::Ownership => DiagnosticCode::new("O1001"),
            Self::OwnerBorrowed => DiagnosticCode::new("O2001"),
            Self::BorrowConflict => DiagnosticCode::new("O2002"),
            Self::BorrowMutability => DiagnosticCode::new("O2003"),
            Self::BorrowReturned => DiagnosticCode::new("O2004"),
            Self::Uninitialized => DiagnosticCode::new("O2005"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypecheckError {
    kind: TypecheckErrorKind,
    custom_code: [u8; 7],
    message: String,
    origin: Option<SyntaxOrigin>,
    /// Notes, and labels at other places where there is an origin.
    details: Vec<(Option<SyntaxOrigin>, String)>,
}

impl TypecheckError {
    pub fn new(kind: TypecheckErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            custom_code: [0; 7],
            message: message.into(),
            origin: None,
            details: Vec::new(),
        }
    }

    pub fn with_origin(
        kind: TypecheckErrorKind,
        message: impl Into<String>,
        origin: SyntaxOrigin,
    ) -> Self {
        Self {
            kind,
            custom_code: [0; 7],
            message: message.into(),
            origin: Some(origin),
            details: Vec::new(),
        }
    }

    /// The result of a construct whose errors were reported on their own.
    pub(crate) fn reported() -> Self {
        Self::new(
            TypecheckErrorKind::Reported,
            "the errors of this construct were reported",
        )
    }

    /// Adds an ending to the message.
    pub(crate) fn with_ending(mut self, ending: &str) -> Self {
        self.message = format!("{}{ending}", self.message);
        self
    }

    pub fn with_code(mut self, code: impl AsRef<str>) -> Self {
        let bytes = code.as_ref().as_bytes();
        let len = bytes.len().min(self.custom_code.len());
        self.custom_code = [0; 7];
        self.custom_code[..len].copy_from_slice(&bytes[..len]);
        self
    }

    fn custom_code_str(&self) -> Option<&str> {
        let len = self
            .custom_code
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.custom_code.len());
        if len == 0 {
            None
        } else {
            std::str::from_utf8(&self.custom_code[..len]).ok()
        }
    }

    pub fn kind(&self) -> TypecheckErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn origin(&self) -> Option<&SyntaxOrigin> {
        self.origin.as_ref()
    }

    pub fn with_fallback_origin(mut self, origin: SyntaxOrigin) -> Self {
        if self.origin.is_none() {
            self.origin = Some(origin);
        }
        self
    }

    pub fn diagnostic_location(&self) -> Option<DiagnosticLocation> {
        self.origin.as_ref().map(|origin| DiagnosticLocation {
            file: origin.file.as_deref().map(str::to_string),
            line: origin.line,
            column: origin.column,
            length: Some(origin.length),
        })
    }

    pub fn with_related_origin(mut self, origin: SyntaxOrigin, message: impl Into<String>) -> Self {
        self.details.push((Some(origin), message.into()));
        self
    }

    /// Adds a note, which is shown apart from the message.
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.details.push((None, note.into()));
        self
    }
}

impl std::fmt::Display for TypecheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for TypecheckError {}

impl ToDiagnosticLocation for TypecheckError {
    fn to_diagnostic_location(&self, file: Option<String>) -> DiagnosticLocation {
        if let Some(origin) = &self.origin {
            DiagnosticLocation {
                file: file.or_else(|| origin.file.as_deref().map(str::to_string)),
                line: origin.line,
                column: origin.column,
                length: Some(origin.length),
            }
        } else {
            DiagnosticLocation {
                file,
                line: 1,
                column: 1,
                length: None,
            }
        }
    }
}

impl ToDiagnostic for TypecheckError {
    fn to_diagnostic(&self) -> Diagnostic {
        let code = self
            .custom_code_str()
            .map(DiagnosticCode::new)
            .unwrap_or_else(|| self.kind.diagnostic_code());
        let mut diagnostic = Diagnostic::error(code, self.to_string());
        if let Some(location) = self.diagnostic_location() {
            diagnostic = diagnostic.with_primary_label(location);
        }
        for (origin, message) in &self.details {
            let Some(origin) = origin else {
                diagnostic = diagnostic.with_note(message.clone());
                continue;
            };
            diagnostic = diagnostic.with_secondary_label(
                DiagnosticLocation {
                    file: origin.file.as_deref().map(str::to_string),
                    line: origin.line,
                    column: origin.column,
                    length: Some(origin.length),
                },
                message.clone(),
            );
        }
        diagnostic
    }
}
