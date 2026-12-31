//! Every V4 example package, its role, and the test that runs it.
//!
//! `examples/v4_*` and `examples/fail_v4_*` are the V4 corpus. Each package
//! has one row below naming its role and one `#[test]` that exercises it. The
//! guards fail when:
//!
//! - a package exists without a row, or a row names a package that is gone;
//! - a row's test does not exist, or neither it nor a helper it calls names
//!   the package;
//! - the test's file is not run by a lane `make verify` depends on.
//!
//! `test/v4_doc_matrix.rs` classifies packages for the documents; it runs
//! none of them, so it never counts as the exercising test.

use std::collections::BTreeSet;
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// Builds, links, or runs, and its test asserts success.
    Positive,
    /// Its test asserts the compiler, the build, or the runtime refuses it.
    Negative,
}

#[derive(Debug, Clone, Copy)]
struct V4Example {
    path: &'static str,
    role: Role,
    /// The test source file, relative to the repository root.
    file: &'static str,
    /// A `#[test]` in `file` that exercises the package.
    test: &'static str,
    /// The `make` target that runs `file`.
    lane: &'static str,
}

const fn row(
    path: &'static str,
    role: Role,
    file: &'static str,
    test: &'static str,
    lane: &'static str,
) -> V4Example {
    V4Example {
        path,
        role,
        file,
        test,
        lane,
    }
}

use Role::{Negative, Positive};

const BUFFER: &str = "test/v4_c_buffer.rs";
const CALLBACK: &str = "test/v4_c_callback.rs";
const EXPORT: &str = "test/v4_c_export.rs";
const HANDLE: &str = "test/v4_c_handle.rs";
const LINEAR: &str = "test/v4_linear.rs";
const OUT_RECORD: &str = "test/v4_c_out_record.rs";
const PLATFORM: &str = "test/v4_c_platform.rs";
const CHARACTERIZATION: &str = "test/integration_tests/integration_v4_characterization.rs";

