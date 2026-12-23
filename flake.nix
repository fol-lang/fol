{
  description = "FOL development shell";

  nixConfig = {
    extra-substituters = [ "https://cache.bresilla.com/bresilla" ];
    extra-trusted-public-keys = [
      "bresilla:zsecaZYIrjCJQS4AuGPmEVU5PRkiMmB/Mds3KaCzTvE="
    ];
  };

  inputs = {
    # Pinned to a release branch so the toolchain around Rust (tree-sitter,
    # mdbook, gcc) does not drift under the pinned compiler.
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-25.05";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, flake-utils, rust-overlay }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
    in
    flake-utils.lib.eachSystem systems (system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ (import rust-overlay) ];
        };
        # One source of truth for the Rust version: this flake. Nothing reads a
        # rustup toolchain file, so a checkout that never installs rustup builds
        # exactly what CI builds.
        rustVersion = "1.89.0";
        rustToolchain = pkgs.rust-bin.stable.${rustVersion}.default.override {
          extensions = [ "rust-src" "rustfmt" "clippy" ];
          # Release binaries are static musl so one artifact runs on any Linux.
          targets = [
            "x86_64-unknown-linux-musl"
            "aarch64-unknown-linux-musl"
            "thumbv7em-none-eabi"
            "riscv64gc-unknown-none-elf"
            "wasm32-unknown-unknown"
          ];
        };

        # fol-editor regenerates the grammar with this CLI and then asserts
        # against the bytes it produces, so the version is an exact pin rather
        # than a floor -- nixpkgs ships 0.25.3, which emits an older parser ABI
        # and fails 33 of those tests. Same version CI installs, and the one
        # `fol tool` refuses to run without.
        treeSitterVersion = "0.26.8";
        treeSitterAsset = {
          x86_64-linux = {
            name = "linux-x64";
            hash = "sha256-l1SjKADwuXAVJ4LfF3tKR8cR405lGnrOs4TYvSn6E24=";
          };
          aarch64-linux = {
            name = "linux-arm64";
            hash = "sha256-4znWUzsggw3RZm/jIK/4XTAbP1mWSjg2hwt39IJ/mhc=";
          };
        }.${system} or (throw "FOL is linux-only; no tree-sitter CLI pinned for ${system}");
        treeSitterCli = pkgs.stdenv.mkDerivation {
          pname = "tree-sitter";
          version = treeSitterVersion;
          src = pkgs.fetchurl {
            url = "https://github.com/tree-sitter/tree-sitter/releases/download/"
              + "v${treeSitterVersion}/tree-sitter-${treeSitterAsset.name}.gz";
            inherit (treeSitterAsset) hash;
          };
          dontUnpack = true;
          nativeBuildInputs = [ pkgs.autoPatchelfHook pkgs.gzip ];
          buildInputs = [ pkgs.stdenv.cc.cc.lib ];
          installPhase = ''
            runHook preInstall
            mkdir -p "$out/bin"
            gzip -dc "$src" > "$out/bin/tree-sitter"
            chmod +x "$out/bin/tree-sitter"
            runHook postInstall
          '';
        };

        # `make verify` needs more than a Rust compiler: build scripts need a
        # C toolchain, fol-editor's tests shell out to the tree-sitter CLI,
        # `make docs` needs mdbook, and the H7 interop smoke needs gcc.
        commonPackages = with pkgs; [
          rustToolchain
          rust-analyzer
          llvmPackages.lldb
          gcc
          # clang is a promoted interop compiler family, so the smoke and LINC
          # own clang observation path need a real one on PATH.
          clang
          binutils
          # The SQLite and zlib lanes link the system's own static archives,
          # and CI runs with `FOL_H7_REQUIRED=1`, which turns a missing provider
          # from a skip into a failure. nixpkgs builds SQLite shared-only and
          # keeps zlib's archive in a separate output, so both are declared.
          (sqlite.overrideAttrs (_: { dontDisableStatic = true; }))
          zlib.static
          # The expat, Lua and jansson lanes bind the system library the same
          # way; jansson had already been collected out of the store.
          expat
          expat.dev
          lua5_4
          jansson
          jansson.dev
          zeromq
          gnumake
          pkg-config
          git
          curl
          jq
          treeSitterCli
          mdbook
        ];

        # Release binaries link against musl so one artifact runs on any Linux.
        # The musl C toolchain is the linker, so this needs more than the Rust
        # target.
        muslTarget = {
          x86_64-linux = "x86_64-unknown-linux-musl";
          aarch64-linux = "aarch64-unknown-linux-musl";
        }.${system} or (throw "no musl release target pinned for ${system}");
        muslCc = "${pkgs.pkgsMusl.stdenv.cc}/bin/cc";
        # Tests build programs for AArch64 and firmware for Cortex-M and RV64,
        # and run them under QEMU.
        crossTools = system == "x86_64-linux";
        aarch64Cc = pkgs.pkgsCross.aarch64-multiplatform.stdenv.cc;
        cortexMCc = pkgs.pkgsCross.arm-embedded.stdenv.cc;
        # Cargo spells its per-target overrides with an upper-snake triple.
        muslKey = builtins.replaceStrings [ "-" ] [ "_" ] (pkgs.lib.toUpper muslTarget);
        # One source of truth for the package version: the workspace manifest.
        # Parsed rather than duplicated, so a release cannot ship a package
        # whose version disagrees with the crate it built.
        folVersion = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;

        # The installable FOL toolchain.
        #
        # An installed toolchain finds its payloads next to the running binary:
        # `<bin>/std` for the standard library and `<bin>/runtime` for the
        # runtime crate the backend compiles against. That is the layout
        # `fol self install` produces, so a nix-installed compiler resolves
        # packages exactly the way a self-installed one does.
        # Built with the pinned toolchain rather than nixpkgs' default rustc:
        # the interop crates require 1.89, and a package that silently used a
        # different compiler than `make verify` did would not be the same build.
        folRust = pkgs.rust-bin.stable.${rustVersion}.minimal;
        folRustPlatform = pkgs.makeRustPlatform {
          cargo = folRust;
          rustc = folRust;
        };

        folPackage = folRustPlatform.buildRustPackage {
          pname = "fol";
          version = folVersion;

          # Only what the build reads. A bare `./.` copies the working tree
          # into the store, and a developer checkout carries a `target/`
          # directory that can reach tens of gigabytes -- fine for a `github:`
          # input, where nix sees only tracked files, and ruinous for a
          # `path:` one, where it sees everything.
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              # Everything the workspace compiles, including the standard
              # library.
              ./lang
              # `fol-editor` embeds this showcase with `include_str!`, so it is
              # a compile-time input rather than a test fixture.
              ./test/apps/showcases/full_v1_showcase/app/main.fol
            ];
          };

          cargoLock = {
            lockFile = ./Cargo.lock;
            # The interop stack is pinned by git revision rather than published
            # to crates.io, so each git source needs its own fixed-output hash.
            outputHashes = {
              "follang-asma-0.1.0" = "sha256-YJunnN+oDWdHP9WJOTyu3n6xVU8FxSPV1/Eo5H7dPzk=";
              "follang-gerc-0.1.0" = "sha256-0lWawOfx/m3hUCX5iDSWc5jFDrtpbq4XS+lvyKpP6w8=";
              "follang-linc-0.1.0" = "sha256-vhBxjwis9nVIFgyqyH8Q+pC4IkugaY0U/beIH8RpjNc=";
              "follang-parc-0.16.0" = "sha256-U95c6DrOiy/UhpF2VgcMnUbOSKAcE3p4r4u58SBOeZ0=";
            };
          };

          cargoBuildFlags = [ "--bin" "folc" "--bin" "fol" "--features" "tree-sitter" ];

          doCheck = false;

          nativeBuildInputs = [ pkgs.makeWrapper treeSitterCli ];

          postInstall = ''
            mkdir -p "$out/bin/std"
            cp -r lang/library/std/. "$out/bin/std/"

            mkdir -p "$out/bin/runtime"
            cp lang/execution/fol-runtime/Cargo.toml "$out/bin/runtime/Cargo.toml"
            cp -r lang/execution/fol-runtime/src "$out/bin/runtime/src"

            mkdir -p "$out/lib/fol/toolchains/v${folVersion}"
            ln -s "$out/bin/folc" "$out/lib/fol/toolchains/v${folVersion}/folc"
            ln -s "$out/bin/std" "$out/lib/fol/toolchains/v${folVersion}/std"
            ln -s "$out/bin/runtime" "$out/lib/fol/toolchains/v${folVersion}/runtime"

            wrapProgram "$out/bin/folc" \
              --prefix PATH : "${pkgs.lib.makeBinPath [ folRust pkgs.gcc pkgs.clang pkgs.binutils pkgs.pkg-config treeSitterCli ]}"
            wrapProgram "$out/bin/fol" \
              --set-default FOL_SYSTEM_TOOLCHAINS "$out/lib/fol/toolchains" \
              --prefix PATH : "${pkgs.lib.makeBinPath [ folRust pkgs.gcc pkgs.clang pkgs.binutils pkgs.pkg-config treeSitterCli ]}"
          '';

          doInstallCheck = true;
          installCheckPhase = ''
            runHook preInstallCheck
            test "$("$out/bin/folc" --version)" = "fol ${folVersion}"
            test "$("$out/bin/fol" --version)" = "fol ${folVersion}"
            "$out/bin/fol" --help >/dev/null
            test "$("$out/bin/fol" self version)" = "fol ${folVersion} (toolchain manager)"
            "$out/bin/fol" self --help >/dev/null
            test -d "$out/bin/std"
            test -d "$out/bin/runtime"
            test ! -e "$out/bin/runtime/tests"
            tree_dir="$(mktemp -d)"
            "$out/bin/folc" tool tree generate "$tree_dir" >/dev/null
            test -f "$tree_dir/tree-sitter.json"
            test -f "$tree_dir/src/grammar.json"
            rm -rf "$tree_dir"
            runHook postInstallCheck
          '';

          meta = with pkgs.lib; {
            description = "The FOL programming language compiler and toolchain";
            homepage = "https://github.com/fol-lang/fol";
            mainProgram = "fol";
            platforms = systems;
          };
        };
      in
      {
        packages = {
          default = folPackage;
          fol = folPackage;
        };

        apps.default = {
          type = "app";
          program = "${folPackage}/bin/fol";
          meta.description = "Run the FOL CLI";
        };
        apps.folc = {
          type = "app";
          program = "${folPackage}/bin/folc";
          meta.description = "Run the FOL compiler";
        };
        apps.fol = self.apps.${system}.default;

        checks = {
          fol = folPackage;
        };

        devShells.default = pkgs.mkShell {
          strictDeps = true;
          packages = commonPackages ++ pkgs.lib.optionals crossTools [ pkgs.qemu pkgs.bun ];
          buildInputs = [ pkgs.zeromq ];

          RUST_SRC_PATH = "${rustToolchain}/lib/rustlib/src/rust/library";

          shellHook = ''
            export PATH="$PATH:$PWD:$PWD/target/debug:$PWD/target/release"
            export PKG_CONFIG_PATH="${pkgs.zeromq}/lib/pkgconfig''${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
            export FOL_H7_GCC="${pkgs.gcc.cc}/bin/gcc"
            export FOL_INTEROP_GCC="${pkgs.gcc}/bin/gcc"
            export FOL_H7_MUSL_CC="${muslCc}"
            export FOL_H7_CLANG="${pkgs.clang}/bin/clang"
            export FOL_FREESTANDING_RUSTC="${rustToolchain}/bin/rustc"
            export CC_${builtins.replaceStrings [ "-" ] [ "_" ] muslTarget}="${muslCc}"
          '' + pkgs.lib.optionalString crossTools ''
            export CC_aarch64_unknown_linux_gnu="${aarch64Cc}/bin/aarch64-unknown-linux-gnu-gcc"
            export CC_thumbv7em_none_eabi="${cortexMCc}/bin/arm-none-eabi-gcc"
          '';
        };

        # `nix develop .#release` is what the release workflow builds in.
        devShells.release = pkgs.mkShell ({
          strictDeps = true;
          packages = commonPackages;

          CARGO_BUILD_TARGET = muslTarget;
          RUST_SRC_PATH = "${rustToolchain}/lib/rustlib/src/rust/library";
        } // {
          "CC_${builtins.replaceStrings [ "-" ] [ "_" ] muslTarget}" = muslCc;
          "CARGO_TARGET_${muslKey}_LINKER" = muslCc;
        });
      });
}
