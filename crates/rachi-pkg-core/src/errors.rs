//! The error ids `pkg.*`.
//!
//! Declared here, raised by the backends, the engine and the helper; a
//! binary adds [`ALL`] to its catalogue. Ids are added and never renamed.

use rachi_agent::{AgentError, DetailField, ErrorSpec, ExitCode};

use crate::types::BackendId;

pub const BUSY: ErrorSpec = ErrorSpec {
    id: "pkg.busy",
    code: ExitCode::Failure,
    summary: "Another operation is changing packages; one runs at a time",
    details: &[],
};

pub const NOT_FOUND: ErrorSpec = ErrorSpec {
    id: "pkg.not_found",
    code: ExitCode::InvalidInput,
    summary: "The source has no package of this name",
    details: &[
        DetailField::required("backend", "Id of the backend that was asked"),
        DetailField::required("package", "The name nobody knows"),
    ],
};

pub const FAILED: ErrorSpec = ErrorSpec {
    id: "pkg.failed",
    code: ExitCode::Failure,
    summary: "The operation failed; the details say what it left behind",
    details: &[
        DetailField::required("backend", "Id of the backend that failed"),
        DetailField::required("changed", "Whether the set of installed packages changed"),
        DetailField::optional("reason", "What the tool said, not localised"),
        DetailField::optional("tx", "Id of the transaction the operation ran in"),
        DetailField::optional(
            "rolled_back",
            "Whether the change was taken back by rolling the transaction back",
        ),
        DetailField::optional(
            "outcome",
            "The outcome of that rollback: applied or needs_reboot",
        ),
    ],
};

pub const BACKEND_FAILED: ErrorSpec = ErrorSpec {
    id: "pkg.backend_failed",
    code: ExitCode::Failure,
    summary: "The backend process crashed, hung or broke the protocol; the next call starts it again",
    details: &[
        DetailField::required("backend", "Id of the backend"),
        DetailField::optional("reason", "What went wrong, not localised"),
    ],
};

pub const DB_STALE: ErrorSpec = ErrorSpec {
    id: "pkg.db_stale",
    code: ExitCode::Failure,
    summary: "The package database is older than the mirror; update first",
    details: &[
        DetailField::required("backend", "Id of the backend"),
        DetailField::optional("package", "The package the mirror no longer has"),
    ],
};

pub const REVIEW_REQUIRED: ErrorSpec = ErrorSpec {
    id: "pkg.review_required",
    code: ExitCode::AuthRequired,
    summary: "A person has to read the build recipe and confirm its checksum",
    details: &[
        DetailField::required("backend", "Id of the backend"),
        DetailField::required("package", "The package to be built"),
        DetailField::required("sha256", "Checksum of the recipe to confirm"),
    ],
};

/// Every id of the packages, in the order they are published.
pub const ALL: &[ErrorSpec] = &[
    BUSY,
    NOT_FOUND,
    FAILED,
    BACKEND_FAILED,
    DB_STALE,
    REVIEW_REQUIRED,
];

pub fn not_found(backend: &BackendId, package: &str) -> AgentError {
    AgentError::new(NOT_FOUND, format!("{backend} has no package `{package}`"))
        .detail("backend", backend.as_str())
        .detail("package", package)
}

/// `changed` tells whether the set of installed packages is another one now.
pub fn failed(backend: &BackendId, reason: &str, changed: bool) -> AgentError {
    AgentError::new(FAILED, format!("{backend} failed: {reason}"))
        .detail("backend", backend.as_str())
        .detail("changed", changed)
        .detail("reason", reason)
}

pub fn backend_failed(backend: &BackendId, reason: &str) -> AgentError {
    AgentError::new(
        BACKEND_FAILED,
        format!("the backend {backend} stopped working: {reason}"),
    )
    .detail("backend", backend.as_str())
    .detail("reason", reason)
}