/// Every V4 package, in directory order.
#[rustfmt::skip]
const V4_EXAMPLES: &[V4Example] = &[
    row("examples/fail_v4_c_buffer_capacity", Negative, BUFFER,
        "a_provider_contradicting_its_own_report_is_refused", "test-v4-c-buffer"),
    row("examples/fail_v4_c_buffer_null", Negative, BUFFER,
        "a_provider_contradicting_its_own_report_is_refused", "test-v4-c-buffer"),
    row("examples/fail_v4_c_callback_panic", Negative, CALLBACK,
        "a_faulting_callback_is_contained_rather_than_unwound", "test-v4-c-callback"),
    row("examples/fail_v4_c_callback_record_released", Negative, CALLBACK,
        "a_record_kept_callback_fired_after_its_release_is_refused", "test-v4-c-callback"),
    row("examples/fail_v4_c_callback_retained", Negative, CALLBACK,
        "a_callback_invoked_after_the_call_returns_is_refused", "test-v4-c-callback"),
    row("examples/fail_v4_c_callback_shape", Negative, CALLBACK,
        "a_context_in_any_other_position_is_refused_with_the_imported_shapes",
        "test-v4-c-callback"),
    row("examples/fail_v4_c_callback_thread", Negative, CALLBACK,
        "a_callback_invoked_from_another_thread_is_refused", "test-v4-c-callback"),
    row("examples/fail_v4_c_entry_error", Negative, EXPORT,
        "an_entry_without_explicit_tags_is_refused_with_its_reason", "test-v4-c"),
    row("examples/fail_v4_c_export_keyword_field", Negative, EXPORT,
        "an_exported_record_field_named_for_a_c_keyword_is_refused", "test-v4-c"),
    row("examples/fail_v4_c_handle_double_free", Negative, HANDLE,
        "every_handle_misuse_is_refused_with_its_reason", "test-v4-c-handle"),
    row("examples/fail_v4_c_handle_duplicate", Negative, HANDLE,
        "every_handle_misuse_is_refused_with_its_reason", "test-v4-c-handle"),
    row("examples/fail_v4_c_handle_leak", Negative, HANDLE,
        "every_handle_misuse_is_refused_with_its_reason", "test-v4-c-handle"),
    row("examples/fail_v4_c_handle_null", Negative, HANDLE,
        "a_producer_returning_null_is_refused", "test-v4-c-handle"),
    row("examples/fail_v4_c_handle_use_after_free", Negative, HANDLE,
        "every_handle_misuse_is_refused_with_its_reason", "test-v4-c-handle"),
    row("examples/fail_v4_c_written_buffer_capacity", Negative, BUFFER,
        "a_written_buffer_smaller_than_its_capacity_is_refused", "test-v4-c-buffer"),
    row("examples/v4_contract_abi_export", Positive, CHARACTERIZATION,
        "the_frozen_abi_export_spelling_is_implemented", "test"),
    row("examples/fail_v4_contract_c_import_fields", Negative, CHARACTERIZATION,
        "the_frozen_c_import_field_spelling_is_implemented", "test"),
    row("examples/fail_v4_contract_native_file", Negative, CHARACTERIZATION,
        "frozen_build_api_spellings_keep_their_exact_names", "test"),
    row("examples/fail_v4_linear_branch", Negative, LINEAR,
        "a_release_on_only_one_branch_is_refused", "test-v4-linear"),
    row("examples/fail_v4_linear_container", Negative, LINEAR,
        "a_container_holding_a_linear_resource_is_linear", "test-v4-linear"),
    row("examples/fail_v4_linear_leak", Negative, LINEAR,
        "an_unreleased_linear_resource_is_refused", "test-v4-linear"),
    row("examples/fail_v4_linear_report", Negative, LINEAR,
        "reporting_while_holding_a_linear_resource_is_refused_with_its_reason",
        "test-v4-linear"),
    row("examples/fail_v4_linear_report_expr", Negative, LINEAR,
        "a_report_in_expression_position_while_holding_is_refused", "test-v4-linear"),
    row("examples/fail_v4_linear_select", Negative, LINEAR,
        "a_release_in_only_one_select_arm_is_refused", "test-v4-linear"),
    row("examples/fail_v4_linear_select_return", Negative, LINEAR,
        "a_return_in_a_select_arm_while_holding_is_refused", "test-v4-linear"),
    row("examples/v4_c_aligned_state", Positive, OUT_RECORD,
        "a_state_aligned_past_its_fields_reaches_the_provider_aligned",
        "test-v4-c-out-record"),
    row("examples/v4_c_buffer", Positive, BUFFER,
        "a_buffer_crosses_as_one_value_in_both_directions", "test-v4-c-buffer"),
    row("examples/v4_c_callback", Positive, CALLBACK,
        "c_invokes_a_fol_closure_during_the_call", "test-v4-c-callback"),
    row("examples/v4_c_callback_context_last", Positive, CALLBACK,
        "a_context_handed_back_last_reaches_the_closure_with_its_arguments",
        "test-v4-c-callback"),
    row("examples/v4_c_callback_context_slot", Positive, CALLBACK,
        "a_declared_context_slot_binds_an_ambiguous_callback_correctly",
        "test-v4-c-callback"),
    row("examples/v4_c_callback_kept", Positive, CALLBACK,
        "a_kept_callback_is_invoked_after_the_call_returns", "test-v4-c-callback"),
    row("examples/v4_c_callback_no_context", Positive, CALLBACK,
        "a_callback_without_a_context_is_invoked_during_the_call", "test-v4-c-callback"),
    row("examples/v4_c_callback_record_keeper", Positive, CALLBACK,
        "a_callback_kept_by_a_caller_owned_record_fires_from_a_later_call",
        "test-v4-c-callback"),
    row("examples/v4_c_callback_table", Positive, CALLBACK,
        "a_struct_of_callbacks_is_built_from_fol_closures", "test-v4-c-callback"),
    row("examples/v4_c_callback_text", Positive, CALLBACK,
        "a_callback_receives_text_as_its_own_string", "test-v4-c-callback"),
    row("examples/v4_c_callback_user_data", Positive, CALLBACK,
        "a_kept_callback_is_found_through_user_data_a_setter_installs",
        "test-v4-c-callback"),
    row("examples/v4_c_differential", Positive, PLATFORM,
        "every_scalar_survives_both_edges_of_its_range", "test-v4-c-platform"),
    row("examples/v4_c_export_buffers", Positive, "test/v4_c_export_module.rs",
        "lists_text_and_buffers_cross_both_ways", "test-v4-c"),
    row("examples/v4_c_export_callback", Positive, PLATFORM,
        "c_supplies_a_callback_that_fol_invokes", "test-v4-c-platform"),
    row("examples/v4_c_export_direct", Positive, "test/v4_c_export_module.rs",
        "a_plugin_has_the_signatures_that_its_host_fixed", "test-v4-c"),
    row("examples/v4_c_export_entry", Positive, PLATFORM,
        "an_entry_crosses_with_the_tags_its_variants_state", "test-v4-c-platform"),
    row("examples/v4_c_export_handle", Positive, PLATFORM,
        "c_owns_a_fol_handle_and_releases_it_once", "test-v4-c-platform"),
    row("examples/v4_c_export_module", Positive, "test/v4_c_export_module.rs",
        "c_uses_a_whole_module_with_handles_of_two_domains", "test-v4-c"),
    row("examples/v4_c_export_scalar", Positive, "test/v4_c_sanitize.rs",
        "the_scalar_export_surface_is_clean_under_sanitizers", "test-v4-sanitize-export"),
    row("examples/v4_c_export_values", Positive, "test/v4_c_export_module.rs",
        "values_cross_by_address_and_may_be_missing", "test-v4-c"),
    row("examples/v4_c_handle_array", Positive, HANDLE,
        "a_list_of_lent_handles_crosses_as_an_array_of_addresses", "test-v4-c-handle"),
    row("examples/v4_c_handle_fields", Positive, HANDLE,
        "a_handles_public_fields_are_read_through_a_borrowed_handle", "test-v4-c-handle"),
    row("examples/v4_c_handle_lifecycle", Positive, HANDLE,
        "a_handle_is_released_once_on_every_path", "test-v4-c-handle"),
    row("examples/v4_c_import_scalar", Positive, "test/v4_c_import.rs",
        "fol_calls_a_checked_c_scalar_library_and_observes_both_outcomes",
        "test-v4-c-import"),
    row("examples/v4_c_lua", Positive, "test/v4_c_lua.rs",
        "lua_calls_a_fol_closure_it_was_given", "test-v4-c-lua"),
    row("examples/v4_c_opaque_handle", Positive, HANDLE,
        "a_c_handle_is_created_borrowed_and_released_exactly_once", "test-v4-c-handle"),
    row("examples/v4_c_out_record", Positive, OUT_RECORD,
        "a_provider_fills_a_struct_fol_owns", "test-v4-c-out-record"),
    row("examples/v4_c_record", Positive, EXPORT,
        "a_record_crosses_as_a_c_struct_whose_layout_c_agrees_with", "test-v4-c"),
    row("examples/v4_c_record_upcast", Positive, OUT_RECORD,
        "a_derived_record_is_accepted_where_its_base_is_declared", "test-v4-c-out-record"),
    row("examples/v4_c_roundtrip_fol", Positive, "test/v4_c_roundtrip.rs",
        "a_fol_library_is_imported_back_through_the_ordinary_c_path", "test-v4-c-roundtrip"),
    row("examples/v4_c_roundtrip_values", Positive, "test/v4_c_roundtrip.rs",
        "a_fol_program_lends_its_values_to_a_fol_library", "test-v4-c-roundtrip"),
    row("examples/v4_c_sqlite", Positive, "test/v4_c_sqlite.rs",
        "fol_queries_a_real_sqlite_database_and_closes_it", "test-v4-c-sqlite"),
    row("examples/v4_c_string_arg", Positive, BUFFER,
        "fol_text_crosses_as_a_nul_terminated_string", "test-v4-c-buffer"),
    row("examples/v4_c_string_view", Positive, EXPORT,
        "borrowed_text_crosses_inbound_and_bad_views_are_refused", "test-v4-c"),
    row("examples/v4_c_union_event", Positive, OUT_RECORD,
        "a_provider_fills_a_tagged_union_fol_owns", "test-v4-c-out-record"),
    row("examples/v4_c_written_buffer", Positive, BUFFER,
        "a_written_buffer_comes_back_shortened_to_what_the_provider_wrote",
        "test-v4-c-buffer"),
    row("examples/v4_c_zlib", Positive, "test/v4_c_zlib.rs",
        "fol_calls_real_zlib_and_agrees_with_it", "test-v4-c-zlib"),
    row("examples/v4_contract_header", Positive, "test/v4_boundary_freeze.rs",
        "v4_contract_header_compiles_as_c", "test"),
    row("examples/v4_linear_handle", Positive, LINEAR,
        "a_linear_handle_is_released_by_a_call_or_by_an_explicit_discard", "test-v4-linear"),
];

