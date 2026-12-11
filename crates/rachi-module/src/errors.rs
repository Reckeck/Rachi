//! The error ids `module.*` of this crate.
//!
//! The shared catalogue of `rachi-agent` holds `module.unsupported` and
//! `module.deferred`; neither says "refused because of the state of the
//! modules", so these are declared here. A binary adds [`ALL`] to its
//! catalogue. Ids are added and never renamed.

use rachi_agent::{AgentError, DetailField, ErrorSpec, ExitCode, ids};
use rachi_host::HostError;

pub const NOT_INSTALLED: ErrorSpec = ErrorSpec {
    id: "module.not_installed",
    code: ExitCode::InvalidInput,
    summary: "No installed manifest declares this module",
    details: &[
        DetailField::required("module", "Module id, <kind>.<id>"),
        DetailField::optional(
            "required_by",
            "The module that needs it, when it is a requirement",
        ),
    ],
};

pub const HAS_FINDINGS: ErrorSpec = ErrorSpec {
    id: "module.has_findings",
    code: ExitCode::Failure,
    summary: "The manifest of the module has findings; such a module is not enabled",
    details: &[
        DetailField::required("module", "Module id, <kind>.<id>"),
        DetailField::required("findings", "The ids of the findings"),
    ],
};

pub const REQUIRES_CYCLE: ErrorSpec = ErrorSpec {
    id: "module.requires_cycle",
    code: ExitCode::Failure,
    summary: "The requirements of the module lead back to it",
    details: &[
        DetailField::required("module", "Module id, <kind>.<id>"),
        DetailField::required("cycle", "The modules on the way round, in order"),
    ],
};

pub const CONFLICT: ErrorSpec = ErrorSpec {
    id: "module.conflict",
    code: ExitCode::Failure,
    summary: "The module conflicts with one that is enabled or would be enabled with it",
    details: &[
        DetailField::required("module", "Module id, <kind>.<id>"),
        DetailField::required("with", "The module it conflicts with"),
    ],
};

pub const REQUIRED_BY: ErrorSpec = ErrorSpec {
    id: "module.required_by",
    code: ExitCode::Failure,
    summary: "Another enabled module requires this one",
    details: &[
        DetailField::required("module", "Module id, <kind>.<id>"),
        DetailField::required("required_by", "The enabled modules that require it"),
    ],
};

pub const PROTECTED: ErrorSpec = ErrorSpec {
    id: "module.protected",
    code: ExitCode::Failure,
    summary: "The module cannot be disabled: the system needs it",
    details: &[
        DetailField::required("module", "Module id, <kind>.<id>"),
        DetailField::required("reason", "Why it stays"),
    ],
};

pub const CONFIG_INVALID: ErrorSpec = ErrorSpec {
    id: "module.config_invalid",
    code: ExitCode::ProblemsFound,
    summary: "A modules.toml cannot be read; the file is left as it is",
    details: &[
        DetailField::required("path", "The file"),
        DetailField::required("reason", "What is wrong with it"),
    ],
};

/// Every id of the modules, in the order they are published.
pub const ALL: &[ErrorSpec] = &[
    NOT_INSTALLED,
    HAS_FINDINGS,
    REQUIRES_CYCLE,
    CONFLICT,
    REQUIRED_BY,
    PROTECTED,
    CONFIG_INVALID,
];

/// A refusal of the machine: no right is `auth.required`, anything else is
/// not this crate's to explain.
pub(crate) fn from_host(error: HostError) -> AgentError {
    if error.is_denied() {
        AgentError::new(ids::AUTH_REQUIRED, error.to_string())
    } else {
        AgentError::internal(error)
    }
}
