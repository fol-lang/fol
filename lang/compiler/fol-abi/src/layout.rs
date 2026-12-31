//! Target layout for the ABI's aggregate types.
//!
//! FOL computes size, alignment, and every field offset itself, and the
//! generated header asserts those numbers with `_Static_assert`. That is the
//! point: the C compiler recomputes them from its own rules and refuses to
//! compile if it disagrees, so the two are checked against each other in the
//! consumer's own translation unit rather than trusted to match.
//!
//! Fixed-width scalars use natural alignment in both System V AMD64 and base
//! AAPCS32. The latter export surface permits only these scalars and their
//! nested records; pointer and handle layout remains specific to LP64 here.
//! A struct takes the largest field alignment, pads each field to its
//! alignment, and rounds its size up to the struct alignment.

use crate::types::{AbiScalar, AbiType, AbiTypeId, AbiTypeTable};
use std::collections::BTreeSet;

/// Where one field sits inside its record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldPlacement {
    pub name: String,
    pub offset: u64,
    pub size: u64,
    pub align: u64,
}

/// One record's computed layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordLayout {
    pub name: String,
    pub size: u64,
    pub align: u64,
    pub fields: Vec<FieldPlacement>,
    /// Padding bytes inserted by field alignment and trailing rounding.
    pub padding: u64,
}

/// Why a type has no computable layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutError {
    /// A type the table does not define.
    UnknownType,
    /// A shape with no fixed size on the certified targets.
    Unsized { kind: &'static str },
    /// A type whose layout references itself through a cycle.
    Cycle { id: AbiTypeId },
    /// A size, offset, or alignment computation overflowed `u64`.
    Overflow,
    /// A declared alignment is zero or not a power of two.
    InvalidAlignment { align: u64 },
}

impl std::fmt::Display for LayoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownType => f.write_str("the ABI table does not define this type"),
            Self::Unsized { kind } => {
                write!(f, "a {kind} has no fixed size on the certified targets")
            }
            Self::Cycle { id } => write!(f, "cyclic ABI layout detected at type {id}"),
            Self::Overflow => f.write_str("ABI layout calculation overflowed u64"),
            Self::InvalidAlignment { align } => {
                write!(f, "ABI alignment {align} is not a power of two")
            }
        }
    }
}

impl std::error::Error for LayoutError {}

/// The size and alignment of one ABI type.
pub fn size_and_align(table: &AbiTypeTable, id: AbiTypeId) -> Result<(u64, u64), LayoutError> {
    let mut visiting = BTreeSet::new();
    size_and_align_inner(table, id, &mut visiting)
}

fn size_and_align_inner(
    table: &AbiTypeTable,
    id: AbiTypeId,
    visiting: &mut BTreeSet<AbiTypeId>,
) -> Result<(u64, u64), LayoutError> {
    if !visiting.insert(id) {
        return Err(LayoutError::Cycle { id });
    }
    let result = match table.get(id).ok_or(LayoutError::UnknownType)? {
        AbiType::Scalar(scalar) => {
            let bytes = scalar_bytes(*scalar);
            Ok((bytes, bytes))
        }
        AbiType::Pointer { .. }
        | AbiType::OpaqueHandle { .. }
        | AbiType::CString { .. }
        | AbiType::Callback { .. } => Ok((8, 8)),
        // Each is a pointer and a length.
        AbiType::BorrowedString
        | AbiType::BorrowedSlice { .. }
        | AbiType::OwnedString
        | AbiType::OwnedSlice { .. } => Ok((16, 8)),
        AbiType::Optional { value } => match table.get(*value) {
            Some(AbiType::OpaqueHandle { .. }) => Ok((8, 8)),
            _ => {
                // The flag is one byte, so the value starts at its alignment.
                let (size, align) = size_and_align_inner(table, *value, visiting)?;
                let end = align.checked_add(size).ok_or(LayoutError::Overflow)?;
                Ok((align_up(end, align)?, align))
            }
        },
        AbiType::Array { element, len } => {
            let (elem_size, elem_align) = size_and_align_inner(table, *element, visiting)?;
            let total = elem_size.checked_mul(*len).ok_or(LayoutError::Overflow)?;
            Ok((total, elem_align))
        }
        AbiType::Record { .. } => {
            let layout = record_layout_inner(table, id, visiting)?;
            Ok((layout.size, layout.align))
        }
        AbiType::Entry { tag, variants, .. } => {
            let tag_bytes = scalar_bytes(AbiScalar::Int(*tag));
            let mut has_payload = false;
            let mut max_payload_size = 0u64;
            let mut max_payload_align = 1u64;
            for variant in variants {
                if let Some(payload_id) = variant.payload {
                    has_payload = true;
                    let (p_size, p_align) = size_and_align_inner(table, payload_id, visiting)?;
                    max_payload_size = max_payload_size.max(p_size);
                    max_payload_align = max_payload_align.max(p_align);
                }
            }
            if !has_payload {
                Ok((tag_bytes, tag_bytes))
            } else {
                let union_size = align_up(max_payload_size, max_payload_align)?;
                let payload_offset = align_up(tag_bytes, max_payload_align)?;
                let struct_align = tag_bytes.max(max_payload_align);
                let unpadded = payload_offset
                    .checked_add(union_size)
                    .ok_or(LayoutError::Overflow)?;
                let total = align_up(unpadded, struct_align)?;
                Ok((total, struct_align))
            }
        }
        AbiType::Void => Err(LayoutError::Unsized { kind: "void" }),
        other => Err(LayoutError::Unsized {
            kind: other.kind_name(),
        }),
    };
    visiting.remove(&id);
    result
}

