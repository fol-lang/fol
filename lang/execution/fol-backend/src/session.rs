use fol_lower::LoweredWorkspace;

/// One optimized workspace on its way to machine code.
#[derive(Debug, Clone)]
pub struct BackendSession {
    workspace: LoweredWorkspace,
}

impl BackendSession {
    pub fn new(mut workspace: LoweredWorkspace) -> Self {
        fol_lower::opt::optimize_workspace(&mut workspace);
        Self { workspace }
    }

    pub fn workspace(&self) -> &LoweredWorkspace {
        &self.workspace
    }
}
