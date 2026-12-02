//! Canonical scalar widths, shared by every layer that carries a FOL type.
//!
//! The parser records a width and a sign for every integer and float it reads.
//! Those facts have to survive typecheck, lowering, and codegen unchanged: a C
//! signature is meaningless without them, and a `u8` that silently holds an
//! `i64` is a promise the compiler does not keep. This module is the one
//! spelling of a width, so the layers cannot disagree about what `u32` means.
//!
//! `plan/FINISHED/V4_SCALAR_WIDTHS.md` records why `int` is an alias for `i64` and why
//! widths never mix implicitly.

/// The width and signedness of a FOL integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IntWidth {
    I8,
    I16,
    I32,
    I64,
    I128,
    /// Pointer-width signed, spelled `arch`.
    Arch,
    U8,
    U16,
    U32,
    U64,
    U128,
    /// Pointer-width unsigned, spelled `uarch`.
    UArch,
}

impl IntWidth {
    /// `int` is an alias for `i64`, not a distinct default integer.
    pub const DEFAULT: Self = Self::I64;

    pub const ALL: &'static [Self] = &[
        Self::I8,
        Self::I16,
        Self::I32,
        Self::I64,
        Self::I128,
        Self::Arch,
        Self::U8,
        Self::U16,
        Self::U32,
        Self::U64,
        Self::U128,
        Self::UArch,
    ];

    pub const fn is_signed(self) -> bool {
        matches!(
            self,
            Self::I8 | Self::I16 | Self::I32 | Self::I64 | Self::I128 | Self::Arch
        )
    }

    /// Default pointer width when no target specifies one.
    pub const DEFAULT_POINTER_WIDTH: u16 = 64;

    /// Storage bits, or `None` for the pointer-width spellings, whose size is a
    /// property of the target rather than of the type.
    pub const fn bits(self) -> Option<u16> {
        match self {
            Self::I8 | Self::U8 => Some(8),
            Self::I16 | Self::U16 => Some(16),
            Self::I32 | Self::U32 => Some(32),
            Self::I64 | Self::U64 => Some(64),
            Self::I128 | Self::U128 => Some(128),
            Self::Arch | Self::UArch => None,
        }
    }

    /// Storage bits for a concrete target pointer width.
    pub const fn bits_for(self, pointer_width: u16) -> u16 {
        match self.bits() {
            Some(bits) => bits,
            None => pointer_width,
        }
    }

    /// The FOL spelling, which is also the Rust spelling for every width whose
    /// size is fixed.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::I128 => "i128",
            Self::Arch => "arch",
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::U128 => "u128",
            Self::UArch => "uarch",
        }
    }

    /// How FOL spells this width in source and diagnostics. The default width
    /// is spelled `int`, because `int` is an alias for it rather than a
    /// separate type — so a message about a plain `int` says `int`.
    pub const fn fol_spelling(self) -> &'static str {
        match self {
            Self::I64 => "int",
            other => other.as_str(),
        }
    }

    /// The Rust primitive this width is emitted as. `arch`/`uarch` become
    /// `isize`/`usize`; every other width names itself.
    pub const fn rust_primitive(self) -> &'static str {
        match self {
            Self::Arch => "isize",
            Self::UArch => "usize",
            other => other.as_str(),
        }
    }

    /// The inclusive bounds a constant must fall in to be stored at this width
    /// on a target with `pointer_width` bits, as magnitudes: `(lowest, highest)`
    /// means `-lowest ..= highest`.
    pub const fn constant_bounds_for(self, pointer_width: u16) -> (u128, u128) {
        let bits = self.bits_for(pointer_width);
        if self.is_signed() {
            let lowest = 1u128 << (bits - 1);
            (lowest, lowest - 1)
        } else {
            let highest = if bits == 128 {
                u128::MAX
            } else {
                (1u128 << bits) - 1
            };
            (0, highest)
        }
    }

    /// The inclusive bounds at the default 64-bit pointer width.
    pub const fn constant_bounds(self) -> (u128, u128) {
        self.constant_bounds_for(Self::DEFAULT_POINTER_WIDTH)
    }

    /// The bounds as text, `("-128", "127")`, for a target pointer width.
    pub fn constant_bounds_text_for(self, pointer_width: u16) -> (String, String) {
        let (lowest, highest) = self.constant_bounds_for(pointer_width);
        let low = if lowest == 0 {
            "0".to_string()
        } else {
            format!("-{lowest}")
        };
        (low, highest.to_string())
    }

    /// The bounds as text at the default 64-bit pointer width.
    pub fn constant_bounds_text(self) -> (String, String) {
        self.constant_bounds_text_for(Self::DEFAULT_POINTER_WIDTH)
    }

    /// Whether every value of `source` is representable at this width on a
    /// target with `pointer_width` bits.
    pub const fn contains_range_of_for(self, source: Self, pointer_width: u16) -> bool {
        let (lowest, highest) = self.constant_bounds_for(pointer_width);
        let (source_lowest, source_highest) = source.constant_bounds_for(pointer_width);
        lowest >= source_lowest && highest >= source_highest
    }

    /// Whether every value of `source` is representable at this width at the
    /// default 64-bit pointer width.
    pub const fn contains_range_of(self, source: Self) -> bool {
        self.contains_range_of_for(source, Self::DEFAULT_POINTER_WIDTH)
    }

    /// Whether `-magnitude` (when `negative`) or `magnitude` can be stored at
    /// this width on a target with `pointer_width` bits.
    pub const fn accepts_constant_for(
        self,
        negative: bool,
        magnitude: u128,
        pointer_width: u16,
    ) -> bool {
        let (lowest, highest) = self.constant_bounds_for(pointer_width);
        if negative {
            magnitude <= lowest
        } else {
            magnitude <= highest
        }
    }

    /// Whether the constant `-magnitude` (when `negative`) or `magnitude` can be
    /// stored at this width at the default 64-bit pointer width.
    pub const fn accepts_constant(self, negative: bool, magnitude: u128) -> bool {
        self.accepts_constant_for(negative, magnitude, Self::DEFAULT_POINTER_WIDTH)
    }
}

