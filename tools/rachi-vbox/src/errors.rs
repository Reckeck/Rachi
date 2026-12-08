//! The error ids of `rachi-vbox`, declared once and registered in one catalogue.

use rachi_agent::{DetailField, ErrorCatalog, ErrorSpec, ExitCode};

pub const NOT_INSTALLED: ErrorSpec = ErrorSpec {
    id: "vbox.not_installed",
    code: ExitCode::Unsupported,
    summary: "VBoxManage was not found: VirtualBox is not installed on this machine",
    details: &[DetailField::optional(
        "cause",
        "Underlying error text, not localised",
    )],
};

pub const COMMAND_FAILED: ErrorSpec = ErrorSpec {
    id: "vbox.command_failed",
    code: ExitCode::Failure,
    summary: "A VBoxManage command failed",
    details: &[
        DetailField::required("command", "The command line that failed"),
        DetailField::optional("cause", "What VBoxManage printed, not localised"),
    ],
};

pub const DIRECTORY_REQUIRED: ErrorSpec = ErrorSpec {
    id: "vbox.directory_required",
    code: ExitCode::InvalidInput,
    summary: "The command needs the directory of the test machines: --dir or RACHI_VBOX_DIR",
    details: &[],
};

pub const FILE_FAILED: ErrorSpec = ErrorSpec {
    id: "vbox.file_failed",
    code: ExitCode::Failure,
    summary: "A file of the machine could not be read",
    details: &[
        DetailField::required("path", "The file"),
        DetailField::optional("cause", "Underlying error text, not localised"),
    ],
};

pub const EXPECTATION_TIMED_OUT: ErrorSpec = ErrorSpec {
    id: "vbox.expectation_timed_out",
    code: ExitCode::ProblemsFound,
    summary: "The machine did not print the expected text on its console in time",
    details: &[
        DetailField::required("expected", "The text that was waited for"),
        DetailField::required("seconds", "How long it was waited for"),
        DetailField::optional("console_tail", "The last lines of the console"),
    ],
};

pub fn catalog() -> ErrorCatalog {
    ErrorCatalog::core().with(&[
        NOT_INSTALLED,
        COMMAND_FAILED,
        DIRECTORY_REQUIRED,
        FILE_FAILED,
        EXPECTATION_TIMED_OUT,
    ])
}
