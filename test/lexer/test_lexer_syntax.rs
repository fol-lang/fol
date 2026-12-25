use fol_diagnostics::Diagnostic;
use fol_lexer::lexer::stage3::Elements;
use fol_parser::ast::AstParser;
use fol_stream::{FileStream, Source};

fn errors(text: &str) -> Vec<Diagnostic> {
    let mut stream = FileStream::from_preloaded(vec![Source {
        call: "text.fol".into(),
        path: "text.fol".into(),
        data: text.into(),
        namespace: String::new(),
        package: "text".into(),
    }])
    .unwrap();
    let mut lexer = Elements::init(&mut stream);
    AstParser::new()
        .parse_package(&mut lexer)
        .err()
        .unwrap_or_default()
}

fn only(text: &str) -> (usize, usize, String) {
    let found = errors(text);
    assert_eq!(found.len(), 1, "{text:?}\n{found:#?}");
    let place = found[0].primary_location().unwrap();
    (place.line, place.column, found[0].message.clone())
}

#[test]
fn a_byte_order_mark_and_carriage_returns_are_no_error() {
    let text = "\u{feff}fun[] a(): int = {\r\n    return 1;\r\n};\r\n";
    assert_eq!(errors(text), []);
}

#[test]
fn characters_that_cannot_be_seen_are_named() {
    for (letter, name) in [
        ('\0', "U+0000"),
        ('\u{1d}', "U+001D"),
        ('\u{200b}', "U+200B"),
        ('\u{feff}', "U+FEFF"),
    ] {
        let (line, column, message) = only(&format!("var a: int = 1;\nvar b{letter}: int = 1;\n"));
        assert_eq!((line, column), (2, 6), "{message}");
        assert!(message.contains(name), "{message}");
    }
}

#[test]
fn characters_after_a_zero_byte_are_still_read() {
    let found = errors("var a: int = 1;\0\nvar b: int = ;\n");
    let lines: Vec<_> = found
        .iter()
        .map(|error| error.primary_location().unwrap().line)
        .collect();
    assert_eq!(lines, [1, 2], "{found:#?}");
}

#[test]
fn letters_of_other_alphabets_and_curly_quotes_are_explained() {
    let (line, column, _) = only("var \u{e9}t: int = 1;\n");
    assert_eq!((line, column), (1, 5));
    let (line, column, message) = only("var a: str = \u{201c}x\u{201d};\n");
    assert_eq!((line, column), (1, 14), "{message}");
}

#[test]
fn malformed_numbers_have_one_error() {
    for text in ["1.2.3", "0x", "0b12", "1__0"] {
        let (line, column, message) = only(&format!("var a: int = {text};\n"));
        assert_eq!(line, 1, "{message}");
        assert!((14..=19).contains(&column), "{text}: {message}");
    }
}

#[test]
fn an_unterminated_text_starts_at_its_quote() {
    let (line, column, _) = only("var a: int = 1;\nvar b: str = \"open;\nvar c: int = 1;\n");
    assert_eq!((line, column), (2, 14));
}

#[test]
fn a_file_that_is_no_text_names_the_place() {
    let path = std::env::temp_dir().join(format!("fol_bytes_{}.fol", std::process::id()));
    std::fs::write(&path, b"var a: int = 1;\nvar b\xff: int = 1;\n").unwrap();
    let result = FileStream::from_file(path.to_str().unwrap());
    std::fs::remove_file(&path).unwrap();
    let error = result.err().expect("invalid UTF-8 is refused");
    assert!(
        matches!(
            error,
            fol_stream::StreamError::InvalidText {
                line: 2,
                column: 6,
                ..
            }
        ),
        "{error}"
    );
}
