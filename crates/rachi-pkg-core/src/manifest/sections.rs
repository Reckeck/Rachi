//! Reading the sections of `packages.toml`: the shape of a section decides
//! how it is read, whatever its id.

use std::collections::BTreeSet;

use serde_json::{Map, Value as Json};
use toml_edit::{Item, TableLike};

use super::value::item_to_json;
use super::{Finding, Section, Shape};
use crate::types::{BackendId, PkgRef};

const PACKAGES: &str = "packages";
const TOOLS: &str = "tools";
const NAME: &str = "name";
const VERSION: &str = "version";
const IMAGE: &str = "image";

/// The shape a section is written in, or why it has none.
pub(super) fn shape_of(item: &Item) -> Result<Shape, String> {
    if matches!(item, Item::ArrayOfTables(_)) {
        return Ok(Shape::Tables);
    }
    let Some(table) = item.as_table_like() else {
        return Err("a section is a table or an array of tables".to_owned());
    };
    match (table.contains_key(PACKAGES), table.contains_key(TOOLS)) {
        (true, false) => Ok(Shape::Packages),
        (false, true) => Ok(Shape::Tools),
        (true, true) => Err("has both `packages` and `tools`".to_owned()),
        (false, false) => {
            Err("has neither `packages` nor `tools`, and is not an array of tables".to_owned())
        }
    }
}

/// Every section of the document; what is wrong goes to `findings`.
pub(super) fn read_all(
    document: &toml_edit::DocumentMut,
    findings: &mut Vec<Finding>,
) -> Vec<Section> {
    let mut sections = Vec::new();
    for (key, item) in document.iter() {
        let backend = match BackendId::new(key) {
            Ok(backend) => backend,
            Err(error) => {
                findings.push(Finding::new(key, error.message()));
                continue;
            }
        };
        let shape = match shape_of(item) {
            Ok(shape) => shape,
            Err(message) => {
                findings.push(Finding::new(key, message));
                continue;
            }
        };
        let reader = Reader {
            key,
            backend: &backend,
            findings,
        };
        let packages = match shape {
            Shape::Packages => reader.packages(item),
            Shape::Tools => reader.tools(item),
            Shape::Tables => reader.tables(item),
        };
        sections.push(Section {
            backend,
            shape,
            packages,
        });
    }
    sections
}

/// Everything of one section is read here; the keys in findings are
/// `section.key[index]`.
struct Reader<'run> {
    key: &'run str,
    backend: &'run BackendId,
    findings: &'run mut Vec<Finding>,
}

impl Reader<'_> {
    fn finding(&mut self, path: &str, message: impl Into<String>) {
        self.findings
            .push(Finding::new(format!("{}{path}", self.key), message));
    }

    fn package(&self, name: &str, version: Option<String>, settings: Map<String, Json>) -> PkgRef {
        PkgRef {
            backend: self.backend.clone(),
            name: name.to_owned(),
            version,
            settings,
        }
    }

    fn accept_name(&mut self, path: &str, name: &str, seen: &mut BTreeSet<String>) -> bool {
        if name.is_empty() {
            self.finding(path, "the name is empty");
            false
        } else if !seen.insert(name.to_owned()) {
            self.finding(path, format!("`{name}` is there twice"));
            false
        } else {
            true
        }
    }

    fn string_of(&mut self, path: &str, item: &Item) -> Option<String> {
        let text = item.as_str().map(str::to_owned);
        if text.is_none() {
            self.finding(path, "must be a string");
        }
        text
    }

    fn packages(mut self, item: &Item) -> Vec<PkgRef> {
        let Some(table) = item.as_table_like() else {
            return Vec::new();
        };
        let settings = settings_except(table, &[PACKAGES]);
        let Some(array) = table.get(PACKAGES).and_then(Item::as_array) else {
            self.finding(".packages", "must be a list of names");
            return Vec::new();
        };
        let mut seen = BTreeSet::new();
        let mut packages = Vec::new();
        for (index, value) in array.iter().enumerate() {
            let path = format!(".packages[{index}]");
            let Some(name) = value.as_str() else {
                self.finding(&path, "must be a string");
                continue;
            };
            if self.accept_name(&path, name, &mut seen) {
                packages.push(self.package(name, None, settings.clone()));
            }
        }
        packages
    }

    fn tools(mut self, item: &Item) -> Vec<PkgRef> {
        let Some(tools) = item
            .as_table_like()
            .and_then(|table| table.get(TOOLS))
            .and_then(Item::as_table_like)
        else {
            self.finding(".tools", "must be a table of name = version");
            return Vec::new();
        };
        let mut packages = Vec::new();
        for (name, entry) in tools.iter() {
            let path = format!(".tools.{name}");
            if name.is_empty() {
                self.finding(&path, "the name is empty");
            } else if let Some(text) = entry.as_str() {
                packages.push(self.package(name, Some(text.to_owned()), Map::new()));
            } else if let Some(table) = entry.as_table_like() {
                let version = table
                    .get(VERSION)
                    .and_then(|item| self.string_of(&format!("{path}.{VERSION}"), item));
                let settings = settings_except(table, &[VERSION]);
                packages.push(self.package(name, version, settings));
            } else {
                self.finding(&path, "must be a version or a table with `version`");
            }
        }
        packages
    }

    fn tables(mut self, item: &Item) -> Vec<PkgRef> {
        let Some(entries) = item.as_array_of_tables() else {
            return Vec::new();
        };
        let mut seen = BTreeSet::new();
        let mut packages = Vec::new();
        for (index, table) in entries.iter().enumerate() {
            let path = format!("[{index}]");
            let Some(name) = table.get(NAME).and_then(Item::as_str) else {
                self.finding(&format!("{path}.{NAME}"), "must be a string");
                continue;
            };
            let version = table
                .get(IMAGE)
                .and_then(|item| self.string_of(&format!("{path}.{IMAGE}"), item));
            let settings = settings_except(table, &[NAME, IMAGE]);
            if self.accept_name(&format!("{path}.{NAME}"), name, &mut seen) {
                packages.push(self.package(name, version, settings));
            }
        }
        packages
    }
}

fn settings_except(table: &dyn TableLike, keys: &[&str]) -> Map<String, Json> {
    table
        .iter()
        .filter(|(key, _)| !keys.contains(key))
        .map(|(key, item)| (key.to_owned(), item_to_json(item)))
        .collect()
}