/// The width of a FOL float.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FloatWidth {
    F32,
    F64,
    /// Pointer-width float, spelled `arch`; the certified targets make this 64.
    Arch,
}

impl FloatWidth {
    /// `flt` is an alias for `f64`.
    pub const DEFAULT: Self = Self::F64;

    pub const ALL: &'static [Self] = &[Self::F32, Self::F64, Self::Arch];

    pub const fn bits(self) -> u16 {
        match self {
            Self::F32 => 32,
            Self::F64 | Self::Arch => 64,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::Arch => "arch",
        }
    }

    /// How FOL spells this width; the default width is spelled `flt`.
    pub const fn fol_spelling(self) -> &'static str {
        match self {
            Self::F64 => "flt",
            other => other.as_str(),
        }
    }

    pub const fn rust_primitive(self) -> &'static str {
        match self {
            Self::F32 => "f32",
            Self::F64 | Self::Arch => "f64",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FloatWidth, IntWidth};

    #[test]
    fn int_widths_report_their_own_sign_and_size() {
        assert!(IntWidth::I32.is_signed());
        assert!(!IntWidth::U32.is_signed());
        assert_eq!(IntWidth::I32.bits(), Some(32));
        assert_eq!(IntWidth::U8.bits(), Some(8));
        // Pointer width is a target property, not a type property.
        assert_eq!(IntWidth::Arch.bits(), None);
        assert_eq!(IntWidth::UArch.bits(), None);
    }

    #[test]
    fn int_default_is_i64_because_int_is_an_alias_for_it() {
        assert_eq!(IntWidth::DEFAULT, IntWidth::I64);
        assert_eq!(FloatWidth::DEFAULT, FloatWidth::F64);
    }

    #[test]
    fn constant_bounds_hold_each_width_exactly() {
        assert!(!IntWidth::U8.accepts_constant(false, 999));
        assert!(!IntWidth::I32.accepts_constant(false, 5_000_000_000));

        assert!(IntWidth::U8.accepts_constant(false, 200));
        assert!(IntWidth::U8.accepts_constant(false, 0));
        assert!(IntWidth::U8.accepts_constant(true, 0));
        assert!(!IntWidth::U8.accepts_constant(true, 1));
        assert!(IntWidth::I8.accepts_constant(true, 128));
        assert!(!IntWidth::I8.accepts_constant(false, 128));
        assert!(!IntWidth::I8.accepts_constant(true, 129));

        assert!(IntWidth::U64.accepts_constant(false, u64::MAX as u128));
        assert!(!IntWidth::I64.accepts_constant(false, 1 << 63));
        assert!(IntWidth::I64.accepts_constant(true, 1 << 63));
        assert!(IntWidth::I128.accepts_constant(true, 1 << 127));
        assert!(!IntWidth::I128.accepts_constant(false, 1 << 127));
        assert!(IntWidth::U128.accepts_constant(false, u128::MAX));

        assert_eq!(
            IntWidth::I8.constant_bounds_text(),
            ("-128".to_string(), "127".to_string())
        );
        assert_eq!(
            IntWidth::U128.constant_bounds_text(),
            ("0".to_string(), u128::MAX.to_string())
        );
    }

    #[test]
    fn neither_128_bit_width_contains_the_other() {
        assert!(!IntWidth::I128.contains_range_of(IntWidth::U128));
        assert!(!IntWidth::U128.contains_range_of(IntWidth::I128));
        assert!(IntWidth::I128.contains_range_of(IntWidth::U64));
        assert!(IntWidth::U128.contains_range_of(IntWidth::U64));
    }

    #[test]
    fn widening_is_containment_not_bit_count() {
        // Every u8 fits an i16, so that is a widening even though the sign
        // differs.
        assert!(IntWidth::I16.contains_range_of(IntWidth::U8));
        assert!(IntWidth::I64.contains_range_of(IntWidth::I32));
        assert!(IntWidth::U64.contains_range_of(IntWidth::U32));
        // Same bit count, neither contains the other.
        assert!(!IntWidth::U32.contains_range_of(IntWidth::I32));
        assert!(!IntWidth::I32.contains_range_of(IntWidth::U32));
        // A narrower target never contains a wider source.
        assert!(!IntWidth::I8.contains_range_of(IntWidth::I64));
        // A width always contains itself.
        assert!(IntWidth::U8.contains_range_of(IntWidth::U8));
    }

    #[test]
    fn widths_emit_the_rust_primitive_they_name() {
        assert_eq!(IntWidth::I32.rust_primitive(), "i32");
        assert_eq!(IntWidth::U64.rust_primitive(), "u64");
        assert_eq!(IntWidth::Arch.rust_primitive(), "isize");
        assert_eq!(IntWidth::UArch.rust_primitive(), "usize");
        assert_eq!(FloatWidth::F32.rust_primitive(), "f32");
        assert_eq!(FloatWidth::Arch.rust_primitive(), "f64");
    }

    #[test]
    fn arch_widths_follow_target_pointer_width_while_fixed_widths_stay_fixed() {
        assert_eq!(IntWidth::Arch.bits_for(32), 32);
        assert_eq!(IntWidth::Arch.bits_for(64), 64);
        assert_eq!(IntWidth::UArch.bits_for(32), 32);
        assert_eq!(IntWidth::I64.bits_for(32), 64);

        assert!(!IntWidth::Arch.accepts_constant_for(false, 2_147_483_648, 32));
        assert!(IntWidth::Arch.accepts_constant_for(false, 2_147_483_647, 32));
        assert!(IntWidth::Arch.accepts_constant_for(true, 2_147_483_648, 32));
        assert!(IntWidth::Arch.accepts_constant_for(false, 2_147_483_648, 64));

        assert!(IntWidth::UArch.accepts_constant_for(false, u32::MAX as u128, 32));
        assert!(!IntWidth::UArch.accepts_constant_for(false, u32::MAX as u128 + 1, 32));
        assert!(IntWidth::UArch.accepts_constant_for(false, u32::MAX as u128 + 1, 64));
        assert!(IntWidth::I64.accepts_constant_for(false, 2_147_483_648, 32));

        assert_eq!(
            IntWidth::Arch.constant_bounds_text_for(32),
            ("-2147483648".to_string(), "2147483647".to_string())
        );
        assert_eq!(
            IntWidth::UArch.constant_bounds_text_for(32),
            ("0".to_string(), "4294967295".to_string())
        );

        assert!(IntWidth::I32.contains_range_of_for(IntWidth::Arch, 32));
        assert!(!IntWidth::I32.contains_range_of_for(IntWidth::Arch, 64));
        assert!(!IntWidth::Arch.contains_range_of_for(IntWidth::I64, 32));
        assert!(IntWidth::Arch.contains_range_of_for(IntWidth::I64, 64));
        assert!(IntWidth::I64.contains_range_of_for(IntWidth::UArch, 32));
        assert!(!IntWidth::I64.contains_range_of_for(IntWidth::UArch, 64));
    }
}

