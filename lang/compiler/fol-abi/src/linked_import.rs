//! A measured C import in the form native code generation consumes.

use crate::import::ImportedInterface;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Symbols of the routines a dynamic import adds to its interface.
pub const DYNAMIC_LOAD_SYMBOL: &str = "__fol_dl_load";
pub const DYNAMIC_AVAILABLE_SYMBOL: &str = "__fol_dl_available";
pub const DYNAMIC_ERROR_SYMBOL: &str = "__fol_dl_error";

/// One provider record's measured size, alignment, and field placement, in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeasuredRecord {
    pub size: u64,
    pub align: u64,
    /// Field placements in declaration order, by generated field name.
    pub fields: Vec<MeasuredField>,
}

/// One field's measured placement inside its record, in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeasuredField {
    pub name: String,
    pub offset: u64,
    pub size: u64,
}

impl MeasuredRecord {
    pub fn field(&self, name: &str) -> Option<&MeasuredField> {
        self.fields.iter().find(|field| field.name == name)
    }
}

/// One accepted C import: its interface, measured layouts, and link inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedImport {
    pub interface: ImportedInterface,
    /// Provider records by generated name.
    pub records: BTreeMap<String, MeasuredRecord>,
    /// The measured record each handle domain points at.
    pub pointees: BTreeMap<String, String>,
    /// The library opened at run time; `None` when symbols are linked.
    pub dynamic_soname: Option<String>,
    /// Exact native files handed to the linker, in order.
    pub link_inputs: Vec<PathBuf>,
}

impl LinkedImport {
    /// The measured record a handle domain points at, when it is complete.
    pub fn handle_record(&self, domain: &str) -> Option<&MeasuredRecord> {
        self.records.get(self.pointees.get(domain)?)
    }
}

/// Every C import of one artifact, plus the optional overlay-free smoke call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkedImportSet {
    pub imports: Vec<LinkedImport>,
    /// A `int name(void)` provider symbol whose result the program prints.
    pub smoke_symbol: Option<String>,
    /// Native files defining `smoke_symbol`.
    pub smoke_link_inputs: Vec<PathBuf>,
    /// Shared libraries that the linked static libraries were built with.
    pub library_link_inputs: Vec<PathBuf>,
    /// The provider that becomes part of a freestanding static library, with
    /// the SHA-256 of the bytes that were certified.
    pub bundled_archive: Option<(PathBuf, [u8; 32])>,
}

impl LinkedImportSet {
    /// Every native file the imports need, in declaration order.
    pub fn link_inputs(&self) -> impl Iterator<Item = &PathBuf> {
        self.imports
            .iter()
            .flat_map(|import| import.link_inputs.iter())
            .chain(self.smoke_link_inputs.iter())
            .chain(self.library_link_inputs.iter())
    }

    pub fn import(&self, alias: &str) -> Option<&LinkedImport> {
        self.imports
            .iter()
            .find(|import| import.interface.alias == alias)
    }
}
