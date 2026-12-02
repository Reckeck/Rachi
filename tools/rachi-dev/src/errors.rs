//! The error ids of `rachi-dev`, declared once and registered in one catalogue.

use rachi_agent::{AgentError, DetailField, ErrorCatalog, ErrorSpec, ExitCode};

pub const METADATA_FAILED: ErrorSpec = ErrorSpec {
    id: "dev.metadata_failed",
    code: ExitCode::Failure,
    summary: "cargo metadata could not describe the workspace",
    details: &[
        DetailField::optional("manifest_path", "The Cargo.toml that was queried"),
        DetailField::optional("cause", "Underlying error text, not localised"),
    ],
};

pub const VCS_FAILED: ErrorSpec = ErrorSpec {
    id: "dev.vcs_failed",
    code: ExitCode::Failure,
    summary: "jj or git could not list the changed files",
    details: &[
        DetailField::required("command", "The command line that failed"),
        DetailField::optional("cause", "Underlying error text, not localised"),
    ],
};

pub const IO_FAILED: ErrorSpec = ErrorSpec {
    id: "dev.io_failed",
    code: ExitCode::Failure,
    summary: "A directory or file could not be read",
    details: &[
        DetailField::required("path", "The path that failed"),
        DetailField::optional("cause", "Underlying error text, not localised"),
    ],
};

/// Every id this binary can print.
pub fn catalog() -> ErrorCatalog {
    ErrorCatalog::core().with(&[METADATA_FAILED, VCS_FAILED, IO_FAILED])
}

pub fn metadata_failed(manifest_path: &str, cause: impl std::fmt::Display) -> AgentError {
    AgentError::new(METADATA_FAILED, "cargo metadata failed")
        .detail("manifest_path", manifest_path)
        .detail("cause", cause.to_string())
}

pub fn vcs_failed(command: &str, cause: impl std::fmt::Display) -> AgentError {
    AgentError::new(VCS_FAILED, format!("`{command}` failed"))
        .detail("command", command)
        .detail("cause", cause.to_string())
}

pub fn io_failed(path: &std::path::Path, cause: impl std::fmt::Display) -> AgentError {
    AgentError::new(IO_FAILED, format!("cannot read {}", path.display()))
        .detail("path", path.display().to_string())
        .detail("cause", cause.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_ids_are_registered_next_to_the_core_ones() {
        let catalog = catalog();
        for id in ["dev.metadata_failed", "dev.vcs_failed", "dev.io_failed"] {
            assert_eq!(
                catalog.get(id).map(|spec| spec.code),
                Some(ExitCode::Failure)
            );
        }
        assert!(catalog.get("input.invalid").is_some());
    }

    #[test]
    fn constructors_set_every_required_detail() {
        let error = vcs_failed("jj diff", "no such file");
        assert!(error.missing_details().is_empty());
        let error = io_failed(std::path::Path::new("x"), "denied");
        assert!(error.missing_details().is_empty());
    }
}
