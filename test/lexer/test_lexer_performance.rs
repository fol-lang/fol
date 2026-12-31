use super::*;
use std::time::Instant;

/// The best of several runs, so that a busy machine does not count.
#[test]
fn test_lexer_performance() {
    // Use the more complex legacy test file from the unified test tree
    let test_file = "test/stream/fixture/main/main.fol";

    if std::path::Path::new(test_file).exists() {
        let run = || {
            let start = Instant::now();
            let tokens = tokenize_file(test_file);
            assert!(tokens.len() > 50, "Should tokenize substantial file");
            start.elapsed()
        };
        let best = (0..10).map(|_| run()).min().unwrap();
        assert!(best.as_millis() < 100, "tokenizing took {best:?}");
    }
}

#[test]
fn test_lexer_stages() {
    // Test that we can create lexer at different stages
    let mut file_stream =
        FileStream::from_file("test/lexer/mixed.fol").expect("Should read mixed.fol");

    // Test Stage 3 (final stage)
    let _lexer = Elements::init(&mut file_stream);

    // Just verify we can create the lexer without errors by reading current token.
    assert!(
        _lexer.curr(false).is_ok(),
        "Should be able to read current token in stage 3 lexer"
    );
}