fn read(relative: &str) -> String {
    std::fs::read_to_string(repo_root().join(relative))
        .unwrap_or_else(|error| panic!("{relative} should be readable: {error}"))
}

fn package_name(path: &str) -> &str {
    path.strip_prefix("examples/").unwrap_or(path)
}

/// Whether `text` names the package as a string literal: `"name"`,
/// `"examples/name"`, or a path below either.
fn names_package(text: &str, name: &str) -> bool {
    ["\"", "\"examples/"].iter().any(|opening| {
        text.match_indices(&format!("{opening}{name}"))
            .any(|(index, matched)| {
                matches!(
                    text[index + matched.len()..].chars().next(),
                    Some('"' | '/')
                )
            })
    })
}

/// Skip the literal or comment starting at `index`, returning the index after
/// it, or `None` when `index` starts neither.
fn skip_literal(bytes: &[u8], index: usize) -> Option<usize> {
    match bytes[index] {
        b'/' if bytes.get(index + 1) == Some(&b'/') => {
            let end = bytes[index..].iter().position(|byte| *byte == b'\n');
            Some(end.map_or(bytes.len(), |offset| index + offset))
        }
        b'"' => {
            let mut cursor = index + 1;
            while cursor < bytes.len() && bytes[cursor] != b'"' {
                cursor += if bytes[cursor] == b'\\' { 2 } else { 1 };
            }
            Some(cursor + 1)
        }
        b'r' if matches!(bytes.get(index + 1), Some(b'#' | b'"')) => {
            let hashes = bytes[index + 1..]
                .iter()
                .take_while(|byte| **byte == b'#')
                .count();
            if bytes.get(index + 1 + hashes) != Some(&b'"') {
                return None;
            }
            let closing = [b"\"".as_slice(), &vec![b'#'; hashes]].concat();
            let start = index + 2 + hashes;
            let end = bytes[start..]
                .windows(closing.len())
                .position(|window| window == closing.as_slice())?;
            Some(start + end + closing.len())
        }
        b'\'' if bytes.get(index + 1) == Some(&b'\\') => {
            let end = bytes[index + 2..].iter().position(|byte| *byte == b'\'')?;
            Some(index + 3 + end)
        }
        b'\'' if bytes.get(index + 2) == Some(&b'\'') => Some(index + 3),
        _ => None,
    }
}

