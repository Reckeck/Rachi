use crate::ExitCode;

/// One machine-readable field of an error's `details` object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DetailField {
    pub name: &'static str,
    pub description: &'static str,
    /// Whether every error with this id carries the field.
    pub required: bool,
}

impl DetailField {
    pub const fn required(name: &'static str, description: &'static str) -> Self {
        Self {
            name,
            description,
            required: true,
        }
    }

    pub const fn optional(name: &'static str, description: &'static str) -> Self {
        Self {
            name,
            description,
            required: false,
        }
    }
}

/// The declaration of one error id: its exit code and the fields of `details`.
///
/// Ids are added and never renamed: a caller may branch on any id it has seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErrorSpec {
    /// Stable dotted identifier, never localised.
    pub id: &'static str,
    pub code: ExitCode,
    pub summary: &'static str,
    pub details: &'static [DetailField],
}

/// Ids every binary shares.
pub mod ids {
    use super::{DetailField, ErrorSpec};
    use crate::ExitCode;

    pub const INTERNAL: ErrorSpec = ErrorSpec {
        id: "internal.error",
        code: ExitCode::Failure,
        summary: "The command failed for a reason that has no id of its own",
        details: &[DetailField::optional(
            "cause",
            "Underlying error text, not localised",
        )],
    };

    pub const INPUT_INVALID: ErrorSpec = ErrorSpec {
        id: "input.invalid",
        code: ExitCode::InvalidInput,
        summary: "An argument, flag or input file is wrong",
        details: &[
            DetailField::optional("argument", "Name of the offending argument or key"),
            DetailField::optional("value", "The rejected value"),
            DetailField::optional("expected", "Accepted values or format"),
        ],
    };

    pub const AUTH_REQUIRED: ErrorSpec = ErrorSpec {
        id: "auth.required",
        code: ExitCode::AuthRequired,
        summary: "Privileges are missing; retrying after obtaining them may succeed",
        details: &[
            DetailField::optional("action", "The privileged action that was refused"),
            DetailField::optional(
                "reason",
                "`no_agent`: nobody could be asked; `refused`: a person was asked and did not confirm",
            ),
        ],
    };

    pub const MODULE_UNSUPPORTED: ErrorSpec = ErrorSpec {
        id: "module.unsupported",
        code: ExitCode::Unsupported,
        summary: "The module is disabled, not installed or lacks the capability",
        details: &[
            DetailField::required("module", "Module id, <kind>.<id>"),
            DetailField::optional("cap", "The capability that is missing"),
            DetailField::optional(
                "config",
                "The snapshot configuration the system does not have",
            ),
        ],
    };

    pub const MODULE_DEFERRED: ErrorSpec = ErrorSpec {
        id: "module.deferred",
        code: ExitCode::Unsupported,
        summary: "The module is known but its implementation is deferred",
        details: &[DetailField::required("module", "Module id, <kind>.<id>")],
    };
}

/// The shared ids, in the order they are published.
pub const CORE_ERRORS: &[ErrorSpec] = &[
    ids::INTERNAL,
    ids::INPUT_INVALID,
    ids::AUTH_REQUIRED,
    ids::MODULE_UNSUPPORTED,
    ids::MODULE_DEFERRED,
];

/// Every error id a binary can print: the shared ones plus its own.
#[derive(Clone, Debug)]
pub struct ErrorCatalog {
    specs: Vec<ErrorSpec>,
}

impl ErrorCatalog {
    /// The shared ids only.
    pub fn core() -> Self {
        Self {
            specs: CORE_ERRORS.to_vec(),
        }
    }

    /// Adds a binary's own ids.
    ///
    /// # Panics
    /// When an id is declared twice or is not in dotted lowercase form: both are
    /// programming errors that must not reach a release.
    pub fn with(mut self, own: &[ErrorSpec]) -> Self {
        for spec in own {
            assert!(
                is_dotted_id(spec.id),
                "error id `{}` is not dotted lowercase",
                spec.id
            );
            assert!(
                self.get(spec.id).is_none(),
                "error id `{}` is declared twice",
                spec.id
            );
            self.specs.push(*spec);
        }
        self
    }

    pub fn get(&self, id: &str) -> Option<&ErrorSpec> {
        self.specs.iter().find(|spec| spec.id == id)
    }

    /// Specs sorted by id, the order of the published schema.
    pub fn sorted(&self) -> Vec<ErrorSpec> {
        let mut specs = self.specs.clone();
        specs.sort_by_key(|spec| spec.id);
        specs
    }
}

fn is_dotted_id(id: &str) -> bool {
    let mut segments = 0;
    for segment in id.split('.') {
        let well_formed = !segment.is_empty()
            && segment.chars().all(|symbol| {
                symbol.is_ascii_lowercase() || symbol.is_ascii_digit() || symbol == '_'
            });
        if !well_formed {
            return false;
        }
        segments += 1;
    }
    segments >= 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_ids_are_well_formed_and_unique() {
        let catalog = ErrorCatalog { specs: Vec::new() }.with(CORE_ERRORS);
        assert_eq!(catalog.sorted().len(), CORE_ERRORS.len());
    }

    #[test]
    #[should_panic(expected = "declared twice")]
    fn duplicate_id_is_refused() {
        let _ = ErrorCatalog::core().with(&[ids::INTERNAL]);
    }

    #[test]
    #[should_panic(expected = "not dotted lowercase")]
    fn malformed_id_is_refused() {
        let bad = ErrorSpec {
            id: "Broken",
            code: ExitCode::Failure,
            summary: "",
            details: &[],
        };
        let _ = ErrorCatalog::core().with(&[bad]);
    }
}
