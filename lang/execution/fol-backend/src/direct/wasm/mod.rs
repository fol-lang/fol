//! WebAssembly modules from the optimised x86-64 code of programs.
//!
//! The code of a program and of the parts of the runtime that it uses is lifted to
//! graphs, narrowed to the bits that are needed, and written as structured code.
//! Registers become locals, and functions get parameters and results of their own.

pub mod crossing;
pub mod emit;
pub mod encode;
pub mod exports;
pub mod graph;
pub mod library;
pub mod lift;
pub mod link;
pub mod needs;
pub mod product;
pub mod shape;

#[cfg(test)]
pub mod tests;

use crate::direct::translate::boundary::CShape;
use encode::Type;
use graph::{Need, Var, ALL, LOW, RAX};
use needs::Surface;
use std::borrow::Cow;
use std::sync::Arc;

/// Whether addresses have 64 bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Width {
    pub is_wide: bool,
}

impl Width {
    pub fn address(self) -> Type {
        if self.is_wide {
            Type::I64
        } else {
            Type::I32
        }
    }

    pub fn address_need(self) -> Need {
        if self.is_wide {
            ALL
        } else {
            LOW
        }
    }
}

/// A parameter or result of a function that is not translated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Address,
    Narrow,
    Wide,
}

impl Kind {
    fn need(self, width: Width) -> Need {
        match self {
            Self::Address => width.address_need(),
            Self::Narrow => LOW,
            Self::Wide => ALL,
        }
    }

    pub fn ty(self, width: Width) -> Type {
        match self {
            Self::Address => width.address(),
            Self::Narrow => Type::I32,
            Self::Wide => Type::I64,
        }
    }
}

/// What a function that is not translated does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    /// The host does it.
    Import(&'static str, &'static str),
    /// Calls the function at rdi with rsi and tells whether it came back.
    Attempt,
    /// Ends the program.
    #[cfg(test)]
    Stop,
    /// Leaves the last attempt.
    Leave,
    MemorySize,
    /// The function of C with its name does it.
    C,
    /// Adds pages to the memory and returns their number before, or -1.
    MemoryGrow,
}

/// A function that is not translated, by the registers that it takes.
#[derive(Debug, Clone)]
pub struct Fixed {
    pub name: Cow<'static, str>,
    pub work: Work,
    pub takes: Vec<(Var, Kind)>,
    /// What it leaves in rax.
    pub gives: Option<Kind>,
    pub calls_addresses: bool,
    /// What C passes to it, if it is a function of C.
    pub shape: Option<Arc<CShape>>,
}

impl Fixed {
    /// Whether the function itself comes from elsewhere.
    pub fn is_outside(&self) -> bool {
        matches!(self.work, Work::Import(..) | Work::C)
    }

    pub fn surface(&self, width: Width) -> Surface {
        if let Some(shape) = &self.shape {
            return crossing::surface(shape);
        }
        let mut surface = Surface::default();
        for (var, kind) in &self.takes {
            surface.takes[usize::from(*var)] = kind.need(width);
        }
        if let Some(kind) = self.gives {
            surface.gives[usize::from(RAX)] = kind.need(width);
        }
        surface
    }
}
