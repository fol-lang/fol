//! What routines and types are, told without the numbers that the bodies of
//! other routines decide.

use crate::{LoweredRoutineId, LoweredType, LoweredTypeId, LoweredTypeTable};
use std::sync::Arc;

/// What a routine is. Declared routines are numbered before all others, so
/// their numbers stay while the declarations stay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutineKey {
    Declared(LoweredRoutineId),
    /// The routine value with that number in the body of another routine.
    Inner(LoweredRoutineId, usize),
    /// A generic routine with types for its parameters.
    Instance(Arc<RoutineKey>, Vec<LoweredTypeId>),
    /// The routine that releases one value of a type.
    Release(LoweredTypeId),
}

impl RoutineKey {
    /// The declaration whose body the code of the routine comes from.
    pub fn owner(&self) -> Option<LoweredRoutineId> {
        match self {
            Self::Declared(id) | Self::Inner(id, _) => Some(*id),
            Self::Instance(template, _) => template.owner(),
            Self::Release(_) => None,
        }
    }

    /// Whether the routine is a value inside of a body.
    pub fn is_inner(&self) -> bool {
        match self {
            Self::Inner(..) => true,
            Self::Instance(template, _) => template.is_inner(),
            Self::Declared(_) | Self::Release(_) => false,
        }
    }
}

impl LoweredTypeTable {
    /// The type `id` as a text without the numbers of other types, and the
    /// types that it stands over. A declared type goes by its name.
    pub fn shape_of(&self, id: LoweredTypeId) -> Option<(String, Vec<LoweredTypeId>)> {
        let found = self.get(id)?;
        let args = self.record_instance_args(id).unwrap_or_default().to_vec();
        if let LoweredType::Record {
            nominal: Some(nominal),
            finalized,
            ..
        }
        | LoweredType::Entry {
            nominal: Some(nominal),
            finalized,
            ..
        } = found
        {
            return Some((format!("declared {finalized} {nominal}"), args));
        }
        let mut shape = found.clone();
        let mut parts = Vec::new();
        for part in shape.parts_mut() {
            parts.push(std::mem::replace(part, LoweredTypeId(0)));
        }
        parts.extend(args);
        Some((format!("{shape:?}"), parts))
    }
}

impl LoweredType {
    /// The types that the type is directly made of.
    fn parts_mut(&mut self) -> Vec<&mut LoweredTypeId> {
        match self {
            Self::Builtin(_)
            | Self::GenericParameter { .. }
            | Self::Named { .. }
            | Self::ForeignHandle { .. } => Vec::new(),
            Self::ForeignRecord { fields, .. } => fields.iter_mut().map(|(_, part)| part).collect(),
            Self::Array { element_type, .. }
            | Self::Vector { element_type }
            | Self::Sequence { element_type }
            | Self::Channel { element_type }
            | Self::ChannelSender { element_type }
            | Self::ChannelReceiver { element_type } => vec![element_type],
            Self::Owned { inner }
            | Self::Borrowed { inner, .. }
            | Self::Pointer { target: inner, .. }
            | Self::Optional { inner } => vec![inner],
            Self::Error { inner } => inner.iter_mut().collect(),
            Self::Eventual {
                value_type,
                error_type,
            } => std::iter::once(value_type).chain(error_type).collect(),
            Self::Set { member_types } => member_types.iter_mut().collect(),
            Self::Relation { columns } => columns.iter_mut().collect(),
            Self::Map {
                key_type,
                value_type,
            } => vec![key_type, value_type],
            Self::Record { fields, .. } => fields.values_mut().collect(),
            Self::Entry { variants, .. } => variants.values_mut().flatten().collect(),
            Self::Routine(signature) => signature
                .params
                .iter_mut()
                .chain(&mut signature.return_type)
                .chain(&mut signature.error_type)
                .collect(),
        }
    }
}
