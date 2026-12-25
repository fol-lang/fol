// FOL Diagnostics - Error formatting and output
mod codes;
mod explain;
mod foreign;
pub mod lsp;
mod model;
mod render_human;
mod render_json;
pub mod source;

pub use codes::DiagnosticCode;
pub use explain::{explanation, family_for_code, registered_codes, Explanation};
pub use foreign::{foreign_name_advice, foreign_word_advice};
pub use model::{
    Diagnostic, DiagnosticLabel, DiagnosticLabelKind, DiagnosticLocation, DiagnosticReport,
    DiagnosticSuggestion, Severity,
};

pub trait ToDiagnostic {
    fn to_diagnostic(&self) -> Diagnostic;
}

/// A diagnostic is trivially convertible to itself, so already-built
/// diagnostics can flow through the same `ToDiagnostic`-based plumbing.
impl ToDiagnostic for Diagnostic {
    fn to_diagnostic(&self) -> Diagnostic {
        self.clone()
    }
}

/// Output format for diagnostics
#[derive(Debug, Clone, PartialEq)]
pub enum OutputFormat {
    Human,
    Json,
}

impl DiagnosticReport {
    pub fn new() -> Self {
        Self {
            diagnostics: Vec::new(),
            error_count: 0,
            warning_count: 0,
        }
    }

    pub fn add_diagnostic(&mut self, diagnostic: Diagnostic) {
        if self.diagnostics.last() == Some(&diagnostic) {
            return;
        }

        match diagnostic.severity {
            Severity::Error => self.error_count += 1,
            Severity::Warning => self.warning_count += 1,
            Severity::Info => {}
        }

        if self.diagnostics.len() < 50 {
            self.diagnostics.push(diagnostic);
            return;
        }

        if diagnostic.severity == Severity::Error {
            if let Some(pos) = self
                .diagnostics
                .iter()
                .rposition(|existing| existing.severity != Severity::Error)
            {
                self.diagnostics.remove(pos);
                self.diagnostics.push(diagnostic);
            }
        }
    }

    pub fn is_truncated(&self) -> bool {
        let displayed_errors = self
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Error)
            .count();
        let displayed_warnings = self
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Warning)
            .count();
        self.error_count > displayed_errors || self.warning_count > displayed_warnings
    }

    pub fn add_from<T: ToDiagnostic>(&mut self, producer: &T) {
        self.add_diagnostic(producer.to_diagnostic());
    }

    pub fn add_error(&mut self, message: impl Into<String>, location: Option<DiagnosticLocation>) {
        let diagnostic = Diagnostic::from_message(message, Severity::Error, location);
        self.add_diagnostic(diagnostic);
    }

    pub fn add_warning(
        &mut self,
        message: impl Into<String>,
        location: Option<DiagnosticLocation>,
    ) {
        let diagnostic = Diagnostic::from_message(message, Severity::Warning, location);
        self.add_diagnostic(diagnostic);
    }

    pub fn add_info(&mut self, message: impl Into<String>, location: Option<DiagnosticLocation>) {
        let diagnostic = Diagnostic::from_message(message, Severity::Info, location);
        self.add_diagnostic(diagnostic);
    }

    pub fn add_coded_error(
        &mut self,
        code: impl Into<DiagnosticCode>,
        message: impl Into<String>,
        location: Option<DiagnosticLocation>,
    ) {
        let mut diagnostic = Diagnostic::error(code, message);
        if let Some(location) = location {
            diagnostic = diagnostic.with_primary_label(location);
        }
        self.add_diagnostic(diagnostic);
    }

    pub fn add_coded_info(
        &mut self,
        code: impl Into<DiagnosticCode>,
        message: impl Into<String>,
        location: Option<DiagnosticLocation>,
    ) {
        let mut diagnostic = Diagnostic::info(code, message);
        if let Some(location) = location {
            diagnostic = diagnostic.with_primary_label(location);
        }
        self.add_diagnostic(diagnostic);
    }

    pub fn has_errors(&self) -> bool {
        self.error_count > 0
    }

    /// Output the report in the specified format
    pub fn output(&self, format: OutputFormat) -> String {
        match format {
            OutputFormat::Json => render_json::render_report(self),
            OutputFormat::Human => render_human::render_report(self),
        }
    }
}

