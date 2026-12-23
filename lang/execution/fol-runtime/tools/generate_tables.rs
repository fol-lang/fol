//! Writes the generated assembly tables of the pure-FOL runtime.
//!
//! Usage, from the package directory:
//!     rustc --edition 2021 -O tools/generate_tables.rs -o /tmp/generate_tables
//!     /tmp/generate_tables src

mod tables;

fn main() {
    let dir = std::env::args().nth(1).expect("output directory");
    for (name, text) in [
        ("unicode_tables.asm", tables::unicode_asm()),
        ("libm_tables.asm", tables::libm_asm()),
    ] {
        std::fs::write(std::path::Path::new(&dir).join(name), text).expect("write table");
    }
}
