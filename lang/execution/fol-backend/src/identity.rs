//! Names of the products that no build plan names.

use fol_lower::LoweredWorkspace;

/// A name from the entry package and a hash of the code of the product.
pub fn product_name(workspace: &LoweredWorkspace, code: &[u8]) -> String {
    let package = &workspace.entry_identity().display_name;
    let package = truncate_component(&sanitize_component(package));
    let hash = format!("{:016x}", hash(code));
    format!("fol-build-{package}-{}", &hash[..12])
}

fn sanitize_component(raw: &str) -> String {
    let mut output = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            output.push(ch.to_ascii_lowercase());
        } else {
            output.push('_');
        }
    }
    while output.contains("__") {
        output = output.replace("__", "_");
    }
    output.trim_matches('_').to_string()
}

fn truncate_component(raw: &str) -> String {
    const MAX_LEN: usize = 12;
    if raw.len() <= MAX_LEN {
        return raw.to_string();
    }
    raw[..MAX_LEN].trim_matches('_').to_string()
}

/// A hash that takes eight bytes at a time.
fn hash(bytes: &[u8]) -> u64 {
    const PRIME: u64 = 0x9e37_79b9_7f4a_7c15;
    let words = bytes.chunks(8).map(|chunk| {
        let mut word = [0; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        u64::from_le_bytes(word)
    });
    words.fold(bytes.len() as u64, |hash, word| {
        let mixed = (hash ^ word).wrapping_mul(PRIME);
        mixed ^ (mixed >> 32)
    })
}

#[cfg(test)]
mod tests {
    use super::product_name;
    use crate::testing::{sample_lowered_workspace, sample_lowered_workspace_named};

    #[test]
    fn names_depend_on_the_package_and_the_code() {
        let app = sample_lowered_workspace();
        let name = product_name(&app, b"some code");
        assert_eq!(name, product_name(&app, b"some code"));
        assert!(name.starts_with("fol-build-app-"));
        assert_eq!(name.len(), "fol-build-app-".len() + 12);

        let demo = sample_lowered_workspace_named("demo");
        assert!(product_name(&demo, b"some code").starts_with("fol-build-demo-"));
        let codes: [&[u8]; 6] = [
            b"",
            b"\0",
            b"some",
            b"some code",
            b"some codf",
            b"tome code",
        ];
        let names = codes.map(|code| product_name(&app, code));
        for (place, name) in names.iter().enumerate() {
            assert!(!names[..place].contains(name), "{names:?}");
        }
    }
}
