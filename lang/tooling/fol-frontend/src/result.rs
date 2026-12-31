use crate::progress::ProgressSummary;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrontendArtifactKind {
    WorkspaceRoot,
    PackageRoot,
    BuildRoot,
    CacheRoot,
    Binary,
    FirmwareImage,
    WasmModule,
    WasmScript,
    LinkMap,
    /// A `.a`/`.lib` static archive.
    StaticLibrary,
    /// A `.so`/`.dylib`/`.dll` shared library.
    SharedLibrary,
    /// A relocatable object plus its required link-interface sidecar.
    Object,
    /// A Windows import library. Rejected until an MSVC or MinGW lane is
    /// promoted; the variant exists so a diagnostic can name the role.
    ImportLibrary,
    /// Platform debug symbols, where the target produces a separate file.
    DebugSymbols,
    /// A generated C header.
    CHeader,
    /// A `.folabi.json` ABI manifest.
    AbiManifest,
    /// The exported-symbol allowlist.
    SymbolAllowlist,
    /// The description of a C library for `pkg-config`.
    PkgConfig,
    Installed,
    /// The intermediate files a build was asked to keep.
    BuildDirectory,
    LoweredSnapshot,
    InteropEvidence,
    /// A packed release archive of an installed prefix.
    ReleaseArchive,
}

impl FrontendArtifactKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WorkspaceRoot => "workspace-root",
            Self::PackageRoot => "package-root",
            Self::BuildRoot => "build-root",
            Self::CacheRoot => "cache-root",
            Self::Binary => "binary",
            Self::FirmwareImage => "firmware-image",
            Self::WasmModule => "wasm-module",
            Self::WasmScript => "wasm-script",
            Self::LinkMap => "link-map",
            Self::ReleaseArchive => "release-archive",
            Self::StaticLibrary => "static-library",
            Self::SharedLibrary => "shared-library",
            Self::Object => "object",
            Self::ImportLibrary => "import-library",
            Self::DebugSymbols => "debug-symbols",
            Self::CHeader => "c-header",
            Self::AbiManifest => "abi-manifest",
            Self::SymbolAllowlist => "symbol-allowlist",
            Self::PkgConfig => "pkg-config",
            Self::Installed => "installed",
            Self::BuildDirectory => "build-directory",
            Self::LoweredSnapshot => "lowered-snapshot",
            Self::InteropEvidence => "interop-evidence",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontendArtifactSummary {
    pub kind: FrontendArtifactKind,
    pub path: Option<PathBuf>,
    pub label: String,
}

impl FrontendArtifactSummary {
    pub fn new(
        kind: FrontendArtifactKind,
        label: impl Into<String>,
        path: Option<PathBuf>,
    ) -> Self {
        Self {
            kind,
            path,
            label: label.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FrontendCommandResult {
    pub command: String,
    pub summary: String,
    pub artifacts: Vec<FrontendArtifactSummary>,
    /// Verbatim command output that is the point of the command rather than a
    /// description of it — a shell completion script, a completion match list.
    /// Human and plain rendering print it raw with no status envelope so it can
    /// be piped or `eval`'d; JSON carries it in a `payload` field.
    pub payload: Option<String>,
    pub json_payload: Option<String>,
    pub timing: Option<ProgressSummary>,
    pub diagnostics: Vec<fol_diagnostics::Diagnostic>,
}

impl FrontendCommandResult {
    pub fn new(command: impl Into<String>, summary: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            summary: summary.into(),
            artifacts: Vec::new(),
            payload: None,
            json_payload: None,
            timing: None,
            diagnostics: Vec::new(),
        }
    }

    pub fn with_artifact(mut self, artifact: FrontendArtifactSummary) -> Self {
        self.artifacts.push(artifact);
        self
    }

    pub fn with_payload(mut self, payload: impl Into<String>) -> Self {
        self.payload = Some(payload.into());
        self
    }

    pub fn with_json_payload(mut self, payload: impl Into<String>) -> Self {
        self.json_payload = Some(payload.into());
        self
    }

    pub fn with_timing(mut self, timing: ProgressSummary) -> Self {
        self.timing = Some(timing);
        self
    }

    pub fn with_diagnostics(mut self, diagnostics: Vec<fol_diagnostics::Diagnostic>) -> Self {
        self.diagnostics = diagnostics;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::{FrontendArtifactKind, FrontendArtifactSummary, FrontendCommandResult};
    use std::path::PathBuf;

    #[test]
    fn command_result_tracks_artifacts_in_stable_order() {
        let result = FrontendCommandResult::new("build", "built binary").with_artifact(
            FrontendArtifactSummary::new(
                FrontendArtifactKind::Binary,
                "demo",
                Some(PathBuf::from("target/bin/demo")),
            ),
        );

        assert_eq!(result.command, "build");
        assert_eq!(result.summary, "built binary");
        assert_eq!(result.artifacts.len(), 1);
        assert_eq!(result.artifacts[0].kind.as_str(), "binary");
        assert_eq!(result.artifacts[0].label, "demo");
    }
}
