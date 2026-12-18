//! End-to-end tests for STD_PROOF M3: in-place certification of `std::{vecs, heap,
//! iter, grid, strn, path, codec}`, all checked axiom-free under `--deny-admit`.

mod rsupport;

use fol_proof::front::{check, ProofOptions};

fn check_std_user(
    name: &str,
    source: &str,
) -> (fol_proof::front::ProofInput, fol_proof::front::ProofOutcome) {
    let temp = fol_testkit::TempFixture::new(name);
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    std::fs::write(&file, source).expect("write");
    let (input, lowered) = rsupport::front_path(&file).unwrap_or_else(|e| panic!("{name}: {e}"));
    let lowered = lowered.expect("lower");
    let opts = ProofOptions {
        deny_admit: true,
        ..ProofOptions::default()
    };
    let out = check(&input, Some(&lowered), &opts);
    (input, out)
}

fn assert_ok(name: &str, source: &str) {
    let (_, out) = check_std_user(name, source);
    let msgs: Vec<String> = out
        .diagnostics
        .iter()
        .map(|d| format!("{}:{}: {}", d.line, d.column, d.error))
        .collect();
    assert!(out.is_ok(), "{name} failed:\n{}", msgs.join("\n"));
    assert!(out.theorems().count() > 0, "{name}: expected verdicts");
    assert!(
        out.theorems().all(|v| v.accepted && v.axioms.is_empty()),
        "{name}: expected all theorems accepted and axiom-free, got:\n{:#?}",
        out.verdicts
    );
}

#[test]
fn m3_std_vecs_and_heap_certified() {
    assert_ok(
        "m3_vecs_heap",
        r#"
use std: pkg = {"std"};

thm use_vecs_ord(T: ord)(xs: vec[T], x: T):
    (xs == lst::nil -> std::vecs::is_sorted(xs) == true)
    and (std::vecs::index_of(lst::nil, x) == -1
         and (std::vecs::contains(lst::nil, x) == false
              and (std::vecs::binary_search(lst::nil, x) == -1
                   and (std::vecs::min_of(lst::nil, x) == x
                        and (std::vecs::max_of(lst::nil, x) == x
                             and (xs == lst::nil -> std::vecs::dedup_sorted(xs) == lst::nil)))))) = prf {
    ctr;
    qed std::vecs::is_sorted_empty(xs);
    ctr;
    qed std::vecs::index_of_empty(x);
    ctr;
    qed std::vecs::contains_empty(x);
    ctr;
    qed std::vecs::binary_search_empty(x);
    ctr;
    qed std::vecs::min_of_empty(x);
    ctr;
    qed std::vecs::max_of_empty(x);
    qed std::vecs::dedup_sorted_empty(xs);
};

thm use_vecs_clone(T)(xs: vec[T], v: T, c, start, stop: int):
    (xs == lst::nil -> std::vecs::reverse(xs) == lst::nil)
    and ((xs == lst::nil -> std::vecs::concat(xs, xs) == lst::nil)
         and ((c <= 0 -> std::vecs::fill(c, v) == lst::nil)
              and (stop <= start -> std::vecs::range_int(start, stop) == lst::nil))) = prf {
    ctr;
    qed std::vecs::reverse_empty(xs);
    ctr;
    qed std::vecs::concat_empty(xs);
    ctr;
    qed std::vecs::fill_nonpos_empty(c, v);
    qed std::vecs::range_int_empty(start, stop);
};

thm use_vecs_sum_slice(T)(xs: vec[T], start, count: int):
    std::vecs::sum_int(lst::nil) == 0
    and (xs == lst::nil and 0 <= start and 0 <= count and start + count <= 1000000 ->
         std::vecs::slice(xs, start, count) == lst::nil) = prf {
    ctr;
    qed std::vecs::sum_int_empty;
    qed std::vecs::slice_empty(xs, start, count);
};

thm use_heap_ops(T: ord)(xs: vec[T], x: T):
    lst::len(std::heap::stack_push(xs, x)) == lst::len(xs) + 1
    and (lst::len(std::heap::queue_push(xs, x)) == lst::len(xs) + 1
         and ((xs == lst::nil -> std::heap::queue_pop(xs) == lst::nil)
              and (std::heap::heap_peek(lst::nil, x) == x
                   and (std::heap::heap_push(lst::nil, x) == lst::cons(x, lst::nil)
                        and ((xs == lst::nil -> std::heap::heap_pop(xs) == lst::nil)
                             and std::heap::heap_pop(lst::cons(x, lst::nil)) == lst::nil))))) = prf {
    ctr;
    qed std::heap::stack_push_len(xs, x);
    ctr;
    qed std::heap::queue_push_len(xs, x);
    ctr;
    qed std::heap::queue_pop_empty(xs);
    ctr;
    qed std::heap::heap_peek_empty(x);
    ctr;
    qed std::heap::heap_push_empty(x);
    ctr;
    qed std::heap::heap_pop_empty(xs);
    qed std::heap::heap_pop_singleton(x);
};

thm use_heap_queue_pop_cons(T)(h: T, tail: vec[T]):
    lst::len(tail) <= 1000000 -> std::heap::queue_pop(lst::cons(h, tail)) == tail = prf {
    qed std::heap::queue_pop_cons(h, tail);
};
"#,
    );
}