impl Default for DiagnosticReport {
    fn default() -> Self {
        Self::new()
    }
}

/// Helper trait to convert locations to diagnostic locations
pub trait ToDiagnosticLocation {
    fn to_diagnostic_location(&self, file: Option<String>) -> DiagnosticLocation;
}

impl DiagnosticLocation {}

/// Trait to abstract over point::Location without importing fol-lexer
pub trait PointLocationLike {
    fn get_file_path(&self) -> Option<String>;
    fn get_row(&self) -> usize;
    fn get_col(&self) -> usize;
    fn get_len(&self) -> usize;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_diagnostic_report_json() {
        let mut report = DiagnosticReport::new();
        report.add_error("Test error", None);

        let json = report.output(OutputFormat::Json);
        assert!(json.contains("Test error"));
        assert!(json.contains("error_count"));
    }

    #[test]
    fn test_diagnostic_report_human() {
        let mut report = DiagnosticReport::new();
        report.add_error("Test error", None);

        let human = report.output(OutputFormat::Human);
        assert!(human.contains("Test error"));
        assert!(human.contains("found 1 error"));
    }

    #[test]
    fn test_diagnostic_report_json_keeps_location_fields_for_cli_consumers() {
        let mut report = DiagnosticReport::new();
        report.add_error(
            "Test error",
            Some(DiagnosticLocation {
                file: Some("pkg/main.fol".to_string()),
                line: 7,
                column: 3,
                length: Some(4),
            }),
        );

        let json = report.output(OutputFormat::Json);

        assert!(json.contains("\"message\": \"Test error\""));
        assert!(json.contains("\"file\": \"pkg/main.fol\""));
        assert!(json.contains("\"line\": 7"));
        assert!(json.contains("\"column\": 3"));
        assert!(json.contains("\"length\": 4"));
    }

    #[test]
    fn test_diagnostic_report_human_keeps_location_arrow_shape() {
        let mut report = DiagnosticReport::new();
        report.add_error(
            "Test error",
            Some(DiagnosticLocation {
                file: Some("pkg/main.fol".to_string()),
                line: 7,
                column: 3,
                length: Some(4),
            }),
        );

        let human = report.output(OutputFormat::Human);

        assert!(human.contains("error: Test error"));
        assert!(human.contains("--> pkg/main.fol:7:3"));
        assert!(human.contains("found 1 error"));
    }

    #[test]
    fn test_diagnostic_report_warning_and_info_helpers_track_severity_counts() {
        let mut report = DiagnosticReport::new();
        report.add_warning("Test warning", None);
        report.add_info("Test info", None);

        assert_eq!(report.error_count, 0);
        assert_eq!(report.warning_count, 1);
        assert_eq!(report.diagnostics.len(), 2);
        assert_eq!(report.diagnostics[0].severity, Severity::Warning);
        assert_eq!(report.diagnostics[1].severity, Severity::Info);
    }

    #[test]
    fn test_diagnostic_rich_model_keeps_primary_location_and_first_help_compatibility() {
        let diagnostic = Diagnostic::new(Severity::Error, "E9000", "rich model")
            .with_primary_label(DiagnosticLocation {
                file: Some("pkg/main.fol".to_string()),
                line: 4,
                column: 2,
                length: Some(3),
            })
            .with_help("first help")
            .with_help("second help")
            .with_note("note text")
            .with_secondary_label(
                DiagnosticLocation {
                    file: Some("pkg/lib.fol".to_string()),
                    line: 8,
                    column: 1,
                    length: Some(5),
                },
                "related declaration",
            );

        assert_eq!(
            diagnostic.primary_location(),
            Some(&DiagnosticLocation {
                file: Some("pkg/main.fol".to_string()),
                line: 4,
                column: 2,
                length: Some(3),
            })
        );
        assert_eq!(diagnostic.first_help(), Some("first help"));
        assert_eq!(diagnostic.labels.len(), 2);
        assert_eq!(diagnostic.notes, vec!["note text".to_string()]);
        assert_eq!(diagnostic.helps.len(), 2);
    }

