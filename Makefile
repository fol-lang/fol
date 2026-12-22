PROJECT_NAME := $(shell awk -F'"' '/^\[package\]/{package=1; next} package && /^name = /{print $$2; exit}' Cargo.toml)
PROJECT_CAP  := $(shell echo $(PROJECT_NAME) | tr '[:lower:]' '[:upper:]')
CURRENT_VERSION := $(shell awk -F'"' '/^\[workspace\.package\]/{w=1} w && /^version[[:space:]]*=/{print $$2; exit}' Cargo.toml)
LATEST_TAG   ?= $(shell git describe --tags --abbrev=0 2>/dev/null)
TOP_DIR      := $(CURDIR)
BUILD_DIR    := $(TOP_DIR)/target
DOCS_BUILD_DIR ?= $(BUILD_DIR)/book
# The repository predates an enforced workspace-wide rustfmt baseline.  Keep
# legacy untouched files stable while requiring every Rust file changed after
# this audited commit (including untracked additions) to be formatted.
RUSTFMT_BASELINE := d24f2bba44b0b6bd230d5c6f04f68f37cb506be6

ifeq ($(PROJECT_NAME),)
$(error Error: project name not found in Cargo.toml)
endif

$(info ------------------------------------------)
$(info Project: $(PROJECT_NAME))
$(info Version: $(CURRENT_VERSION))
$(info ------------------------------------------)

.PHONY: build build-runtime b compile c fmt f fmt-changed fmt-check lint run r test t test-crates test-editor test-fol test-integration test-network test-kernel-corpus print-version tree tree-test tree-check book-check interop-check interop-locked test-interop test-build-actions test-native abi-check test-v4-c test-v4-c-import test-v4-c-handle test-v4-c-callback test-v4-c-out-record test-v4-c-versioned test-v4-c-jansson test-v4-c-math test-v4-c-buffer test-v4-doc-matrix test-v4-c-shapes test-v4-c-zlib test-v4-c-sqlite test-v4-c-lua test-v4-c-expat test-v4-linear test-v4-sanitize test-v4-sanitize-export test-v4-sanitize-import test-v4-c-platform test-v4-c-roundtrip test-v4-c-release test-logic test-kernel test-proof verify verify-all help h clean docs release

# Resolved rather than hard-coded: NixOS has no /bin/bash, and the dev shell's
# bash is the one every recipe expects.
SHELL := $(shell command -v bash 2>/dev/null || echo /bin/bash)


RUNTIME_SRCS := $(shell find lang/execution/fol-runtime/src -type f 2>/dev/null)
RUNTIME_SO   := $(BUILD_DIR)/release/lib/libfol_runtime_c.so
RUNTIME_A    := $(BUILD_DIR)/release/lib/libfol_runtime_c.a

build: build-runtime
	@cargo build --release

build-runtime: $(RUNTIME_SO) $(RUNTIME_A)

$(RUNTIME_SO): $(RUNTIME_SRCS)
	@mkdir -p $(BUILD_DIR)/release/lib
	@rustc --crate-name fol_runtime --crate-type cdylib --edition=2021 -C opt-level=3 -C link-arg=-Wl,-soname,libfol_runtime_c.so lang/execution/fol-runtime/src/lib.rs -o $@

$(RUNTIME_A): $(RUNTIME_SRCS)
	@mkdir -p $(BUILD_DIR)/release/lib
	@rustc --crate-name fol_runtime --crate-type staticlib --edition=2021 -C opt-level=3 -C relocation-model=pic lang/execution/fol-runtime/src/lib.rs -o $@

b: build

compile:
	@cargo clean
	@make build

c: compile

fmt:
	@cargo fmt --all

f: fmt