/// The body of the top-level `fn name`, braces included.
fn function_body<'a>(source: &'a str, name: &str) -> Option<&'a str> {
    let signature = format!("fn {name}(");
    let mut lines = source.lines().scan(0usize, |offset, line| {
        let at = *offset;
        *offset += line.len() + 1;
        Some((at, line))
    });
    let (offset, _) = lines.find(|(_, line)| {
        let line = line
            .trim_start_matches("pub ")
            .trim_start_matches("pub(crate) ");
        line.starts_with(&signature)
    })?;
    let bytes = source.as_bytes();
    let open = offset + source[offset..].find('{')?;
    let mut depth = 0usize;
    let mut index = open;
    while index < bytes.len() {
        if let Some(next) = skip_literal(bytes, index) {
            index = next;
            continue;
        }
        match bytes[index] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&source[open..=index]);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// Whether `#[test]` sits directly above `fn name` in `source`.
fn is_test(source: &str, name: &str) -> bool {
    let lines: Vec<&str> = source.lines().collect();
    lines.iter().enumerate().any(|(index, line)| {
        line.starts_with(&format!("fn {name}("))
            && lines[..index]
                .iter()
                .rev()
                .map(|line| line.trim())
                .find(|line| !line.starts_with("///") && !line.starts_with("#[ignore"))
                == Some("#[test]")
    })
}

