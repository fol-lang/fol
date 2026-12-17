#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DiagnosticCode(String);
fol_json::json_struct! {
    #[transparent]
    DiagnosticCode(_)
}

impl DiagnosticCode {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn unknown() -> Self {
        Self::new("EUNKNOWN")
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for DiagnosticCode {
    fn default() -> Self {
        Self::unknown()
    }
}

impl std::fmt::Display for DiagnosticCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for DiagnosticCode {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for DiagnosticCode {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}
