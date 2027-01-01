// Proper AST Design for FOL Language
// Based on FOL language specification from the book

pub mod node;
pub mod options;
mod source_parsing;
pub mod syntax;
pub mod types;
pub mod visitor;

pub use node::AstNode;
pub use options::{
    asm_decl_visibility, asm_options_abi, asm_options_allow_unsaved, asm_options_inline,
    asm_options_single_arch, binding_is_mutable, decl_visibility, declared_standard_parts_of_bound,
    fun_decl_visibility, fun_options_are_ghost, is_capability_standard,
    is_compiler_owned_generic_constraint, type_decl_visibility, use_decl_visibility,
    var_decl_visibility, AsmOption, AsmTargetArm, BinaryOperator, CallSurface, CharEncoding,
    CommentKind, ContainerType, DeclOption, FloatSize, FunOption, IntSize, Literal,
    OwnershipOption, Promise, StandardKind, TypeOption, UnaryOperator, UseOption, UsePathSegment,
    UsePathSeparator, VarOption, CAPABILITY_STANDARDS,
};
pub use source_parsing::{parse_planned_sources, parse_sources};
pub use syntax::{
    ParsedDeclScope, ParsedDeclVisibility, ParsedPackage, ParsedSourceUnit, ParsedSourceUnitKind,
    ParsedTopLevel, ParsedTopLevelMeta, SyntaxIndex, SyntaxNodeId, SyntaxOrigin,
};
pub use types::{
    declared_standard_of_constraint, BindingPattern, ChannelEndpoint, Connective, EntryVariantMeta,
    FolType, Generic, InquiryTarget, LogClause, LoopCondition, Parameter, Pattern,
    PointerQualifier, ProofBlock, QualifiedPath, Quantifier, RecordFieldMeta, RecordInitField,
    RollingBinding, RoutineCapture, SelectArm, Tactic, TacticArg, TacticArm, TacticOption,
    ThmOption, TypeDefinition, WhenCase,
};
pub use visitor::AstVisitor;

// Re-export modules
pub mod parser;
pub use parser::{AstParser, ParseError, ParseErrorKind};

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn syntax_index_assigns_stable_insertion_order_ids() {
        let mut index = SyntaxIndex::default();
        let first = index.insert(SyntaxOrigin {
            file: Some("alpha.fol".into()),
            line: 1,
            column: 1,
            length: 3,
        });
        let second = index.insert(SyntaxOrigin {
            file: Some("beta.fol".into()),
            line: 2,
            column: 4,
            length: 2,
        });

        assert_eq!(first, SyntaxNodeId(0));
        assert_eq!(second, SyntaxNodeId(1));
        assert_eq!(
            index.origin(second),
            Some(&SyntaxOrigin {
                file: Some("beta.fol".into()),
                line: 2,
                column: 4,
                length: 2,
            })
        );
    }
}