/// Identifiers called in `body` that name another top-level function of
/// `source`.
fn called_helpers<'a>(source: &'a str, body: &'a str) -> Vec<&'a str> {
    let mut helpers = BTreeSet::new();
    for (index, _) in body.match_indices('(') {
        let name_start = body[..index]
            .rfind(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
            .map_or(0, |at| at + 1);
        let name = &body[name_start..index];
        if !name.is_empty() && function_body(source, name).is_some() {
            helpers.insert(name);
        }
    }
    helpers.into_iter().collect()
}

/// Every `examples/<prefix>*` directory.
fn checked_in(prefixes: &[&str]) -> BTreeSet<String> {
    std::fs::read_dir(repo_root().join("examples"))
        .expect("examples directory should be readable")
        .map(|entry| entry.expect("example entry should be readable"))
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| prefixes.iter().any(|prefix| name.starts_with(prefix)))
        .map(|name| format!("examples/{name}"))
        .collect()
}

/// `[[test]]` paths in `Cargo.toml`, mapped to their target names.
fn cargo_test_targets() -> Vec<(String, String)> {
    let manifest = read("Cargo.toml");
    let mut targets = Vec::new();
    for block in manifest.split("[[test]]").skip(1) {
        let field = |key: &str| {
            block.lines().find_map(|line| {
                let value = line.trim().strip_prefix(key)?.trim().strip_prefix('=')?;
                Some(value.trim().trim_matches('"').to_string())
            })
        };
        if let (Some(name), Some(path)) = (field("name"), field("path")) {
            targets.push((path, name));
        }
    }
    targets
}

/// `[[test]]` target names that `cargo test` runs only when named, because
/// they declare `test = false`.
fn targets_off_by_default() -> BTreeSet<String> {
    let manifest = read("Cargo.toml");
    manifest
        .split("[[test]]")
        .skip(1)
        .filter(|block| {
            block
                .lines()
                .any(|line| line.trim().replace(' ', "") == "test=false")
        })
        .filter_map(|block| {
            block.lines().find_map(|line| {
                let value = line.trim().strip_prefix("name")?.trim().strip_prefix('=')?;
                Some(value.trim().trim_matches('"').to_string())
            })
        })
        .collect()
}

/// The Makefile target whose recipe runs `cargo test ... --test <name>`.
fn make_target_running(makefile: &str, test_target: &str) -> Option<String> {
    let mut current = None;
    for line in makefile.lines() {
        if let Some((target, _)) = line.split_once(':') {
            if !line.starts_with(['\t', ' ', '#']) && !target.contains(['=', '$', ' ']) {
                current = Some(target.to_string());
            }
        }
        let runs = line.starts_with('\t')
            && line.contains("cargo test")
            && line
                .split_whitespace()
                .collect::<Vec<_>>()
                .windows(2)
                .any(|pair| pair == ["--test", test_target]);
        if runs {
            return current;
        }
    }
    None
}

/// Every target `make verify` reaches, through prerequisites of prerequisites.
fn verify_prerequisites(makefile: &str) -> BTreeSet<String> {
    let prerequisites = |target: &str| -> Vec<String> {
        makefile
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{target}:")))
            .map(|rest| rest.split_whitespace().map(str::to_string).collect())
            .unwrap_or_default()
    };
    assert!(
        makefile.lines().any(|line| line.starts_with("verify:")),
        "the Makefile should declare `verify`"
    );
    let mut reached = BTreeSet::new();
    let mut pending = prerequisites("verify");
    while let Some(target) = pending.pop() {
        if reached.insert(target.clone()) {
            pending.extend(prerequisites(&target));
        }
    }
    reached
}

/// The lane that runs `file`: its own `[[test]]` target's Makefile lane, or
/// `test` for a module mounted into the `integration` target.
fn lane_for(file: &str, makefile: &str, targets: &[(String, String)]) -> Result<String, String> {
    if let Some((_, name)) = targets.iter().find(|(path, _)| path == file) {
        return make_target_running(makefile, name)
            .ok_or_else(|| format!("no Makefile target runs `--test {name}` ({file})"));
    }
    let file_name = file.rsplit('/').next().unwrap_or(file);
    let mounted = read("test/run_tests.rs").contains(&format!("#[path = \"{file_name}\"]"));
    if mounted
        && targets
            .iter()
            .any(|(path, name)| path == "test/run_tests.rs" && name == "integration")
    {
        Ok("test".to_string())
    } else {
        Err(format!(
            "{file} is neither a [[test]] target nor mounted by test/run_tests.rs"
        ))
    }
}