    #[test]
    fn test_diagnostic_code_is_a_stable_model_type() {
        let diagnostic = Diagnostic::new(
            Severity::Warning,
            DiagnosticCode::new("R1001"),
            "structured code",
        );

        assert_eq!(diagnostic.code.as_str(), "R1001");
        let json = fol_json::to_string(&diagnostic).expect("Diagnostic should serialize");
        assert!(json.contains("\"code\":\"R1001\""));
    }

    #[test]
    fn test_message_fallback_no_longer_guesses_codes_from_messages() {
        let diagnostic = Diagnostic::from_message(
            "ParserMismatch: legacy text should not drive modern codes",
            Severity::Error,
            None,
        );

        assert_eq!(diagnostic.code, DiagnosticCode::unknown());
    }

    #[test]
    fn test_diagnostic_helper_builders_support_optional_and_conditional_paths() {
        let diagnostic = Diagnostic::error("R3999", "helper builder")
            .with_optional_primary_label(Some(DiagnosticLocation {
                file: Some("pkg/main.fol".to_string()),
                line: 3,
                column: 4,
                length: Some(5),
            }))
            .with_optional_secondary_label(None, "should be skipped")
            .with_note_if(true, "keep this note")
            .with_note_if(false, "skip this note")
            .with_help_if(true, "keep this help")
            .with_help_if(false, "skip this help")
            .with_suggestion_if(
                true,
                DiagnosticSuggestion {
                    message: "replace with `value`".to_string(),
                    replacement: Some("value".to_string()),
                    location: Some(DiagnosticLocation {
                        file: Some("pkg/main.fol".to_string()),
                        line: 3,
                        column: 4,
                        length: Some(5),
                    }),
                },
            );

        assert_eq!(diagnostic.labels.len(), 1);
        assert_eq!(diagnostic.notes, vec!["keep this note".to_string()]);
        assert_eq!(diagnostic.helps, vec!["keep this help".to_string()]);
        assert_eq!(diagnostic.suggestions.len(), 1);
    }

    #[test]
    fn test_coded_report_helpers_expose_primary_location_and_help() {
        let mut report = DiagnosticReport::new();
        report.add_coded_error(
            "R2000",
            "explicit code",
            Some(DiagnosticLocation {
                file: Some("pkg/main.fol".to_string()),
                line: 9,
                column: 4,
                length: Some(2),
            }),
        );

        let diagnostic = report
            .diagnostics
            .first()
            .expect("report should contain a coded diagnostic");

        assert_eq!(diagnostic.code.as_str(), "R2000");
        assert_eq!(
            diagnostic.primary_location(),
            Some(&DiagnosticLocation {
                file: Some("pkg/main.fol".to_string()),
                line: 9,
                column: 4,
                length: Some(2),
            })
        );
        assert_eq!(diagnostic.first_help(), None);
    }

    #[test]
    fn test_coded_report_info_helper_keeps_primary_location() {
        let mut report = DiagnosticReport::new();
        report.add_coded_info(
            "I2001",
            "coded info",
            Some(DiagnosticLocation {
                file: Some("pkg/main.fol".to_string()),
                line: 2,
                column: 6,
                length: Some(4),
            }),
        );

        assert_eq!(report.error_count, 0);
        assert_eq!(report.warning_count, 0);
        assert_eq!(report.diagnostics.len(), 1);
        assert_eq!(report.diagnostics[0].severity, Severity::Info);
        assert_eq!(report.diagnostics[0].code.as_str(), "I2001");
        assert_eq!(
            report.diagnostics[0].primary_location(),
            Some(&DiagnosticLocation {
                file: Some("pkg/main.fol".to_string()),
                line: 2,
                column: 6,
                length: Some(4),
            })
        );
    }

