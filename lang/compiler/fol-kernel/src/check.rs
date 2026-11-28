//! The export checker: read declarations in order and add each to a kernel;
//! compare every generated-constant claim with what the kernel generated.

use std::fmt;

use crate::error::KernelError;
use crate::export::{ExportItem, ExportReader, ReaderLimits};
use crate::kernel::Kernel;
use crate::tc::Limits;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckReport {
    /// Declarations accepted.
    pub declarations: usize,
    /// Constants in the environment afterwards, generated ones included.
    pub constants: usize,
    /// Claims about generated constants that matched the kernel's.
    pub generated: usize,
}

/// The first declaration the kernel (or the reader) refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejection {
    pub line: usize,
    pub declaration: Option<String>,
    pub error: KernelError,
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.declaration {
            Some(d) => write!(
                f,
                "line {}: '{}' rejected [{}]: {}",
                self.line,
                d,
                self.error.rule(),
                self.error
            ),
            None => write!(
                f,
                "line {}: rejected [{}]: {}",
                self.line,
                self.error.rule(),
                self.error
            ),
        }
    }
}

/// Adds every declaration of `text` to `kernel`, stopping at the first rejection.
pub fn check_export_into(
    kernel: &mut Kernel,
    text: &str,
    reader_limits: ReaderLimits,
) -> Result<CheckReport, Rejection> {
    let mut reader = ExportReader::with_limits(text, reader_limits);
    let mut declarations = 0;
    let mut generated = 0;
    while let Some(item) = reader.next_item(&mut kernel.store) {
        let (line, item) = item.map_err(|error| Rejection {
            line: match &error {
                KernelError::Export { line, .. } => *line,
                _ => 0,
            },
            declaration: None,
            error,
        })?;
        match item {
            ExportItem::Declaration(decl) => {
                kernel.add(&decl).map_err(|error| Rejection {
                    line,
                    declaration: decl.name().map(|n| kernel.store.render_name(n)),
                    error,
                })?;
                declarations += 1;
            }
            ExportItem::Generated(claim) => {
                kernel.check_generated(&claim).map_err(|error| Rejection {
                    line,
                    declaration: Some(kernel.store.render_name(claim.name)),
                    error,
                })?;
                generated += 1;
            }
        }
    }
    Ok(CheckReport {
        declarations,
        constants: kernel.env.len(),
        generated,
    })
}

/// Checks `text` in a fresh kernel.
pub fn check_export(text: &str, limits: Limits) -> (Kernel, Result<CheckReport, Rejection>) {
    let mut kernel = Kernel::with_limits(limits);
    let result = check_export_into(&mut kernel, text, ReaderLimits::default());
    (kernel, result)
}
