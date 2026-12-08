use schemars::JsonSchema;
use serde::Serialize;

/// Why a configuration cannot be installed as written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum IssueKind {
    /// The value is wrong: a typo, a missing field, two fields that contradict.
    Invalid,
    /// The value names something real that this version does not install yet.
    Deferred,
}

/// One finding of the validator. `field` is the dotted path in the answer file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Issue {
    pub kind: IssueKind,
    pub field: String,
    pub message: String,
}

impl Issue {
    pub fn invalid(field: &str, message: impl Into<String>) -> Self {
        Self {
            kind: IssueKind::Invalid,
            field: field.to_owned(),
            message: message.into(),
        }
    }

    pub fn deferred(field: &str, message: impl Into<String>) -> Self {
        Self {
            kind: IssueKind::Deferred,
            field: field.to_owned(),
            message: message.into(),
        }
    }
}
