//! The error ids of `rachi-vm`, declared once and registered in one catalogue.

use rachi_agent::{AgentError, DetailField, ErrorCatalog, ErrorSpec, ExitCode};
use rachi_vmtest::VmError;

pub const DIRECTORY_REQUIRED: ErrorSpec = ErrorSpec {
    id: "vm.directory_required",
    code: ExitCode::InvalidInput,
    summary: "The command needs the directory of the test machines: --dir or RACHI_VM_DIR",
    details: &[],
};

pub const FIRMWARE_REQUIRED: ErrorSpec = ErrorSpec {
    id: "vm.firmware_required",
    code: ExitCode::InvalidInput,
    summary: "QEMU needs the directory of the UEFI firmware: --firmware-dir or RACHI_VM_FIRMWARE_DIR",
    details: &[],
};

pub const FIRMWARE_MISMATCH: ErrorSpec = ErrorSpec {
    id: "vm.firmware_mismatch",
    code: ExitCode::InvalidInput,
    summary: "--firmware contradicts the firmware the machine was made with",
    details: &[
        DetailField::required("recorded", "The firmware the machine was made with"),
        DetailField::required("asked", "The firmware that was asked for"),
    ],
};

pub const UNSUPPORTED: ErrorSpec = ErrorSpec {
    id: "vm.unsupported",
    code: ExitCode::Unsupported,
    summary: "This hypervisor cannot do what was asked, or is not installed",
    details: &[DetailField::required("hypervisor", "qemu or virtualbox")],
};

pub const FAILED: ErrorSpec = ErrorSpec {
    id: "vm.failed",
    code: ExitCode::Failure,
    summary: "The hypervisor or a file of the machine failed",
    details: &[
        DetailField::required("hypervisor", "qemu or virtualbox"),
        DetailField::optional("command", "The hypervisor's command that failed"),
    ],
};

pub const TIMED_OUT: ErrorSpec = ErrorSpec {
    id: "vm.timed_out",
    code: ExitCode::ProblemsFound,
    summary: "The machine did not do the expected in time",
    details: &[
        DetailField::required("expected", "What was waited for"),
        DetailField::required("seconds", "How long it was waited for"),
        DetailField::optional("console_tail", "The last lines of the console"),
    ],
};

pub const GUEST_COMMAND_FAILED: ErrorSpec = ErrorSpec {
    id: "vm.guest_command_failed",
    code: ExitCode::ProblemsFound,
    summary: "A command run in the guest ended with an error",
    details: &[
        DetailField::optional("exit_code", "Its exit code; absent when a signal ended it"),
        DetailField::optional("stdout", "What it printed"),
        DetailField::optional("stderr", "What it printed as errors"),
    ],
};

pub fn catalog() -> ErrorCatalog {
    ErrorCatalog::core().with(&[
        DIRECTORY_REQUIRED,
        FIRMWARE_REQUIRED,
        FIRMWARE_MISMATCH,
        UNSUPPORTED,
        FAILED,
        TIMED_OUT,
        GUEST_COMMAND_FAILED,
    ])
}

/// A harness error as one of the published ids.
pub fn from_vm(hypervisor: &str, error: VmError) -> AgentError {
    let message = error.to_string();
    match error {
        VmError::Unsupported(_) => {
            AgentError::new(UNSUPPORTED, message).detail("hypervisor", hypervisor)
        }
        VmError::Timeout { what, after } => AgentError::new(TIMED_OUT, message)
            .detail("expected", what)
            .detail("seconds", after.as_secs()),
        VmError::Tool { command, .. } => AgentError::new(FAILED, message)
            .detail("hypervisor", hypervisor)
            .detail("command", command),
        _ => AgentError::new(FAILED, message).detail("hypervisor", hypervisor),
    }
}
