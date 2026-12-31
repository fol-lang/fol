use super::parser::{opt, section};

type Row = (&'static str, &'static str);

const OUTPUT: [Row; 2] = [
    ("--output <MODE>", "Select output mode [human|plain|json]"),
    ("--json", "Shorthand for --output json"),
];
const PROFILE: [Row; 3] = [
    (
        "--profile <NAME>",
        "Select the build profile [debug|release]",
    ),
    ("--debug", "Shorthand for --profile debug"),
    ("--release", "Shorthand for --profile release"),
];
const ROOTS: [Row; 2] = [
    ("--std-root <DIR>", "Use this standard library directory"),
    (
        "--package-store-root <DIR>",
        "Use this directory of fetched packages",
    ),
];
const GRAPH: [Row; 10] = [
    ("--locked", "Fail when fol.lock would change"),
    ("--step <NAME>", "Run this step of build.fol"),
    ("--target <TARGET>", "Build for this machine"),
    ("--optimize <MODE>", "Set the optimize mode of build.fol"),
    (
        "--sanitize <LIST>",
        "Link these sanitizers, comma separated",
    ),
    (
        "--build-option <K=V>",
        "Set an option that build.fol declares",
    ),
    ("-D<K=V>", "Shorthand for --build-option"),
    ("--recheck", "Check proofs again and ignore their cache"),
    (
        "--deny-admit",
        "Refuse theorems that rest on an admitted step",
    ),
    (
        "--frozen-abi",
        "Fail when an ABI manifest is missing or stale",
    ),
];
const KEEP: Row = ("--keep-build-dir", "Keep the intermediate build directory");
const HELP: Row = ("-h, --help", "Print help");

/// The usage line of a command followed by every option it takes.
fn with_rows(usage: &str, rows: &[&[Row]]) -> String {
    let mut text = format!("{usage}\n\n{}", section("Options:"));
    for (flag, about) in rows.iter().copied().flatten().chain([&HELP]) {
        text.push_str(&format!("\n  {}  {about}", opt(flag, 26)));
    }
    text
}

pub(super) fn work_options(usage: &str) -> String {
    with_rows(
        usage,
        &[
            &OUTPUT,
            &[("--path <DIR>", "Use the workspace in this directory")],
            &[
                ("--workspace", "Create an empty workspace"),
                ("--bin", "Create a program (the default)"),
                ("--lib", "Create a library"),
            ],
        ],
    )
}

pub(super) fn fetch_options(usage: &str) -> String {
    with_rows(
        usage,
        &[
            &OUTPUT,
            &ROOTS,
            &[
                ("--locked", "Fail when fol.lock would change"),
                ("--offline", "Use only what is already downloaded"),
                ("--refresh", "Look for new revisions"),
            ],
        ],
    )
}

pub(super) fn update_options(usage: &str) -> String {
    with_rows(usage, &[&OUTPUT, &ROOTS])
}

pub(super) fn build_options(usage: &str) -> String {
    with_rows(usage, &[&OUTPUT, &PROFILE, &ROOTS, &GRAPH, &[KEEP]])
}

pub(super) fn check_options(usage: &str) -> String {
    with_rows(usage, &[&OUTPUT, &PROFILE, &ROOTS, &GRAPH])
}

pub(super) fn test_options(usage: &str) -> String {
    with_rows(
        usage,
        &[
            &OUTPUT,
            &PROFILE,
            &ROOTS,
            &GRAPH,
            &[
                ("--path <DIR>", "Test the package in this directory"),
                ("--proof-only", "Check proofs and run no test program"),
                ("--fuzz [N]", "Try proof goals on N random samples"),
            ],
        ],
    )
}

pub(super) fn emit_options(usage: &str) -> String {
    with_rows(usage, &[&OUTPUT, &PROFILE, &ROOTS])
}
