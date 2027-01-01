//! The constant texts and numbers of a program, each once. At first a name tells
//! what the constant holds, so parts of a program that were emitted apart agree
//! on it. In the object the constants are numbered.

use asma::ir::{DataItem, Section};
use fol_types::tables::HashMap;

/// Starts the name of every constant.
pub const PREFIX: &str = "__fol_ro_";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Constant {
    /// Bytes with a zero behind them.
    Text(Vec<u8>),
    Number(u64),
}

/// The constants in the order in which they were asked for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Constants {
    list: Vec<Constant>,
    names: HashMap<Constant, String>,
}

impl Constants {
    /// The name of a constant, which is added if it is new.
    pub fn name(&mut self, constant: Constant) -> String {
        if let Some(name) = self.names.get(&constant) {
            return name.clone();
        }
        let name = match &constant {
            Constant::Text(bytes) => format!("{PREFIX}str_{}", asma::content_digest_hex(bytes)),
            Constant::Number(number) => format!("{PREFIX}u64_{number:x}"),
        };
        self.list.push(constant.clone());
        self.names.insert(constant, name.clone());
        name
    }

    pub fn join(&mut self, part: Self) {
        for constant in part.list {
            self.name(constant);
        }
    }

    pub fn list(&self) -> &[Constant] {
        &self.list
    }

    /// The names that `name` gave.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.values().map(String::as_str)
    }

    /// The constants whose names are asked for.
    pub fn only(&self, is_used: impl Fn(&str) -> bool) -> Self {
        let mut used = Self::default();
        for constant in &self.list {
            if is_used(&self.names[constant]) {
                used.name(constant.clone());
            }
        }
        used
    }

    /// The section of the constants, and the names in it by those that `name`
    /// gave.
    pub fn section(&self) -> (Section, HashMap<String, String>) {
        let mut section = Section::rodata();
        let mut numbered = HashMap::default();
        for (at, constant) in self.list.iter().enumerate() {
            let name = match constant {
                Constant::Text(_) => format!("{PREFIX}str_{at}"),
                Constant::Number(_) => format!("{PREFIX}u64_{at}"),
            };
            numbered.insert(self.names[constant].clone(), name.clone());
            let label = DataItem::Label {
                name,
                export: false,
            };
            match constant {
                Constant::Text(bytes) => {
                    section.data.push(label);
                    if !bytes.is_empty() {
                        section.data.push(DataItem::Bytes(bytes.clone()));
                    }
                    section.data.push(DataItem::U8(0));
                }
                Constant::Number(number) => {
                    section
                        .data
                        .extend([DataItem::Align(8), label, DataItem::U64(*number)]);
                }
            }
        }
        (section, numbered)
    }
}
