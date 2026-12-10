//! The error ids of `rachi-install`, declared once and registered in one catalogue.

use rachi_agent::{DetailField, ErrorCatalog, ErrorSpec, ExitCode};

pub const ANSWERS_INVALID: ErrorSpec = ErrorSpec {
    id: "install.answers_invalid",
    code: ExitCode::InvalidInput,
    summary: "The answer file is missing, cannot be parsed or asks for something impossible",
    details: &[
        DetailField::optional("file", "The answer file"),
        DetailField::optional("issues", "What is wrong, one entry per field"),
    ],
};

pub const CONFIRMATION_REQUIRED: ErrorSpec = ErrorSpec {
    id: "install.confirmation_required",
    code: ExitCode::InvalidInput,
    summary: "The installation erases a disk and was not confirmed with --yes",
    details: &[DetailField::required(
        "disk",
        "The disk that would be erased",
    )],
};

pub const PLAN_REFUSED: ErrorSpec = ErrorSpec {
    id: "install.plan_refused",
    code: ExitCode::InvalidInput,
    summary: "The machine cannot take the installation that was asked for",
    details: &[DetailField::optional("cause", "Why, not localised")],
};

pub const SECURE_BOOT_FOREIGN_KEYS: ErrorSpec = ErrorSpec {
    id: "install.secure_boot_foreign_keys",
    code: ExitCode::Unsupported,
    summary: "Secure Boot is on with keys that are not the machine's own; nothing was written. Turn it off or enter Setup Mode in the firmware setup",
    details: &[],
};

pub const SECRET_MISSING: ErrorSpec = ErrorSpec {
    id: "install.secret_missing",
    code: ExitCode::InvalidInput,
    summary: "A file with a passphrase or a password hash named by the answer file is missing or empty",
    details: &[DetailField::required("file", "The missing file")],
};

pub const STATE_MISSING: ErrorSpec = ErrorSpec {
    id: "install.state_missing",
    code: ExitCode::InvalidInput,
    summary: "There is no installation to resume, or its record cannot be read",
    details: &[
        DetailField::required("file", "The state file"),
        DetailField::optional("cause", "Underlying error text, not localised"),
    ],
};

pub const STATE_MISMATCH: ErrorSpec = ErrorSpec {
    id: "install.state_mismatch",
    code: ExitCode::InvalidInput,
    summary: "The answer file differs from the one the interrupted installation was started with",
    details: &[DetailField::required("file", "The state file")],
};

pub const STATE_OTHER_FIRMWARE: ErrorSpec = ErrorSpec {
    id: "install.state_other_firmware",
    code: ExitCode::InvalidInput,
    summary: "The interrupted installation was planned for other firmware than the machine was started with now; nothing was written",
    details: &[
        DetailField::required("file", "The state file"),
        DetailField::required("planned", "The firmware the installation was planned for"),
        DetailField::required("booted", "The firmware that started the machine now"),
    ],
};

pub const PROBE_FAILED: ErrorSpec = ErrorSpec {
    id: "install.probe_failed",
    code: ExitCode::Failure,
    summary: "The machine could not be examined",
    details: &[
        DetailField::required("operation", "What was being asked of the system"),
        DetailField::optional("cause", "Underlying error text, not localised"),
    ],
};

pub const STEP_FAILED: ErrorSpec = ErrorSpec {
    id: "install.step_failed",
    code: ExitCode::Failure,
    summary: "A step of the installation failed; what it held was released and the installation can be resumed",
    details: &[
        DetailField::required("step", "Id of the step"),
        DetailField::optional("operation", "What was being asked of the system"),
        DetailField::optional("cause", "Underlying error text, not localised"),
    ],
};

pub const CANCELLED: ErrorSpec = ErrorSpec {
    id: "install.cancelled",
    code: ExitCode::Failure,
    summary: "The installation was stopped on request (Ctrl-C, SIGTERM)",
    details: &[DetailField::required(
        "before",
        "Id of the step that did not start or did not finish",
    )],
};

pub fn catalog() -> ErrorCatalog {
    ErrorCatalog::core().with(&[
        ANSWERS_INVALID,
        CONFIRMATION_REQUIRED,
        PLAN_REFUSED,
        SECURE_BOOT_FOREIGN_KEYS,
        SECRET_MISSING,
        STATE_MISSING,
        STATE_MISMATCH,
        STATE_OTHER_FIRMWARE,
        PROBE_FAILED,
        STEP_FAILED,
        CANCELLED,
    ])
}
