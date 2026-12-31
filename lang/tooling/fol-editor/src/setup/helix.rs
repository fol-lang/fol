//! The queries of the grammar bundle in the dialect of Helix, which refuses a
//! language over one directive that it does not know.

use crate::tree_sitter::{
    fol_tree_sitter_highlights_query, INDENTS_QUERY, INJECTIONS_QUERY, LOCALS_QUERY,
    TEXTOBJECTS_QUERY,
};

/// The query files, below the configuration folder of Helix.
pub(super) fn query_files() -> Vec<(&'static str, String)> {
    let highlights = without_lines(fol_tree_sitter_highlights_query(), "conceal");
    let injections = without_lines(INJECTIONS_QUERY, "#offset!");
    vec![
        ("runtime/queries/fol/highlights.scm", highlights),
        ("runtime/queries/fol/injections.scm", injections),
        ("runtime/queries/fol/indents.scm", indents()),
        ("runtime/queries/fol/textobjects.scm", textobjects()),
        ("runtime/queries/fol/locals.scm", locals()),
    ]
}

fn without_lines(query: &str, unknown: &str) -> String {
    let known = query.lines().filter(|line| !line.contains(unknown));
    known.map(|line| format!("{line}\n")).collect()
}

/// Helix has one capture for more and one for less indentation.
fn indents() -> String {
    INDENTS_QUERY
        .split("\n\n")
        .filter(|part| part.contains("@indent.begin") || part.contains("@indent.end"))
        .map(|part| {
            let part = part.replace("@indent.begin", "@indent");
            format!("{}\n", part.replace("@indent.end", "@outdent").trim_end())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn textobjects() -> String {
    let known = ["@function.", "@class.", "@parameter.", "@comment."];
    TEXTOBJECTS_QUERY
        .lines()
        .filter(|line| known.iter().any(|object| line.contains(object)))
        .map(|line| {
            let line = line.replace(".outer", ".around");
            format!("{}\n", line.replace(".inner", ".inside"))
        })
        .collect()
}

/// The end of a definition's capture is the highlight of all its uses.
fn locals() -> String {
    LOCALS_QUERY
        .lines()
        .map(|line| {
            let kind = match line.starts_with("(param ") {
                true => "variable.parameter",
                false => "variable",
            };
            let named = format!("@local.definition.{kind})");
            format!("{}\n", line.replace("@local.definition)", &named))
        })
        .collect()
}