fmt-changed:
	@set -eu; \
		git cat-file -e "$(RUSTFMT_BASELINE)^{commit}"; \
		mapfile -t files < <( \
			{ git diff --name-only --diff-filter=ACMR "$(RUSTFMT_BASELINE)" -- '*.rs'; \
			  git ls-files --others --exclude-standard -- '*.rs'; } | sort -u \
		); \
		if (($${#files[@]})); then \
			rustfmt --edition 2021 --config skip_children=true "$${files[@]}"; \
		fi

fmt-check:
	@set -eu; \
		git cat-file -e "$(RUSTFMT_BASELINE)^{commit}"; \
		mapfile -t files < <( \
			{ git diff --name-only --diff-filter=ACMR "$(RUSTFMT_BASELINE)" -- '*.rs'; \
			  git ls-files --others --exclude-standard -- '*.rs'; } | sort -u \
		); \
		if (($${#files[@]})); then \
			rustfmt --edition 2021 --check --config skip_children=true "$${files[@]}"; \
		fi

lint:
	@cargo clippy --all-targets --all-features -- -D warnings

ARGS ?=
DIR ?= $(TOP_DIR)

run:
	@cd $(DIR) && cargo run --manifest-path $(TOP_DIR)/Cargo.toml -- $(ARGS)

r: run

TREE_DIR ?= $(TOP_DIR)/lang/tooling/fol-editor/tree-sitter

tree:
	@cargo run --bin folc -- tool tree generate "$(TREE_DIR)"

tree-test: tree
	@set -eu; \
		cache="$$(mktemp -d "$${TMPDIR:-/tmp}/fol-tree-sitter-test.XXXXXX")"; \
		trap 'rm -rf "$$cache"' EXIT; \
		output="$$(cd "$(TREE_DIR)" && XDG_CACHE_HOME="$$cache" tree-sitter test)"; \
		printf '%s\n' "$$output"; \
		printf '%s\n' "$$output" | grep -Eq 'Total parses: [1-9][0-9]*; successful parses: [1-9][0-9]*; failed parses: 0;'

.PHONY: test-tree-check
test-tree-check:
	@bash tools/test-tree-bundle-check.sh

# Compare managed source files with a freshly generated temporary bundle.
tree-check: test-tree-check
	@set -eu; \
		cache="$$(mktemp -d "$${TMPDIR:-/tmp}/fol-tree-check.XXXXXX")"; \
		trap 'rm -rf "$$cache"' EXIT; \
		$(MAKE) --no-print-directory tree-test TREE_DIR="$$cache/bundle"; \
		bash tools/check-tree-bundle.sh "$(TREE_DIR)" "$$cache/bundle"; \
		cmp lang/tooling/fol-editor/queries/fol/highlights.scm "$$cache/bundle/queries/fol/highlights.scm"

# The book, built the way `make docs TYPE=mdbook` builds it, as a gate.
book-check:
	@$(MAKE) --no-print-directory docs TYPE=mdbook

interop-check:
	@bash tools/verify-interop-lock.sh
	@cargo test -p fol-interop -p fol-frontend --no-run

interop-locked:
	@bash tools/verify-interop-lock.sh --locked

# Every promoted lane is required, so a missing compiler fails the gate rather
# than quietly proving only the one that happens to be installed. The dev shell
# exports all three.
test-interop: interop-locked
	@set -eu; \
		test "$$(uname -s)" = Linux || { echo "H7 interop requires Linux" >&2; exit 1; }; \
		command -v realpath >/dev/null 2>&1 || { echo "H7 interop requires realpath" >&2; exit 1; }; \
		gcc="$${FOL_H7_GCC:-$$(command -v gcc || true)}"; \
		test -n "$$gcc" || { echo "H7 interop requires GCC; run inside 'nix develop'" >&2; exit 1; }; \
		clang="$${FOL_H7_CLANG:-$$(command -v clang || true)}"; \
		test -n "$$clang" || { echo "H7 interop requires clang; run inside 'nix develop'" >&2; exit 1; }; \
		musl="$${FOL_H7_MUSL_CC:-}"; \
		test -n "$$musl" || { echo "H7 interop requires FOL_H7_MUSL_CC; run inside 'nix develop'" >&2; exit 1; }; \
		FOL_H7_REQUIRED=1 \
		FOL_H7_GCC="$$(realpath "$$gcc")" \
		FOL_H7_CLANG="$$(realpath "$$clang")" \
		FOL_H7_MUSL_CC="$$(realpath "$$musl")" \
		cargo test -p fol-frontend --test interop_h7 -- --nocapture

.PHONY: test-musl-import-libc
test-musl-import-libc:
	@FOL_H7_REQUIRED=1 cargo test -p fol-frontend --test interop_h7 musl_static_c_import_resolves_provider_libc_calls -- --nocapture

.PHONY: test-socket-bytes
test-socket-bytes:
	@timeout --kill-after=2s 60s cargo test -p fol-runtime --test socket_bytes

.PHONY: test-field-width
test-field-width:
	@cargo test -p fol --test integration field_assignment_preserves_expected_integer_width

.PHONY: test-target-facts
test-target-facts:
	@cargo test -p fol-types --lib target::
	@cargo test -p fol-interop --lib toolchain::

.PHONY: test-freestanding-runtime
test-freestanding-runtime:
	@bash tools/test-freestanding-runtime.sh
	@cargo test -p fol-runtime --lib

.PHONY: test-board-image
test-board-image:
	@FOL_TEST_BOARD_REQUIRED=1 cargo test -p fol-frontend --test board_image


TEST_ARGS ?=

.PHONY: test-core-bitwise test-local-dependency test-git-alias-lock test-package-module-names test-git-default-refresh test-borrowed-each test-straight-line-routines
test-local-dependency:
	@cargo test -p fol-frontend --lib fetch_local_dependency
test-git-alias-lock:
	@cargo test -p fol-frontend --lib fetch_workspace_materializes_git_manifest_dependencies_and_writes_lockfile
test-git-default-refresh:
	@cargo test -p fol-package --lib default_git_revision_follows_remote_tip_and_head_branch
test-package-module-names:
	@cargo test -p fol-backend --lib same_display_name_packages
	@cargo test -p fol --test integration same_display_name_packages
test-borrowed-each:
	@cargo test -p fol --test integration each_over_borrowed_parameter
test-straight-line-routines:
	@cargo test -p fol-backend --lib straight_line_routines

test-core-bitwise:
	@cargo test -p fol-typecheck --lib core_bitwise
	@cargo test -p fol --test integration core_bitwise_runtime

# Every test binary except the release and sanitizer lanes (`test-logic`,
# `test-v4-sanitize`). It is the union of the four shards below, which CI runs
# as parallel lanes.
test:
	@cargo test --workspace $(TEST_ARGS)
	@cargo test -p fol --test integration $(TEST_ARGS)

# Every crate except `fol` and `fol-editor`.
test-crates:
	@cargo build --bin folc
	@cargo test --workspace --exclude fol --exclude fol-editor $(TEST_ARGS)

# The editor: tree-sitter, formatter, and LSP.
test-editor:
	@cargo test -p fol-editor --features tree-sitter $(TEST_ARGS)

# The `fol` package's unit tests and its C boundary lanes.
test-fol:
	@cargo test -p fol $(TEST_ARGS)

# The `fol` package's integration binary (`test/run_tests.rs`).
test-integration:
	@cargo test -p fol --test integration $(TEST_ARGS)

# The action graph and materializer gate. Separate from `test` because these
# exercise filesystem publication, process locks, and tool execution: a failure
# here means a build could publish a partial tree or run an untrusted binary,
# which is worth naming rather than burying in a workspace-wide run.
test-build-actions:
	@set -eu; \
		for module in action_graph action_trust materialize plan; do \
			cargo test -p fol-build "$$module::" || exit 1; \
		done

# The M3 native-product gate: builds real static and shared libraries and links
# a C program against them. Separate from `test` because a failure here means a
# library FOL claims to produce is not one a C consumer can link -- worth naming
# rather than burying in a workspace-wide run.
test-native:
	@cargo test -p fol --test native -- --nocapture

# The M5 C export gate: a real C program links the installed FOL library and
# calls every scalar export through the generated header. A failure here means
# the FOL -> C path is broken somewhere a unit test cannot see.
test-v4-c:
	@cargo test -p fol --test v4_c_export -- --nocapture

# M6's C import slice: bind a real header against a real archive, build a FOL
# program that calls it, and run it. Needs FOL_INTEROP_GCC/FOL_INTEROP_TEMP;
# skips without them unless FOL_H7_REQUIRED is set.
test-v4-c-import:
	@cargo test -p fol --test v4_c_import -- --nocapture

# The logicals gate: the 60,000-case differential suite (semi-naive against the
# naive reference), the runtime cross-checks, and the end-to-end suite --
# generated rule sets compiled by folc and answered against the reference --
# with the compiled 10,000-edge transitive-closure budget, all in release. The
# acceptance programs under test/logic run with `make test`.
test-logic:
	@set -eu; \
		FOL_LOGIC_CASES=10000 FOL_LOGIC_CASE_OFFSET=0 cargo test --release -p fol-logic; \
		cargo test --release -p fol-runtime --test logic -- --nocapture; \
		FOL_LOGIC_E2E_CASES=40 cargo test --release -p fol --test v5_logic -- --nocapture

.PHONY: test-logic-campaign test-logic-rule-shard
LOGIC_CAMPAIGN_CASES ?= 16667
LOGIC_CAMPAIGN_OFFSET ?= 100000
LOGIC_CAMPAIGN_FILTER ?=
test-logic-campaign:
	@FOL_LOGIC_CASES=$(LOGIC_CAMPAIGN_CASES) FOL_LOGIC_CASE_OFFSET=$(LOGIC_CAMPAIGN_OFFSET) cargo test --release -p fol-logic --test differential $(LOGIC_CAMPAIGN_FILTER) -- --nocapture

test-logic-rule-shard:
	@cargo test --locked --release -p fol --test v5_logic -- compiled_rule_campaign_shard --ignored --exact --nocapture

# The proof-kernel gate: the core export accepted, one rejection per kernel
# rule, fuzzed export text that never panics, and a dependency-free crate.
test-kernel:
	@cargo test -p fol-kernel

# The prover gate: the core-tactic corpus, the same statements re-proved with
# automation, the lia corpus with its false goals, and the negative corpus,
# each accepted theorem re-checked in a fresh kernel; then the end-to-end
# lane: proofs in `fol code check` and `build`, the acceptance and rejection
# programs, `fol tool proof`, the erasure gate over every example, and the
# Proofs chapter.
test-proof:
	@cargo test -p fol-proof
	@cargo test --test integration -- v5_surface v5_acceptance the_proofs_chapter

.PHONY: test-proof-cache
test-proof-cache:
	@cargo test -p fol-proof --test cache_binding --test api

.PHONY: test-process-input
test-process-input:
	@cargo test -p fol-runtime --test process_input

.PHONY: test-process-input-musl
test-process-input-musl:
	@cargo test -p fol-runtime --test process_input --target x86_64-unknown-linux-musl

.PHONY: test-child-lifecycle test-child-lifecycle-musl
.PHONY: test-file-stream-errors
test-file-stream-errors:
	@cargo test -p fol-runtime --test file_stream_errors

.PHONY: test-process-pipes-runtime test-process-pipes-musl test-process-pipes test-process-pipe-purity
test-process-pipe-purity:
	@cargo test -p fol-typecheck process_pipe_intrinsics_are_procedural_not_pure

test-process-pipes-runtime:
	@cargo test -p fol-runtime --test process_pipes --test file_stream_errors -- --test-threads=1

test-process-pipes-musl:
	@cargo test -p fol-runtime --test process_pipes --test file_stream_errors --target x86_64-unknown-linux-musl -- --test-threads=1

test-process-pipes: test-process-pipes-runtime
	@cargo test -p fol-runtime --lib process_pipe
	@cargo test -p fol-intrinsics
	@cargo test -p fol-typecheck process_pipe
	@cargo test --test integration process_pipes_compile_and_preserve_binary_data

test-child-lifecycle:
	@cargo test -p fol-runtime --test child_lifecycle -- --test-threads=1

test-child-lifecycle-musl:
	@cargo test -p fol-runtime --test child_lifecycle --target x86_64-unknown-linux-musl -- --test-threads=1

.PHONY: test-string-byte
test-string-byte:
	@cargo test -p fol-lower string_byte_observation
	@cargo test -p fol-backend string_byte_observation
	@cargo test -p fol-runtime string_byte_observation
	@cargo test --test integration -- string_byte_observation_preserves_order_and_large_scans

.PHONY: test-mutex-scope
test-mutex-scope:
	@cargo test -p fol-typecheck mutex_scope_tests
	@cargo test --test integration -- mutex_scope_survives_branches_at_runtime

# The ASan/UBSan boundary lane, both directions, with leak detection on. Each
# half has deliberate-violation controls and fails when it ran fewer tests than
# it owns, so neither can pass by not running. Skips with a message when no
# sanitizer-capable compiler is present, unless FOL_H7_REQUIRED is set.
test-v4-sanitize: test-v4-sanitize-export test-v4-sanitize-import

# Export: each checked-in C consumer compiled with sanitizers and linked
# against the FOL static library.
test-v4-sanitize-export:
	@bash tools/sanitize-lane.sh test-v4-sanitize-export 5 cargo test -p fol --test v4_c_sanitize -- --nocapture --skip import_side::

# Import: each hermetic C provider compiled with sanitizers, the FOL program
# built with `--sanitize address,undefined`, and the run-time `fail_v4_*`
# negatives asserted to fail for their own reason.
test-v4-sanitize-import:
	@bash tools/sanitize-lane.sh test-v4-sanitize-import 4 cargo test -p fol --test v4_c_sanitize import_side:: -- --nocapture

# M7.4's linear resource gate: a handle released two ways, and the three
# refusals (leak, report-while-holding, one-sided branch) with their reasons.
test-v4-linear:
	@cargo test -p fol --test v4_linear -- --nocapture

# M7.4 opaque C handles: a real provider, a real bind, and the four misuses
# C cannot catch at all. Skips without a C toolchain unless FOL_H7_REQUIRED.
test-v4-c-handle:
	@cargo test -p fol --test v4_c_handle -- --nocapture

# M7.5 synchronous callbacks: C invoking a FOL closure, the trampoline's
# containment, and the one canonical shape that is imported.
test-v4-c-callback:
	@cargo test -p fol --test v4_c_callback -- --nocapture

# M13 buffers: a pointer/length pair crossing as one FOL value, in both
# directions, with the length derived rather than passed beside it.
test-v4-c-buffer:
	@cargo test -p fol --test v4_c_buffer -- --nocapture

# The boundary docs against the examples that prove the boundary. M9 claimed
# the README, architecture, and book presented the shipped matrix; four
# milestones later they described where the boundary used to be, and nothing
# was checking. This is what checks.
test-v4-doc-matrix:
	@cargo test -p fol --test v4_doc_matrix -- --nocapture

# The C boundary's shape: every construct a real header contains, and what the
# boundary does with each. Binding is not the gate a caller meets, so each
# accepted row is also mounted.
test-v4-c-shapes:
	@cargo test -p fol --test v4_c_shapes -- --nocapture

# The completion rule: a real library, its own header, the system's own
# archive, and answers the rest of the world agrees with.
test-v4-c-zlib:
	@cargo test -p fol --test v4_c_zlib -- --nocapture

# The same rule for the value a library hands out: SQLite's connection is an
# opaque handle reached through a `sqlite3 **` out-parameter, held as a linear
# resource, and released exactly once.
test-v4-c-sqlite:
	@cargo test -p fol --test v4_c_sqlite -- --nocapture

# A version-scripted shared library: an unversioned reference binds the
# default version, as the dynamic linker resolves it.
test-v4-c-versioned:
	@cargo test -p fol --test v4_c_versioned -- --nocapture

# A fourth real library: jansson, whose complete json_t struct is used as an
# opaque ref-counted handle over versioned symbols.
test-v4-c-jansson:
	@cargo test -p fol --test v4_c_jansson -- --nocapture

# A header that includes glibc's <math.h>, whose declarations are built from
# prescanned ## chains; the library links libm and runs it.
test-v4-c-math:
	@cargo test -p fol --test v4_c_math -- --nocapture

# A record the provider fills through an out-parameter: FOL passes a mutable
# loan of a value it owns and reads the writes back.
test-v4-c-out-record:
	@cargo test -p fol --test v4_c_out_record -- --nocapture

# A kept callback whose first argument is its keeper: Lua's C functions
# receive the state that holds them, and FOL's closure receives it as a
# borrowed handle. Skips without a system Lua 5.4 archive.
test-v4-c-lua:
	@cargo test -p fol --test v4_c_lua -- --nocapture

# A real expat: a kept handler found through XML_SetUserData, handed the
# comment text. Stages the system shared library and its loader-resolved
# dependencies; skips without one.
test-v4-c-expat:
	@cargo test -p fol --test v4_c_expat -- --nocapture

# M9's platform lane: SONAME/runtime-lookup behaviour of an installed shared
# library, its dynamic export set, and cache isolation between concurrent
# builds. Skips the inspection tests when readelf/nm are absent.
test-v4-c-platform:
	@cargo test -p fol --test v4_c_platform -- --nocapture

# M9's round trip: build a FOL library, install it, and import it back through
# the ordinary C path in a separate package. Needs a C toolchain.
test-v4-c-roundtrip:
	@cargo test -p fol --test v4_c_roundtrip -- --nocapture

# M9's release lane: pack an installed prefix into an archive, extract it in a
# clean directory, and build C consumers against only what came out of it.
test-v4-c-release:
	@cargo test -p fol --test v4_c_release -- --nocapture

# The ABI model gate: the canonical type vocabulary, the classifier's required
# negative cases, the verifier, the manifest encoding, and the two fingerprints.
# Separate from `test` because a failure here means the compiler's idea of the C
# boundary moved, which every later milestone builds on.
abi-check:
	@set -eu; \
		cargo test -p fol-abi; \
		cargo test -p fol-backend "abi::"

# Ignored integration tests that fetch real repositories over the network.
# Run on demand or via .github/workflows/network.yml; other opt-in #[ignore]
# suites (such as test-kernel-corpus and test-logic-rule-shard) have their own targets.
test-network:
	@cargo test -p fol --test integration -- $(TEST_ARGS) --ignored

# The pinned Lean Init export and archived Kernel Arena verdicts.
test-kernel-corpus:
	@status=0; \
		cargo test --release -p fol-kernel --test lean_core -- --ignored --exact lean_core_export_is_accepted --nocapture || status=$$?; \
		cargo test --release -p fol-kernel --test lean_core -- --ignored --exact lean_kernel_arena_matches_archived_expectations --nocapture || status=$$?; \
		exit $$status

print-version:
	@echo $(CURRENT_VERSION)

t: test

# Every gate once: `test`, plus the lanes whose binaries `test` does not run.
verify: fmt-check lint test test-logic test-v4-sanitize interop-check test-interop tree-check book-check test-freestanding-runtime

verify-all: verify test-network test-kernel-corpus

help:
	@echo
	@echo "Usage: make [target]"
	@echo
	@echo "Available targets:"
	@echo "  build        Build project"
	@echo "  compile      Configure and generate build files"
	@echo "  fmt          Format the Rust workspace"
	@echo "  fmt-changed  Format Rust files changed after the audited baseline"
	@echo "  fmt-check    Check the incremental Rust formatting baseline"
	@echo "  lint         Run Clippy for all targets and features"
	@echo "  run          Run the main executable"
	@echo "  tree         Regenerate the checked-in tree-sitter bundle"
	@echo "  tree-test    Regenerate and run non-empty tree-sitter corpus tests"
	@echo "  tree-check   tree-test, then fail if the bundle differs from its generator"
	@echo "  book-check   Build the mdbook book as a gate"
	@echo "  test-v4-*    One C-boundary lane each (c, c-import, c-handle, c-callback,"
	@echo "               c-out-record, c-versioned, c-jansson, c-math, c-buffer,"
	@echo "               doc-matrix, c-shapes, c-zlib, c-sqlite, c-lua, c-expat, linear,"
	@echo "               sanitize, sanitize-export, sanitize-import, c-platform,"
	@echo "               c-roundtrip, c-release)"
	@echo "  interop-check Verify the sibling lock and compile the H7 integration"
	@echo "  interop-locked Require exact clean sibling revisions and remotes"
	@echo "  test-interop Run the required Linux/GCC H7 link-and-run smoke"
	@echo "  test-freestanding-runtime Check freestanding runtime compilation without std"
	@echo "  test-logic   Run the logicals differential, end-to-end, and closure-budget suites"
	@echo "  test-kernel  Run the proof-kernel corpus, negative, and fuzz gate"
	@echo "  test-proof   Run the prover's core, automation, lia, and negative corpora"
	@echo "  test         Run every test binary outside the release and sanitizer lanes"
	@echo "  test-crates  Run the tests of every crate except fol and fol-editor"
	@echo "  test-editor  Run the editor's tree-sitter, formatter, and LSP tests"
	@echo "  test-fol     Run the fol package's unit tests and C boundary lanes"
	@echo "  test-integration Run the fol package's integration binary"
	@echo "  test-network Run the network-dependent ignored tests"
	@echo "  test-kernel-corpus Check Lean's whole core export and the kernel arena (network)"
	@echo "  verify       Run the complete non-mutating repository gate"
	@echo "  verify-all   Run verify plus the network-dependent tests"
	@echo "  docs         Build documentation in target/book (TYPE=mdbook|rustdoc)"
	@echo "  release      Create a new release (TYPE=patch|minor|major)"
	@echo

h : help

clean:
	@echo "Cleaning build directory..."
	@rm -rf $(BUILD_DIR)
	@echo "Build directory cleaned."

docs:
ifeq ($(TYPE),mdbook)
	@command -v mdbook >/dev/null 2>&1 || { echo "mdbook is not installed. Please install it first."; exit 1; }
	@mdbook build $(TOP_DIR)/book --dest-dir $(DOCS_BUILD_DIR)
	@echo "Documentation written to $(DOCS_BUILD_DIR)"
else ifeq ($(TYPE),rustdoc)
	@cargo doc --workspace --no-deps
	@echo "API documentation written to target/doc"
else
	$(error Invalid documentation type. Use 'make docs TYPE=mdbook' or 'make docs TYPE=rustdoc')
endif

TYPE ?= patch
HAS_REL := $(shell command -v git-rel 2>/dev/null)

release:
	@if [ -z "$(HAS_REL)" ]; then \
		echo "git-rel is not installed. Please install it first."; \
		exit 1; \
	fi
	@if [ -z "$(TYPE)" ]; then \
		echo "Release type not specified. Use 'make release TYPE=[patch|minor|major|m.m.p]'"; \
		exit 1; \
	fi
	@git rel $(TYPE)