/// The encoding of a FOL character.
///
/// Carried for the same reason widths are: a `chr` that silently changes
/// encoding at a boundary is a promise the compiler does not keep. Only
/// `utf32` crosses the C boundary, because it is the one encoding with a
/// fixed-width scalar representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CharEncoding {
    Utf8,
    Utf16,
    Utf32,
}

impl CharEncoding {
    /// `chr` with no option is UTF-32: FOL's character is a Unicode scalar
    /// value, not a code unit.
    pub const DEFAULT: Self = Self::Utf32;

    pub const ALL: &'static [Self] = &[Self::Utf8, Self::Utf16, Self::Utf32];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Utf8 => "utf8",
            Self::Utf16 => "utf16",
            Self::Utf32 => "utf32",
        }
    }

    /// How FOL spells it; the default encoding is spelled `chr`.
    pub const fn fol_spelling(self) -> &'static str {
        match self {
            Self::Utf32 => "chr",
            other => other.as_str(),
        }
    }

    /// Storage bits of one code unit.
    pub const fn code_unit_bits(self) -> u16 {
        match self {
            Self::Utf8 => 8,
            Self::Utf16 => 16,
            Self::Utf32 => 32,
        }
    }

    /// Whether this encoding crosses the C boundary.
    ///
    /// Only UTF-32 does: a `uint32_t` holds one Unicode scalar value, while a
    /// UTF-8 or UTF-16 character is a code unit that may be part of a sequence,
    /// which has no single-scalar C projection.
    pub const fn crosses_c_boundary(self) -> bool {
        matches!(self, Self::Utf32)
    }
}

#[cfg(test)]
mod char_encoding_tests {
    use super::CharEncoding;

    #[test]
    fn the_default_encoding_is_utf32() {
        assert_eq!(CharEncoding::DEFAULT, CharEncoding::Utf32);
        assert_eq!(CharEncoding::Utf32.fol_spelling(), "chr");
        assert_eq!(CharEncoding::Utf8.fol_spelling(), "utf8");
    }

    #[test]
    fn only_utf32_crosses_the_c_boundary() {
        assert!(CharEncoding::Utf32.crosses_c_boundary());
        assert!(!CharEncoding::Utf8.crosses_c_boundary());
        assert!(!CharEncoding::Utf16.crosses_c_boundary());
    }

    #[test]
    fn code_unit_widths_are_what_the_names_say() {
        assert_eq!(CharEncoding::Utf8.code_unit_bits(), 8);
        assert_eq!(CharEncoding::Utf16.code_unit_bits(), 16);
        assert_eq!(CharEncoding::Utf32.code_unit_bits(), 32);
    }
}
