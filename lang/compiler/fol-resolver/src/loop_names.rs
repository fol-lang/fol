//! The names that proofs give to the loops of a routine: `f::loop_i` for a loop
//! that counts with `i`.

const PREFIX: &str = "loop_";

/// The last part of the name of a loop that counts with `variable`.
pub fn loop_segment(variable: &str) -> String {
    format!("{PREFIX}{variable}")
}

/// Whether the last part of a path names a loop.
pub fn is_loop_segment(segment: &str) -> bool {
    let variable = segment.strip_prefix(PREFIX);
    variable.is_some_and(|variable| !variable.is_empty())
}