#[test]
fn m3_std_iter_and_grid_certified() {
    assert_ok(
        "m3_iter_grid",
        r#"
use std: pkg = {"std"};

thm use_iter_hof(T, U)(step: {fun(v: T): out[U, nvr]}, pred: {fun(v: T): out[bol, nvr]}, start: U, combine: {fun(a: U, v: T): out[U, nvr]}):
    std::iter::map_to(lst::nil, step) == lst::nil
    and (std::iter::filter(lst::nil, pred) == lst::nil
         and (std::iter::fold(lst::nil, start, combine) == start
              and (std::iter::any(lst::nil, pred) == false
                   and (std::iter::every(lst::nil, pred) == true
                        and (std::iter::position(lst::nil, pred) == -1
                             and std::iter::count_if(lst::nil, pred) == 0))))) = prf {
    ctr;
    qed std::iter::map_to_empty(step);
    ctr;
    qed std::iter::filter_empty(pred);
    ctr;
    qed std::iter::fold_empty(start, combine);
    ctr;
    qed std::iter::any_empty_false(pred);
    ctr;
    qed std::iter::every_empty_true(pred);
    ctr;
    qed std::iter::position_empty(pred);
    qed std::iter::count_if_empty(pred);
};

thm use_iter_slice_and_grid(T)(xs: vec[T], c, h, w, r, col: int, fb: T, cells: vec[T], right: vec[int]):
    (xs == lst::nil -> std::iter::take(xs, c) == lst::nil)
    and ((xs == lst::nil and 0 <= c -> std::iter::skip(xs, c) == lst::nil)
         and ((lst::len(right) <= 1000000 -> std::iter::zip_add_int(lst::nil, right) == lst::nil)
              and (std::grid::make(0, h, fb) == lst::nil
                   and (r < 0 or col < 0 or col >= w -> std::grid::cell(cells, w, r, col, fb) == fb)))) = prf {
    ctr;
    qed std::iter::take_empty(xs, c);
    ctr;
    qed std::iter::skip_empty(xs, c);
    ctr;
    qed std::iter::zip_add_int_empty_left(right);
    ctr;
    qed std::grid::make_zero_width(h, fb);
    qed std::grid::cell_oob_neg(cells, w, r, col, fb);
};
"#,
    );
}