#[test]
fn every_v4_example_has_exactly_one_inventory_row() {
    let rows: Vec<&str> = V4_EXAMPLES.iter().map(|example| example.path).collect();
    let listed: BTreeSet<String> = rows.iter().map(|path| path.to_string()).collect();
    assert_eq!(
        rows.len(),
        listed.len(),
        "an example is listed more than once"
    );

    let present = checked_in(&["v4_", "fail_v4_"]);
    let unlisted: Vec<_> = present.difference(&listed).collect();
    let missing: Vec<_> = listed.difference(&present).collect();
    assert!(
        unlisted.is_empty(),
        "these V4 examples have no inventory row, so nothing is known to run them: {unlisted:#?}"
    );
    assert!(
        missing.is_empty(),
        "these inventory rows name examples that do not exist: {missing:#?}"
    );
}

#[test]
fn every_v4_example_role_matches_its_name() {
    for example in V4_EXAMPLES {
        let name = package_name(example.path);
        let expected = if name.starts_with("fail_") {
            Negative
        } else {
            Positive
        };
        assert_eq!(
            example.role, expected,
            "{}: role disagrees with its name",
            example.path
        );
    }
}

#[test]
fn every_v4_example_is_exercised_by_the_test_its_row_names() {
    let mut failures = Vec::new();
    for example in V4_EXAMPLES {
        let name = package_name(example.path);
        if example.file == "test/v4_doc_matrix.rs" {
            failures.push(format!("{}: the doc matrix runs no package", example.path));
            continue;
        }
        let source = read(example.file);
        if !is_test(&source, example.test) {
            failures.push(format!(
                "{}: {} has no #[test] fn {}",
                example.path, example.file, example.test
            ));
            continue;
        }
        let body = function_body(&source, example.test).expect("a test has a body");
        let exercised = names_package(body, name)
            || called_helpers(&source, body).into_iter().any(|helper| {
                function_body(&source, helper).is_some_and(|helper| names_package(helper, name))
            });
        if !exercised {
            failures.push(format!(
                "{}: {}::{} never names the package, nor does any helper it calls",
                example.path, example.file, example.test
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "unexercised V4 examples:\n{}",
        failures.join("\n")
    );
}

#[test]
fn every_v4_exercising_test_runs_under_make_verify() {
    let makefile = read("Makefile");
    let targets = cargo_test_targets();
    let off_by_default = targets_off_by_default();
    let verify = verify_prerequisites(&makefile);
    let mut failures = Vec::new();
    for example in V4_EXAMPLES {
        let in_workspace_test = verify.contains("test")
            && targets
                .iter()
                .any(|(path, name)| path == example.file && !off_by_default.contains(name));
        match lane_for(example.file, &makefile, &targets) {
            Ok(lane) if lane != example.lane => failures.push(format!(
                "{}: row says `make {}`, but {} runs under `make {lane}`",
                example.path, example.lane, example.file
            )),
            Ok(lane) if !verify.contains(&lane) && !in_workspace_test => failures.push(format!(
                "{}: `make {lane}` is not a prerequisite of `make verify`",
                example.path
            )),
            Ok(_) => {}
            Err(reason) => failures.push(format!("{}: {reason}", example.path)),
        }
    }
    assert!(
        failures.is_empty(),
        "V4 examples outside `make verify`:\n{}",
        failures.join("\n")
    );
}

#[test]
fn the_inventory_guards_detect_what_they_claim() {
    let source = "fn helper() {\n    stage(\"v4_alpha\");\n}\n\n#[test]\nfn case() {\n    let text = \"}{\";\n    helper();\n}\n";
    let body = function_body(source, "case").expect("case has a body");
    assert!(
        body.ends_with("helper();\n}"),
        "a brace inside a string must not end the body"
    );
    assert!(is_test(source, "case"));
    assert!(!is_test(source, "helper"));
    assert_eq!(called_helpers(source, body), vec!["helper"]);
    assert!(names_package(source, "v4_alpha"));
    assert!(
        !names_package(source, "v4_alp"),
        "a prefix of a name is not the name"
    );
    assert!(names_package("\"examples/v4_beta/build.fol\"", "v4_beta"));
    let off_by_default = targets_off_by_default();
    assert!(
        off_by_default.contains("v4_c_sanitize") && !off_by_default.contains("v4_c_buffer"),
        "`test = false` targets are read from Cargo.toml: {off_by_default:?}"
    );
}
