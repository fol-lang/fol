use crate::{BackendError, BackendErrorKind, BackendResult};
use std::path::Path;

/// The directories below an output root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendBuildPaths {
    pub output_root: String,
    pub build_root: String,
    pub bin_root: String,
    pub runtime_root: String,
}

impl BackendBuildPaths {
    /// Creates the directories.
    pub fn prepare(output_root: &Path) -> BackendResult<Self> {
        let build_root = output_root.join("fol-backend");
        let bin_root = output_root.join("bin");
        let runtime_root = build_root.join("runtime");
        for directory in [&build_root, &bin_root, &runtime_root] {
            std::fs::create_dir_all(directory).map_err(|error| {
                BackendError::new(
                    BackendErrorKind::EmissionFailure,
                    format!(
                        "failed to create backend output dir '{}': {error}",
                        directory.display()
                    ),
                )
            })?;
        }
        Ok(Self {
            output_root: output_root.display().to_string(),
            build_root: build_root.display().to_string(),
            bin_root: bin_root.display().to_string(),
            runtime_root: runtime_root.display().to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendArtifact {
    CompiledBinary {
        /// The directory with the intermediate files, when the build keeps it.
        build_dir: Option<String>,
        binary_path: String,
    },
    FirmwareImage {
        image_path: String,
        link_map_path: String,
        board: fol_types::TargetBoard,
    },
    BrowserModule {
        module_path: String,
        abi_path: String,
    },
}

impl BackendArtifact {
    /// One line naming the files of the artifact.
    pub fn summary(&self) -> String {
        match self {
            Self::CompiledBinary { binary_path, .. } => {
                format!("compiled binary={binary_path}")
            }
            Self::FirmwareImage {
                board,
                image_path,
                link_map_path,
            } => format!(
                "compiled firmware for {} image={image_path} map={link_map_path}",
                board.as_str()
            ),
            Self::BrowserModule {
                module_path,
                abi_path,
            } => format!("compiled browser module wasm={module_path} abi={abi_path}"),
        }
    }
}

/// What the backend is asked to produce.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BackendProductKind {
    Executable,
    TestExecutable,
    StaticLibrary,
    SharedLibrary,
    Object,
}

impl BackendProductKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Executable => "executable",
            Self::TestExecutable => "test-executable",
            Self::StaticLibrary => "static-library",
            Self::SharedLibrary => "shared-library",
            Self::Object => "object",
        }
    }

    /// Whether the product has a `main` and can be executed.
    pub const fn has_entry_point(self) -> bool {
        matches!(self, Self::Executable | Self::TestExecutable)
    }

    /// The file name this product takes on `target`.
    pub fn output_file_name(self, artifact: &str, target: &fol_types::ResolvedTarget) -> String {
        match self {
            Self::Executable | Self::TestExecutable => target.executable_file_name(artifact),
            Self::StaticLibrary => target.archive_file_name(artifact),
            Self::SharedLibrary => target.shared_library_file_name(artifact),
            Self::Object => format!("{artifact}.o"),
        }
    }
}

#[cfg(test)]
mod product_kind_tests {
    use super::BackendProductKind;

    #[test]
    fn only_executables_have_an_entry_point() {
        assert!(BackendProductKind::Executable.has_entry_point());
        assert!(BackendProductKind::TestExecutable.has_entry_point());
        for kind in [
            BackendProductKind::StaticLibrary,
            BackendProductKind::SharedLibrary,
            BackendProductKind::Object,
        ] {
            assert!(!kind.has_entry_point(), "{kind:?}");
        }
    }

    #[test]
    fn output_names_follow_the_target() {
        let linux = fol_types::ResolvedTarget::resolve("x86_64-unknown-linux-gnu").unwrap();
        assert_eq!(
            BackendProductKind::Executable.output_file_name("app", &linux),
            "app"
        );
        assert_eq!(
            BackendProductKind::StaticLibrary.output_file_name("core", &linux),
            "libcore.a"
        );
        assert_eq!(
            BackendProductKind::SharedLibrary.output_file_name("core", &linux),
            "libcore.so"
        );

        let msvc = fol_types::ResolvedTarget::resolve("x86_64-pc-windows-msvc").unwrap();
        assert_eq!(
            BackendProductKind::Executable.output_file_name("app", &msvc),
            "app.exe"
        );
        assert_eq!(
            BackendProductKind::StaticLibrary.output_file_name("core", &msvc),
            "core.lib"
        );
    }
}