fn scalar_bytes(scalar: AbiScalar) -> u64 {
    match scalar {
        AbiScalar::Int(width) => {
            u64::from(width.bits().expect("arch widths never reach the ABI")) / 8
        }
        AbiScalar::Float(fol_types::FloatWidth::F32) => 4,
        AbiScalar::Float(_) => 8,
        AbiScalar::Bool => 1,
        AbiScalar::Char => 4,
    }
}

/// Lay out one record in source field order.
pub fn record_layout(table: &AbiTypeTable, id: AbiTypeId) -> Result<RecordLayout, LayoutError> {
    let mut visiting = BTreeSet::new();
    visiting.insert(id);
    record_layout_inner(table, id, &mut visiting)
}

fn record_layout_inner(
    table: &AbiTypeTable,
    id: AbiTypeId,
    visiting: &mut BTreeSet<AbiTypeId>,
) -> Result<RecordLayout, LayoutError> {
    let AbiType::Record {
        name,
        fields,
        align: raised,
    } = table.get(id).ok_or(LayoutError::UnknownType)?
    else {
        return Err(LayoutError::Unsized { kind: "non-record" });
    };

    let mut offset = 0u64;
    let mut align = 1u64;
    let mut placements = Vec::with_capacity(fields.len());
    let mut used = 0u64;

    for field in fields {
        let (size, field_align) = size_and_align_inner(table, field.type_id, visiting)?;
        offset = align_up(offset, field_align)?;
        placements.push(FieldPlacement {
            name: field.name.clone(),
            offset,
            size,
            align: field_align,
        });
        offset = offset.checked_add(size).ok_or(LayoutError::Overflow)?;
        used = used.checked_add(size).ok_or(LayoutError::Overflow)?;
        align = align.max(field_align);
    }
    if let Some(raised) = raised {
        if *raised == 0 || !raised.is_power_of_two() {
            return Err(LayoutError::InvalidAlignment { align: *raised });
        }
        align = align.max(*raised);
    }

    let size = align_up(offset, align)?;
    Ok(RecordLayout {
        name: name.clone(),
        size,
        align,
        fields: placements,
        padding: size - used,
    })
}

