use fol_json::{FromJson, Reader, ToJson, Writer};

use crate::DiagnosticCode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticLocation {
    pub file: Option<String>,
    pub line: usize,
    pub column: usize,
    pub length: Option<usize>,
}
fol_json::json_struct! {
    DiagnosticLocation {
        file: "file",
        line: "line",
        column: "column",
        length: "length",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}
fol_json::json_enum! {
    Severity {
        Error: "Error",
        Warning: "Warning",
        Info: "Info",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagnosticLabelKind {
    Primary,
    Secondary,
}
fol_json::json_enum! {
    DiagnosticLabelKind {
        Primary: "Primary",
        Secondary: "Secondary",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticLabel {
    pub kind: DiagnosticLabelKind,
    pub location: DiagnosticLocation,
    pub message: Option<String>,
}
fol_json::json_struct! {
    DiagnosticLabel {
        kind: "kind",
        location: "location",
        message: "message" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticSuggestion {
    pub message: String,
    pub replacement: Option<String>,
    pub location: Option<DiagnosticLocation>,
}
fol_json::json_struct! {
    DiagnosticSuggestion {
        message: "message",
        replacement: "replacement" [default, skip_if = Option::is_none],
        location: "location" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: DiagnosticCode,
    pub message: String,
    pub labels: Vec<DiagnosticLabel>,
    pub notes: Vec<String>,
    pub helps: Vec<String>,
    pub suggestions: Vec<DiagnosticSuggestion>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiagnosticWire {
    severity: Severity,
    code: DiagnosticCode,
    message: String,
    location: Option<DiagnosticLocation>,
    help: Option<String>,
    labels: Vec<DiagnosticLabel>,
    notes: Vec<String>,
    helps: Vec<String>,
    suggestions: Vec<DiagnosticSuggestion>,
}
fol_json::json_struct! {
    DiagnosticWire {
        severity: "severity",
        code: "code",
        message: "message",
        location: "location" [default, skip_if = Option::is_none],
        help: "help" [default, skip_if = Option::is_none],
        labels: "labels" [default, skip_if = Vec::is_empty],
        notes: "notes" [default, skip_if = Vec::is_empty],
        helps: "helps" [default, skip_if = Vec::is_empty],
        suggestions: "suggestions" [default, skip_if = Vec::is_empty],
    }
}

impl Diagnostic {
    pub fn new(
        severity: Severity,
        code: impl Into<DiagnosticCode>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            severity,
            code: code.into(),
            message: message.into(),
            labels: Vec::new(),
            notes: Vec::new(),
            helps: Vec::new(),
            suggestions: Vec::new(),
        }
    }

    pub fn error(code: impl Into<DiagnosticCode>, message: impl Into<String>) -> Self {
        Self::new(Severity::Error, code, message)
    }

    pub fn warning(code: impl Into<DiagnosticCode>, message: impl Into<String>) -> Self {
        Self::new(Severity::Warning, code, message)
    }

    pub fn info(code: impl Into<DiagnosticCode>, message: impl Into<String>) -> Self {
        Self::new(Severity::Info, code, message)
    }

    pub fn from_message(
        message: impl Into<String>,
        severity: Severity,
        location: Option<DiagnosticLocation>,
    ) -> Self {
        let mut diagnostic = Self::new(severity, DiagnosticCode::unknown(), message);
        if let Some(location) = location {
            diagnostic.labels.push(DiagnosticLabel {
                kind: DiagnosticLabelKind::Primary,
                location,
                message: None,
            });
        }
        diagnostic
    }

    pub fn with_primary_label(mut self, location: DiagnosticLocation) -> Self {
        self.labels.push(DiagnosticLabel {
            kind: DiagnosticLabelKind::Primary,
            location,
            message: None,
        });
        self
    }

    pub fn with_optional_primary_label(mut self, location: Option<DiagnosticLocation>) -> Self {
        if let Some(location) = location {
            self = self.with_primary_label(location);
        }
        self
    }

    pub fn with_secondary_label(
        mut self,
        location: DiagnosticLocation,
        message: impl Into<String>,
    ) -> Self {
        self.labels.push(DiagnosticLabel {
            kind: DiagnosticLabelKind::Secondary,
            location,
            message: Some(message.into()),
        });
        self
    }

    pub fn with_optional_secondary_label(
        mut self,
        location: Option<DiagnosticLocation>,
        message: impl Into<String>,
    ) -> Self {
        if let Some(location) = location {
            self = self.with_secondary_label(location, message);
        }
        self
    }

    pub fn with_primary_label_message(
        mut self,
        location: DiagnosticLocation,
        message: impl Into<String>,
    ) -> Self {
        self.labels.push(DiagnosticLabel {
            kind: DiagnosticLabelKind::Primary,
            location,
            message: Some(message.into()),
        });
        self
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    pub fn with_note_if(mut self, condition: bool, note: impl Into<String>) -> Self {
        if condition {
            self = self.with_note(note);
        }
        self
    }

    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.helps.push(help.into());
        self
    }

    pub fn with_help_if(mut self, condition: bool, help: impl Into<String>) -> Self {
        if condition {
            self = self.with_help(help);
        }
        self
    }

    pub fn with_suggestion(mut self, suggestion: DiagnosticSuggestion) -> Self {
        self.suggestions.push(suggestion);
        self
    }

    pub fn with_suggestion_if(mut self, condition: bool, suggestion: DiagnosticSuggestion) -> Self {
        if condition {
            self = self.with_suggestion(suggestion);
        }
        self
    }

    pub fn primary_label(&self) -> Option<&DiagnosticLabel> {
        self.labels
            .iter()
            .find(|label| label.kind == DiagnosticLabelKind::Primary)
    }

    pub fn primary_location(&self) -> Option<&DiagnosticLocation> {
        self.primary_label().map(|label| &label.location)
    }

    pub fn first_help(&self) -> Option<&str> {
        self.helps.first().map(|help| help.as_str())
    }
}

impl ToJson for Diagnostic {
    fn to_json(&self, out: &mut Writer) {
        let mut state = out.begin_object();
        out.field(&mut state, "severity", &self.severity);
        out.field(&mut state, "code", &self.code);
        out.field(&mut state, "message", &self.message);
        out.field(&mut state, "location", &self.primary_location());
        out.field(&mut state, "help", &self.first_help());
        out.field(&mut state, "labels", &self.labels);
        out.field(&mut state, "notes", &self.notes);
        out.field(&mut state, "helps", &self.helps);
        out.field(&mut state, "suggestions", &self.suggestions);
        out.end_object(state);
    }
}

impl FromJson for Diagnostic {
    fn from_json(input: &mut Reader<'_>) -> fol_json::Result<Self> {
        let wire = DiagnosticWire::from_json(input)?;
        let mut diagnostic = Diagnostic::new(wire.severity, wire.code, wire.message);
        diagnostic.labels = wire.labels;
        if diagnostic.labels.is_empty() {
            if let Some(location) = wire.location {
                diagnostic.labels.push(DiagnosticLabel {
                    kind: DiagnosticLabelKind::Primary,
                    location,
                    message: None,
                });
            }
        }
        diagnostic.notes = wire.notes;
        diagnostic.helps = wire.helps;
        if diagnostic.helps.is_empty() {
            if let Some(help) = wire.help {
                diagnostic.helps.push(help);
            }
        }
        diagnostic.suggestions = wire.suggestions;
        Ok(diagnostic)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticReport {
    pub diagnostics: Vec<Diagnostic>,
    pub error_count: usize,
    pub warning_count: usize,
}
fol_json::json_struct! {
    DiagnosticReport {
        diagnostics: "diagnostics",
        error_count: "error_count",
        warning_count: "warning_count",
    }
}
