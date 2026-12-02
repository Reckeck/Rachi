use serde::{Deserialize, Serialize};

/// Exit codes of every RachiOS binary. The numbers are a public contract:
/// scripts and hooks branch on them without parsing any output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum ExitCode {
    /// The command did what was asked.
    Ok = 0,
    /// The command ran and failed.
    Failure = 1,
    /// The input is wrong: an unknown name, a malformed value, a bad flag.
    InvalidInput = 2,
    /// Privileges are missing; retrying after obtaining them may succeed.
    AuthRequired = 3,
    /// The command worked and found problems (doctor, validate, diff).
    ProblemsFound = 4,
    /// The system is booted from a snapshot and refuses changes.
    SnapshotBoot = 5,
    /// Known but unavailable: the module is disabled, not installed, lacks the
    /// capability or its implementation is deferred. Retrying will not help.
    Unsupported = 6,
}

impl ExitCode {
    /// Every code, in numeric order.
    pub const ALL: [ExitCode; 7] = [
        ExitCode::Ok,
        ExitCode::Failure,
        ExitCode::InvalidInput,
        ExitCode::AuthRequired,
        ExitCode::ProblemsFound,
        ExitCode::SnapshotBoot,
        ExitCode::Unsupported,
    ];

    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// One line for humans; never shown under `--json`.
    pub const fn meaning(self) -> &'static str {
        match self {
            ExitCode::Ok => "ok",
            ExitCode::Failure => "the command failed",
            ExitCode::InvalidInput => "invalid input",
            ExitCode::AuthRequired => "privileges required",
            ExitCode::ProblemsFound => "problems found",
            ExitCode::SnapshotBoot => "booted from a snapshot, changes are refused",
            ExitCode::Unsupported => "not supported",
        }
    }
}

impl From<ExitCode> for u8 {
    fn from(code: ExitCode) -> u8 {
        code.as_u8()
    }
}

impl TryFrom<u8> for ExitCode {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        ExitCode::ALL
            .into_iter()
            .find(|code| code.as_u8() == value)
            .ok_or_else(|| format!("{value} is not an exit code of the agent contract"))
    }
}

impl From<ExitCode> for std::process::ExitCode {
    fn from(code: ExitCode) -> Self {
        std::process::ExitCode::from(code.as_u8())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_the_published_table() {
        let numbers: Vec<u8> = ExitCode::ALL.iter().map(|code| code.as_u8()).collect();
        assert_eq!(numbers, [0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn unknown_number_is_rejected() {
        assert!(ExitCode::try_from(7).is_err());
        assert_eq!(ExitCode::try_from(6), Ok(ExitCode::Unsupported));
    }
}
