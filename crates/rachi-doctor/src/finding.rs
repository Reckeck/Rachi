use schemars::JsonSchema;
use serde::Serialize;

/// How bad a finding is. `Critical` and `Warning` are problems (exit code 4);
/// `Info` is something worth knowing on a healthy system.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Critical,
    Warning,
    Info,
}

/// What to do about a finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Fix {
    /// For a human; may be localised later.
    pub hint: String,
    /// A command that repairs or shows more, when there is one.
    pub command: Option<String>,
    /// Whether `rachi doctor --fix` applies the repair without asking.
    pub auto: bool,
}

/// One thing a check found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Finding {
    /// Stable dotted identifier, never localised.
    pub id: &'static str,
    pub severity: Severity,
    /// What was seen, with the names and numbers; not localised.
    pub evidence: String,
    pub fix: Option<Fix>,
}

/// How many findings of each severity a report holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Summary {
    pub critical: usize,
    pub warning: usize,
    pub info: usize,
}
