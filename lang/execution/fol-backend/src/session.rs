use crate::identity::BackendWorkspaceIdentity;
use fol_lower::LoweredWorkspace;

/// One optimized workspace on its way to machine code.
#[derive(Debug, Clone)]
pub struct BackendSession {
    workspace: LoweredWorkspace,
    workspace_identity: BackendWorkspaceIdentity,
}

impl BackendSession {
    pub fn new(mut workspace: LoweredWorkspace) -> Self {
        fol_lower::opt::optimize_workspace(&mut workspace);
        let workspace_identity = BackendWorkspaceIdentity::for_workspace(&workspace);
        Self {
            workspace,
            workspace_identity,
        }
    }

    pub fn workspace(&self) -> &LoweredWorkspace {
        &self.workspace
    }

    pub fn workspace_identity(&self) -> &BackendWorkspaceIdentity {
        &self.workspace_identity
    }
}

#[cfg(test)]
mod tests {
    use super::BackendSession;
    use crate::testing::sample_lowered_workspace;

    #[test]
    fn backend_session_keeps_the_workspace_and_its_identity() {
        let workspace = sample_lowered_workspace();
        let session = BackendSession::new(workspace.clone());

        assert_eq!(
            session.workspace().package_count(),
            workspace.package_count()
        );
        let identity = session.workspace_identity();
        assert!(identity.artifact_name.starts_with("fol-build-app-"));
        assert_eq!(
            identity,
            BackendSession::new(workspace).workspace_identity()
        );
    }
}