#[test]
fn m3_std_strn_path_and_codec_certified() {
    assert_ok(
        "m3_strn_path_codec",
        r#"
use std: pkg = {"std"};

thm use_strn_search(text, needle: str, start: int):
    (str::utf8_len(text) <= 1000000 ->
     -1 <= std::strn::find(text, needle) and std::strn::find(text, needle) <= big::ofNat(str::utf8_len(text)))
    and ((str::utf8_len(text) <= 1000000 ->
          -1 <= std::strn::find_from(text, needle, start) and std::strn::find_from(text, needle, start) <= big::ofNat(str::utf8_len(text)))
         and (str::utf8_len(text) <= 1000000 ->
              (std::strn::contains(text, needle) <-> 0 <= std::strn::find(text, needle)))) = prf {
    ctr;
    qed std::strn::find_bounds(text, needle);
    ctr;
    qed std::strn::find_from_bounds(text, needle, start);
    qed std::strn::contains_iff_find_nonneg(text, needle);
};

thm use_strn_prefix_suffix(text, other: str):
    (str::utf8_len(text) < str::utf8_len(other) and str::utf8_len(other) <= 1000000 ->
     std::strn::starts_with(text, other) == false)
    and ((str::utf8_len(text) < str::utf8_len(other) and str::utf8_len(other) <= 1000000 ->
          std::strn::ends_with(text, other) == false)
         and ((str::utf8_len(text) < str::utf8_len(other) and str::utf8_len(other) <= 1000000 ->
               std::strn::strip_prefix(text, other) == text)
              and ((str::utf8_len(text) < str::utf8_len(other) and str::utf8_len(other) <= 1000000 ->
                    std::strn::strip_suffix(text, other) == text)
                   and (str::utf8_len(text) < str::utf8_len(other) and str::utf8_len(other) <= 1000000 ->
                        std::strn::last_index_of(text, other) == -1)))) = prf {
    ctr;
    qed std::strn::starts_with_longer_false(text, other);
    ctr;
    qed std::strn::ends_with_longer_false(text, other);
    ctr;
    qed std::strn::strip_prefix_longer_id(text, other);
    ctr;
    qed std::strn::strip_suffix_longer_id(text, other);
    qed std::strn::last_index_of_longer_neg_one(text, other);
};

thm use_path_theorems(left, right: str):
    std::path::is_absolute("") == false
    and (std::path::join("", right) == right
         and ((str::utf8_len(left) <= 1000000 -> std::path::join(left, "") == left)
              and (std::path::parent("") == ""
                   and (std::path::parent("/a") == "/"
                        and (std::path::extension(".bashrc") == ""
                             and (std::path::extension("/etc/hosts.conf") == "conf"
                                  and std::path::file_stem(".bashrc") == ".bashrc")))))) = prf {
    ctr;
    qed std::path::is_absolute_empty_false;
    ctr;
    qed std::path::join_empty_left(right);
    ctr;
    qed std::path::join_empty_right(left);
    ctr;
    qed std::path::parent_empty;
    ctr;
    qed std::path::parent_root_child;
    ctr;
    qed std::path::extension_hidden_empty;
    ctr;
    qed std::path::extension_basic;
    qed std::path::file_stem_hidden;
};

thm use_codec_theorems(text: str):
    std::codec::hex_encode("") == ""
    and (std::codec::hex_encode("Hi") == "4869"
         and ((str::utf8_len(text) <= 1000000 and str::utf8_len(text) % 2 != 0 ->
               std::codec::hex_decode(text) == "")
              and (std::codec::hex_decode("4869") == "Hi"
                   and (std::codec::hex_encode("café") == "636166c3a9"
                        and (std::codec::hex_decode("636166c3a9") == "café"
                             and (std::codec::crc32("") == 0
                                  and std::codec::crc32_hex("") == "00000000")))))) = prf {
    ctr;
    qed std::codec::hex_encode_empty;
    ctr;
    qed std::codec::hex_encode_hi;
    ctr;
    qed std::codec::hex_decode_odd_empty(text);
    ctr;
    qed std::codec::hex_decode_hi;
    ctr;
    qed std::codec::hex_encode_utf8;
    ctr;
    qed std::codec::hex_decode_utf8;
    ctr;
    qed std::codec::crc32_empty_zero;
    qed std::codec::crc32_hex_empty;
};
"#,
    );
}