    struct FakeProducer;

    impl ToDiagnostic for FakeProducer {
        fn to_diagnostic(&self) -> Diagnostic {
            Diagnostic::warning("X1000", "converted warning")
        }
    }

    #[test]
    fn test_report_add_from_uses_producer_lowering() {
        let mut report = DiagnosticReport::new();
        report.add_from(&FakeProducer);

        assert_eq!(report.warning_count, 1);
        assert_eq!(report.error_count, 0);
        assert_eq!(report.diagnostics.len(), 1);
        assert_eq!(report.diagnostics[0].code.as_str(), "X1000");
    }

    #[test]
    fn test_rich_diagnostic_json_roundtrip_keeps_structured_fields() {
        let diagnostic = Diagnostic::error("R3001", "rich serialization")
            .with_primary_label_message(
                DiagnosticLocation {
                    file: Some("pkg/main.fol".to_string()),
                    line: 5,
                    column: 7,
                    length: Some(4),
                },
                "offending expression",
            )
            .with_secondary_label(
                DiagnosticLocation {
                    file: Some("pkg/lib.fol".to_string()),
                    line: 2,
                    column: 1,
                    length: Some(3),
                },
                "related declaration",
            )
            .with_note("extra note")
            .with_help("first help")
            .with_suggestion(DiagnosticSuggestion {
                message: "replace with `value`".to_string(),
                replacement: Some("value".to_string()),
                location: Some(DiagnosticLocation {
                    file: Some("pkg/main.fol".to_string()),
                    line: 5,
                    column: 7,
                    length: Some(4),
                }),
            });

        let json = fol_json::to_string_pretty(&diagnostic)
            .expect("rich diagnostics should serialize to JSON");

        assert!(json.contains("\"labels\""));
        assert!(json.contains("\"notes\""));
        assert!(json.contains("\"helps\""));
        assert!(json.contains("\"suggestions\""));
        assert!(json.contains("\"location\""));
        assert!(json.contains("\"help\""));

        let decoded: Diagnostic =
            fol_json::from_str(&json).expect("rich diagnostics should deserialize");

        assert_eq!(decoded.code.as_str(), "R3001");
        assert_eq!(decoded.labels.len(), 2);
        assert_eq!(decoded.notes, vec!["extra note".to_string()]);
        assert_eq!(decoded.helps, vec!["first help".to_string()]);
        assert_eq!(decoded.suggestions.len(), 1);
        assert_eq!(decoded.first_help(), Some("first help"));
        assert_eq!(
            decoded
                .primary_label()
                .and_then(|label| label.message.as_deref()),
            Some("offending expression")
        );
    }

    #[test]
    fn cascade_suppression_skips_exact_consecutive_duplicates() {
        let mut report = DiagnosticReport::new();
        let loc = DiagnosticLocation {
            file: Some("test.fol".to_string()),
            line: 5,
            column: 1,
            length: Some(3),
        };

        report.add_diagnostic(Diagnostic::error("P1002", "first").with_primary_label(loc.clone()));
        report.add_diagnostic(Diagnostic::error("P1002", "first").with_primary_label(loc.clone()));
        report.add_diagnostic(Diagnostic::error("P1002", "first").with_primary_label(loc.clone()));

        assert_eq!(
            report.diagnostics.len(),
            1,
            "exact consecutive diagnostics should deduplicate"
        );
        assert_eq!(report.error_count, 1);
    }

