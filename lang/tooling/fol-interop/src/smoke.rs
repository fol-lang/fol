use gerc::{GenerationBundle, RustAbi, RustItem, RustScalar, RustTypeKind};

/// The C symbol an import without a contract calls.
///
/// Such an import has exactly one measured function without arguments that
/// returns a 32-bit C `int`.
pub(crate) fn smoke_symbol(bundle: &GenerationBundle) -> Result<String, InteropSmokeError> {
    let [RustItem::Function(function)] = bundle.projection().items() else {
        return Err(InteropSmokeError::ExpectedSingleFunction);
    };
    if function.abi() != RustAbi::C {
        return Err(InteropSmokeError::ExpectedCAbi);
    }
    if !function.parameters().is_empty() || function.variadic() {
        return Err(InteropSmokeError::ExpectedNoArguments);
    }
    if !matches!(
        function.return_type().kind(),
        RustTypeKind::Scalar(RustScalar::CInt {
            storage_bits: 32,
            alignment_bits: 32,
        })
    ) {
        return Err(InteropSmokeError::ExpectedCInt);
    }
    Ok(function.link_name().to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteropSmokeError {
    ExpectedSingleFunction,
    ExpectedCAbi,
    ExpectedNoArguments,
    ExpectedCInt,
}

impl std::fmt::Display for InteropSmokeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::ExpectedSingleFunction => "H7 smoke requires exactly one C function",
            Self::ExpectedCAbi => "H7 smoke function must use the C calling convention",
            Self::ExpectedNoArguments => {
                "H7 smoke function must have a non-variadic void parameter list"
            }
            Self::ExpectedCInt => "H7 smoke function must return a measured 32-bit C int",
        })
    }
}

impl std::error::Error for InteropSmokeError {}
