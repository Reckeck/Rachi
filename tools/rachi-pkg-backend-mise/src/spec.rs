//! A package of the manifest as `mise` wants it on the command line.

use rachi_agent::AgentError;
use rachi_pkg_core::types::PkgRef;
use serde_json::Value;

use crate::names;

/// The settings of a package that mise knows: the options of the backend
/// `http`. Anything else is refused, so a misspelling is not dropped quietly.
const SETTINGS: [&str; 2] = ["url", "checksum"];

/// A package asked for, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    pub tool: String,
    pub version: Option<String>,
    pub url: Option<String>,
    pub checksum: Option<String>,
}

impl Spec {
    pub fn from_package(package: &PkgRef) -> Result<Self, AgentError> {
        if let Some(unknown) = package
            .settings
            .keys()
            .find(|key| !SETTINGS.contains(&key.as_str()))
        {
            return Err(AgentError::invalid_input(format!(
                "`{unknown}` is not a setting of a mise tool"
            ))
            .detail("expected", "url, checksum"));
        }
        let setting = |key: &str, check: fn(&str) -> Result<&str, AgentError>| match package
            .settings
            .get(key)
        {
            None => Ok(None),
            Some(Value::String(value)) => check(value).map(|value| Some(value.to_owned())),
            Some(other) => Err(AgentError::invalid_input(format!(
                "the setting `{key}` of {} is text, not {other}",
                package.name
            ))),
        };
        Ok(Self {
            tool: names::tool(&package.name)?.to_owned(),
            version: package
                .version
                .as_deref()
                .map(|version| names::version(version).map(str::to_owned))
                .transpose()?,
            url: setting("url", names::url)?,
            checksum: setting("checksum", names::checksum)?,
        })
    }

    /// `tool`, `tool@1.0`, `tool[url=…,checksum=…]@1.0`.
    pub fn argument(&self) -> String {
        let mut options = Vec::new();
        if let Some(url) = &self.url {
            options.push(format!("url={url}"));
        }
        if let Some(checksum) = &self.checksum {
            options.push(format!("checksum={checksum}"));
        }
        let mut argument = self.tool.clone();
        if !options.is_empty() {
            argument.push_str(&format!("[{}]", options.join(",")));
        }
        if let Some(version) = &self.version {
            argument.push_str(&format!("@{version}"));
        }
        argument
    }
}
