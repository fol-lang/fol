//! What a build program says about the C surface of a library.

use crate::annotation::HandleRole;

/// The whole declaration: single routines, whole modules, and the types that C
/// holds without seeing them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SurfaceDeclaration {
    /// The ABI major and minor.
    pub version: Option<(u32, u32)>,
    pub exports: Vec<ExportRequest>,
    pub handles: Vec<HandleDeclaration>,
    pub modules: Vec<ModuleDeclaration>,
    pub constants: Vec<ConstantDeclaration>,
}

impl SurfaceDeclaration {
    /// Whether it offers no routine to C.
    pub fn is_empty(&self) -> bool {
        self.exports.is_empty() && self.modules.is_empty()
    }

    /// Adds what another call of the build program declares.
    pub fn add(&mut self, more: Self) {
        self.version = more.version.or(self.version);
        self.exports.extend(more.exports);
        self.handles.extend(more.handles);
        self.modules.extend(more.modules);
        self.constants.extend(more.constants);
    }
}

/// One routine that becomes a C symbol.
///
/// `[exp]` makes a routine selectable and never exports a native symbol on its
/// own, so this names exactly which routine becomes which symbol.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportRequest {
    /// The FOL routine, by name or path, e.g. `api::add`.
    pub routine: String,
    /// The exact external C symbol. Never mangled, never inferred.
    pub symbol: String,
    /// The handle domain this routine makes, borrows or releases.
    pub handle: Option<ExportHandle>,
    pub style: ExportStyle,
    pub buffer: BufferMode,
    /// The text parameters that are a `const char *` in C.
    pub c_strings: Vec<String>,
}

/// Whose memory a returned text or list is in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BufferMode {
    /// The library allocates it and has a routine to release it.
    #[default]
    Library,
    /// The caller passes a buffer and its size.
    Caller,
}

impl BufferMode {
    pub fn from_keyword(word: &str) -> Option<Self> {
        match word {
            "library" => Some(Self::Library),
            "caller" => Some(Self::Caller),
            _ => None,
        }
    }
}

/// What a C function of the library looks like.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ExportStyle {
    /// It returns a status, and its result goes through a pointer.
    #[default]
    Status,
    /// It returns the result itself. What a status would say ends the process.
    Direct,
}

impl ExportStyle {
    pub fn from_keyword(word: &str) -> Option<Self> {
        match word {
            "status" => Some(Self::Status),
            "direct" => Some(Self::Direct),
            _ => None,
        }
    }
}

/// How one exported routine relates to a handle domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportHandle {
    pub domain: String,
    pub role: HandleRole,
    /// On the producing routine, the symbol that releases what it made.
    pub destroy: Option<String>,
}

/// A FOL type that C holds as an opaque handle. The signature of each exported
/// routine says whether it makes, borrows or releases one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandleDeclaration {
    pub domain: String,
    /// The FOL type, by name or path.
    pub type_name: String,
    /// The exported routine that releases a handle.
    pub destroy: String,
}

/// A module whose exported routines all become C symbols: the prefix, the
/// folders below the module, and the routine's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleDeclaration {
    pub prefix: String,
    /// A folder below the artifact's root module, or the root module itself.
    pub module: Option<String>,
    pub exclude: Vec<String>,
    pub style: ExportStyle,
}

/// A constant that the header defines for C.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstantDeclaration {
    /// The FOL constant, by name or path.
    pub constant: String,
    /// The name of the C macro.
    pub symbol: String,
}
