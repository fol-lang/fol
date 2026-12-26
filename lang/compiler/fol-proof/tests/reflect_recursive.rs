//! Types that hold more of themselves are refused by reflection.

mod common;
mod rsupport;

use fol_proof::reflect::{ReflectOptions, Reflector};

const SOURCE: &str = "typ[exp] Tree: rec = { value: int, below: vec[Tree] };
typ[exp] Json: ent = { con Null; con Items: vec[Json]; };
typ[exp] Link: rec = { value: int, next: opt @Link };
typ[exp] Plain: rec = { value: int };

fun[exp] value_of(tree: Tree): int = { return tree.value; };
fun[exp] is_null(json: Json): bol = {
    when (json) { is (Json::Null) { return true; } * { return false; } };
};
fun[exp] of_link(link: Link): int = { return link.value; };
fun[exp] of_plain(plain: Plain): int = { return plain.value; };

fun[] main(): int = { return 0; };
";

#[test]
fn recursive_types_are_not_reflectable() {
    let fixture = fol_testkit::TempFixture::new("reflect_recursive");
    let folder = fixture.join("shapes");
    std::fs::create_dir_all(&folder).expect("the folder is made");
    std::fs::write(folder.join("main.fol"), SOURCE).expect("the source is written");
    let ws = rsupport::lower_path(&folder).expect("the program lowers");
    let mut s = common::session();
    let mut r = Reflector::new(&ws, ReflectOptions::default());
    for name in ["shapes::value_of", "shapes::is_null", "shapes::of_link"] {
        let e = r.reflect(&mut s, name).expect_err(name).to_proof_error();
        assert_eq!(e.code(), "V1003", "{e}");
        assert!(
            e.message().contains("recursive type"),
            "{name}: {}",
            e.message()
        );
    }
    r.reflect(&mut s, "shapes::of_plain")
        .expect("a type beside them reflects");
}
