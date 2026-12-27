//! WebAssembly modules from the optimised x86-64 code of programs.
//!
//! The code of a program and of the parts of the runtime that it uses is lifted to
//! graphs, narrowed to the bits that are needed, and written as structured code.
//! Registers become locals, and functions get parameters and results of their own.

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
mod tests;

use encode::Type;
use graph::{Need, Var, ALL, LOW, RAX};
use needs::Surface;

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
    /// Leaves the last attempt.
    Leave,
    MemorySize,
    /// Adds pages to the memory and returns their number before, or -1.
    MemoryGrow,
}

/// A function that is not translated, by the registers that it takes.
#[derive(Debug, Clone)]
pub struct Fixed {
    pub name: &'static str,
    pub work: Work,
    pub takes: Vec<(Var, Kind)>,
    /// What it leaves in rax.
    pub gives: Option<Kind>,
    pub calls_addresses: bool,
}

impl Fixed {
    pub fn surface(&self, width: Width) -> Surface {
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
