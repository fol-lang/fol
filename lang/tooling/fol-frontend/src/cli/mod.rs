pub mod advice;
pub mod args;
mod options;
pub mod parser;

#[cfg(test)]
mod tests;

pub use args::{
    AbiCheckCommand, AbiInspectCommand, AbiSubcommand, AsmToolCommand, AsmToolSubcommand,
    BindCCommand, BindSubcommand, BuildCommand, BuildOptionArgs, BuildStepArgs, CheckCommand,
    CodeCommand, CodeSubcommand, CompileRootArgs, CompleteCommand, CompletionCommand,
    CompletionShellArg, EditorFormatCommand, EditorPathCommand, EditorReferenceCommand,
    EditorRenameCommand, EditorSetupCommand, EmitCommand, EmitLoweredCommand, EmitSubcommand,
    ExplainCommand, FetchCommand, FrontendCommand, FrontendProfile, InitCommand, NewCommand,
    PackCommand, PackSubcommand, ProofCommand, ProofSubcommand, RunCommand, TestCommand,
    ToolCommand, ToolSubcommand, TreeSubcommand, UnitCommand, UpdateCommand, WorkSubcommand,
};
pub use parser::{requested_output_mode, FrontendCli, ParseError, ParseErrorKind};