    #[test]
    fn same_code_and_line_keep_distinct_files_columns_and_messages() {
        let mut report = DiagnosticReport::new();
        let location = |file: &str, column: usize| DiagnosticLocation {
            file: Some(file.to_string()),
            line: 5,
            column,
            length: Some(3),
        };

        report.add_diagnostic(
            Diagnostic::error("P1002", "first").with_primary_label(location("first.fol", 1)),
        );
        report.add_diagnostic(
            Diagnostic::error("P1002", "first").with_primary_label(location("second.fol", 1)),
        );
        report.add_diagnostic(
            Diagnostic::error("P1002", "first").with_primary_label(location("second.fol", 8)),
        );
        report.add_diagnostic(
            Diagnostic::error("P1002", "second").with_primary_label(location("second.fol", 8)),
        );

        assert_eq!(report.diagnostics.len(), 4);
        assert_eq!(report.error_count, 4);
    }

    #[test]
    fn same_core_identity_keeps_distinct_rich_diagnostic_context() {
        let mut report = DiagnosticReport::new();
        let loc = DiagnosticLocation {
            file: Some("test.fol".to_string()),
            line: 5,
            column: 1,
            length: Some(3),
        };

        report.add_diagnostic(
            Diagnostic::error("P1002", "first")
                .with_primary_label(loc.clone())
                .with_help("first recovery"),
        );
        report.add_diagnostic(
            Diagnostic::error("P1002", "first")
                .with_primary_label(loc)
                .with_help("second recovery"),
        );

        assert_eq!(report.diagnostics.len(), 2);
    }

    #[test]
    fn different_lines_are_not_suppressed() {
        let mut report = DiagnosticReport::new();
        let loc1 = DiagnosticLocation {
            file: Some("test.fol".to_string()),
            line: 5,
            column: 1,
            length: Some(3),
        };
        let loc2 = DiagnosticLocation {
            file: Some("test.fol".to_string()),
            line: 10,
            column: 1,
            length: Some(3),
        };

        report.add_diagnostic(Diagnostic::error("P1002", "first").with_primary_label(loc1));
        report.add_diagnostic(Diagnostic::error("P1002", "second").with_primary_label(loc2));

        assert_eq!(
            report.diagnostics.len(),
            2,
            "different lines should not be suppressed"
        );
    }

    #[test]
    fn error_cap_limits_total_diagnostics() {
        let mut report = DiagnosticReport::new();
        for i in 0..100 {
            let loc = DiagnosticLocation {
                file: Some("test.fol".to_string()),
                line: i + 1,
                column: 1,
                length: Some(1),
            };
            report.add_diagnostic(
                Diagnostic::error("P1001", format!("error {}", i)).with_primary_label(loc),
            );
        }
        assert!(
            report.diagnostics.len() <= 50,
            "should cap at 50, got {}",
            report.diagnostics.len()
        );
        assert_eq!(report.error_count, 100);
        assert!(report.is_truncated());
    }

    #[test]
    fn error_after_fifty_warnings_is_preserved_and_counted() {
        let mut report = DiagnosticReport::new();
        for i in 0..50 {
            report.add_diagnostic(Diagnostic::warning("W1001", format!("warning {}", i)));
        }
        report.add_diagnostic(Diagnostic::error("E1001", "late error"));

        assert!(report.has_errors());
        assert_eq!(report.error_count, 1);
        assert_eq!(report.warning_count, 50);
        assert_eq!(report.diagnostics.len(), 50);
        assert!(report.is_truncated());
        assert!(report
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error && d.message == "late error"));
    }

    #[test]
    fn exact_fifty_diagnostics_does_not_report_truncated() {
        let mut report = DiagnosticReport::new();
        for i in 0..49 {
            report.add_diagnostic(Diagnostic::warning("W1001", format!("warning {}", i)));
        }
        report.add_diagnostic(Diagnostic::error("E1001", "final error"));

        assert_eq!(report.diagnostics.len(), 50);
        assert!(!report.is_truncated());
        let rendered = report.output(OutputFormat::Human);
        assert!(!rendered.contains("output truncated"));
    }
}