fn align_up(offset: u64, align: u64) -> Result<u64, LayoutError> {
    if align == 0 || !align.is_power_of_two() {
        return Err(LayoutError::InvalidAlignment { align });
    }
    if align == 1 {
        return Ok(offset);
    }
    let mask = align - 1;
    offset
        .checked_add(mask)
        .map(|value| value & !mask)
        .ok_or(LayoutError::Overflow)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::AbiField;

    fn table_with(fields: &[(&str, AbiScalar)]) -> (AbiTypeTable, AbiTypeId) {
        let mut table = AbiTypeTable::new();
        let entries = fields
            .iter()
            .map(|(name, scalar)| AbiField {
                name: (*name).to_string(),
                type_id: table_intern(&mut table, *scalar),
            })
            .collect();
        let id = table.intern(AbiType::Record {
            name: "Demo".to_string(),
            fields: entries,
            align: None,
        });
        (table, id)
    }

    fn table_intern(table: &mut AbiTypeTable, scalar: AbiScalar) -> AbiTypeId {
        table.intern(AbiType::Scalar(scalar))
    }

    #[test]
    fn a_record_of_equal_widths_has_no_padding() {
        let (table, id) = table_with(&[
            ("a", AbiScalar::Int(fol_types::IntWidth::I32)),
            ("b", AbiScalar::Int(fol_types::IntWidth::I32)),
        ]);
        let layout = record_layout(&table, id).expect("layout");

        assert_eq!(layout.size, 8);
        assert_eq!(layout.align, 4);
        assert_eq!(layout.padding, 0);
        assert_eq!(layout.fields[0].offset, 0);
        assert_eq!(layout.fields[1].offset, 4);
    }

    #[test]
    fn a_narrow_field_before_a_wide_one_is_padded_to_its_alignment() {
        // `{i8, i32}` is 8 bytes, not 5: the i32 cannot start at offset 1.
        let (table, id) = table_with(&[
            ("small", AbiScalar::Int(fol_types::IntWidth::I8)),
            ("wide", AbiScalar::Int(fol_types::IntWidth::I32)),
        ]);
        let layout = record_layout(&table, id).expect("layout");

        assert_eq!(layout.fields[0].offset, 0);
        assert_eq!(
            layout.fields[1].offset, 4,
            "three bytes of padding precede it"
        );
        assert_eq!(layout.size, 8);
        assert_eq!(layout.align, 4);
        assert_eq!(layout.padding, 3);
    }

    #[test]
    fn trailing_padding_rounds_the_size_up_to_the_alignment() {
        // `{i32, i8}` is 8 bytes so an array of them keeps each i32 aligned.
        let (table, id) = table_with(&[
            ("wide", AbiScalar::Int(fol_types::IntWidth::I32)),
            ("small", AbiScalar::Int(fol_types::IntWidth::I8)),
        ]);
        let layout = record_layout(&table, id).expect("layout");

        assert_eq!(layout.fields[1].offset, 4);
        assert_eq!(layout.size, 8, "rounded up from 5");
        assert_eq!(layout.padding, 3);
    }

    #[test]
    fn field_order_changes_the_layout() {
        // The whole reason declaration order is carried through: these two
        // records have the same fields and different layouts.
        let (compact, compact_id) = table_with(&[
            ("wide", AbiScalar::Int(fol_types::IntWidth::I32)),
            ("a", AbiScalar::Int(fol_types::IntWidth::I8)),
            ("b", AbiScalar::Int(fol_types::IntWidth::I8)),
        ]);
        let (loose, loose_id) = table_with(&[
            ("a", AbiScalar::Int(fol_types::IntWidth::I8)),
            ("wide", AbiScalar::Int(fol_types::IntWidth::I32)),
            ("b", AbiScalar::Int(fol_types::IntWidth::I8)),
        ]);

        assert_eq!(record_layout(&compact, compact_id).expect("layout").size, 8);
        assert_eq!(
            record_layout(&loose, loose_id).expect("layout").size,
            12,
            "the same three fields in a different order are a different struct"
        );
    }

    #[test]
    fn a_nested_record_contributes_its_own_alignment() {
        let mut table = AbiTypeTable::new();
        let i64_id = table.intern_int(fol_types::IntWidth::I64);
        let i8_id = table.intern_int(fol_types::IntWidth::I8);
        let inner = table.intern(AbiType::Record {
            name: "Inner".to_string(),
            fields: vec![AbiField {
                name: "value".to_string(),
                type_id: i64_id,
            }],
            align: None,
        });
        let outer = table.intern(AbiType::Record {
            name: "Outer".to_string(),
            fields: vec![
                AbiField {
                    name: "flag".to_string(),
                    type_id: i8_id,
                },
                AbiField {
                    name: "inner".to_string(),
                    type_id: inner,
                },
            ],
            align: None,
        });

        let layout = record_layout(&table, outer).expect("layout");
        assert_eq!(layout.align, 8, "the nested record raises the alignment");
        assert_eq!(layout.fields[1].offset, 8);
        assert_eq!(layout.size, 16);
    }

    #[test]
    fn a_declared_alignment_raises_the_alignment_and_pads_the_size() {
        let mut table = AbiTypeTable::new();
        let wide = table.intern_int(fol_types::IntWidth::U64);
        let state = table.intern(AbiType::Record {
            name: "HashState".to_string(),
            fields: vec![AbiField {
                name: "opaque".to_string(),
                type_id: wide,
            }],
            align: Some(64),
        });

        let layout = record_layout(&table, state).expect("layout");
        assert_eq!(layout.align, 64);
        assert_eq!(layout.size, 64, "8 bytes round up to the next 64");
    }

    #[test]
    fn the_boundary_scalars_have_their_c_sizes() {
        let mut table = AbiTypeTable::new();
        for (scalar, bytes) in [
            (AbiScalar::Bool, 1),
            (AbiScalar::Char, 4),
            (AbiScalar::Int(fol_types::IntWidth::U8), 1),
            (AbiScalar::Int(fol_types::IntWidth::I16), 2),
            (AbiScalar::Int(fol_types::IntWidth::I64), 8),
            (AbiScalar::Float(fol_types::FloatWidth::F32), 4),
            (AbiScalar::Float(fol_types::FloatWidth::F64), 8),
        ] {
            let id = table.intern(AbiType::Scalar(scalar));
            assert_eq!(
                size_and_align(&table, id).expect("scalar layout"),
                (bytes, bytes),
                "{scalar:?}"
            );
        }
    }

    #[test]
    fn void_has_no_layout() {
        let mut table = AbiTypeTable::new();
        let id = table.intern(AbiType::Void);
        assert_eq!(
            size_and_align(&table, id),
            Err(LayoutError::Unsized { kind: "void" })
        );
    }

    #[test]
    fn array_entry_and_callback_have_expected_layouts() {
        let mut table = AbiTypeTable::new();
        let i32_id = table.intern_int(fol_types::IntWidth::I32);
        let i64_id = table.intern_int(fol_types::IntWidth::I64);
        let arr_id = table.intern(AbiType::Array {
            element: i32_id,
            len: 5,
        });
        assert_eq!(size_and_align(&table, arr_id).expect("array"), (20, 4));

        let cb_id = table.intern(AbiType::Callback {
            parameters: vec![i32_id],
            result: i64_id,
            context: crate::CallbackContextSlot::First,
            keeper_record: None,
        });
        assert_eq!(size_and_align(&table, cb_id).expect("callback"), (8, 8));

        let tag_only = table.intern(AbiType::Entry {
            name: "Kind".to_string(),
            tag: fol_types::IntWidth::I32,
            variants: vec![crate::types::AbiVariant {
                name: "A".to_string(),
                discriminant: 0,
                payload: None,
            }],
        });
        assert_eq!(size_and_align(&table, tag_only).expect("tag-only"), (4, 4));

        let tagged = table.intern(AbiType::Entry {
            name: "Val".to_string(),
            tag: fol_types::IntWidth::I32,
            variants: vec![
                crate::types::AbiVariant {
                    name: "Empty".to_string(),
                    discriminant: 0,
                    payload: None,
                },
                crate::types::AbiVariant {
                    name: "Wide".to_string(),
                    discriminant: 1,
                    payload: Some(i64_id),
                },
            ],
        });
        assert_eq!(size_and_align(&table, tagged).expect("tagged"), (16, 8));
    }

    #[test]
    fn cyclic_record_invalid_alignment_and_overflow_are_rejected() {
        let mut table = AbiTypeTable::new();
        let self_ref = table.intern(AbiType::Record {
            name: "Loop".to_string(),
            fields: vec![AbiField {
                name: "next".to_string(),
                type_id: AbiTypeId(0),
            }],
            align: None,
        });
        assert_eq!(
            size_and_align(&table, self_ref),
            Err(LayoutError::Cycle { id: self_ref })
        );
        assert_eq!(
            record_layout(&table, self_ref),
            Err(LayoutError::Cycle { id: self_ref })
        );

        let mut bad_align_table = AbiTypeTable::new();
        let u8_id = bad_align_table.intern_int(fol_types::IntWidth::U8);
        let bad = bad_align_table.intern(AbiType::Record {
            name: "Bad".to_string(),
            fields: vec![AbiField {
                name: "x".to_string(),
                type_id: u8_id,
            }],
            align: Some(3),
        });
        assert_eq!(
            record_layout(&bad_align_table, bad),
            Err(LayoutError::InvalidAlignment { align: 3 })
        );

        let mut overflow_table = AbiTypeTable::new();
        let u64_id = overflow_table.intern_int(fol_types::IntWidth::U64);
        let huge = overflow_table.intern(AbiType::Array {
            element: u64_id,
            len: u64::MAX,
        });
        assert_eq!(
            size_and_align(&overflow_table, huge),
            Err(LayoutError::Overflow)
        );
    }
}
