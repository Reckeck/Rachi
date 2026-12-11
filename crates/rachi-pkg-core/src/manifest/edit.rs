//! Editing the document in place: what is not touched stays byte for byte,
//! with its comments, its order and its spacing.

use serde_json::{Map, Value as Json};
use toml_edit::{
    Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike, Value, value,
};

use super::Shape;
use super::sections::shape_of;
use super::value::{inline_table, json_to_value, set_value};
use crate::types::PkgRef;

const PACKAGES: &str = "packages";
const TOOLS: &str = "tools";
const NAME: &str = "name";
const VERSION: &str = "version";
const IMAGE: &str = "image";
/// What a tool is installed at when nobody said.
const ANY_VERSION: &str = "latest";

pub(super) fn add(document: &mut DocumentMut, package: &PkgRef, shape: Shape) {
    let key = package.backend.as_str();
    let Some(item) = document.get_mut(key) else {
        let section = new_section(package, shape);
        document.insert(key, section);
        if document.len() > 1
            && let Some(table) = document.get_mut(key).and_then(Item::as_table_mut)
        {
            table.decor_mut().set_prefix("\n");
        }
        return;
    };
    match shape_of(item) {
        Ok(Shape::Packages) => add_name(item, &package.name),
        Ok(Shape::Tools) => add_tool(item, package),
        Ok(Shape::Tables) => add_entry(item, package),
        Err(_) => {}
    }
}

pub(super) fn remove(document: &mut DocumentMut, package: &PkgRef) {
    let Some(item) = document.get_mut(package.backend.as_str()) else {
        return;
    };
    match shape_of(item) {
        Ok(Shape::Packages) => remove_name(item, &package.name),
        Ok(Shape::Tools) => remove_tool(item, &package.name),
        Ok(Shape::Tables) => {
            if let Some(entries) = item.as_array_of_tables_mut() {
                let position = entries.iter().position(|table| {
                    table.get(NAME).and_then(Item::as_str) == Some(&package.name)
                });
                if let Some(index) = position {
                    entries.remove(index);
                }
            }
        }
        Err(_) => {}
    }
}

/// The space before the closing brace of `{ a = "1", b = "2" }` belongs to
/// the last value; it moves to the new last one.
fn remove_tool(section: &mut Item, name: &str) {
    let Some(tools) = section
        .as_table_like_mut()
        .and_then(|table| table.get_mut(TOOLS))
    else {
        return;
    };
    let inline = matches!(tools, Item::Value(Value::InlineTable(_)));
    let Some(table) = tools.as_table_like_mut() else {
        return;
    };
    let was_last = table.iter().last().is_some_and(|(key, _)| key == name);
    let suffix = match table.get(name) {
        Some(Item::Value(old)) => old.decor().suffix().cloned(),
        _ => None,
    };
    table.remove(name);
    if inline
        && was_last
        && let Some(suffix) = suffix
        && let Some(key) = table.iter().last().map(|(key, _)| key.to_owned())
        && let Some(Item::Value(new_last)) = table.get_mut(&key)
    {
        new_last.decor_mut().set_suffix(suffix);
    }
}

fn new_section(package: &PkgRef, shape: Shape) -> Item {
    match shape {
        Shape::Packages => {
            let mut table = Table::new();
            put_settings(&mut table, &package.settings);
            let mut names = Array::new();
            names.push(package.name.as_str());
            table.insert(PACKAGES, value(names));
            Item::Table(table)
        }
        Shape::Tools => {
            let mut table = Table::new();
            let mut tools = InlineTable::new();
            tools.insert(&package.name, tool_value(package));
            table.insert(TOOLS, value(tools));
            Item::Table(table)
        }
        Shape::Tables => {
            let mut entries = ArrayOfTables::new();
            entries.push(new_entry(package));
            Item::ArrayOfTables(entries)
        }
    }
}

fn put_settings(table: &mut dyn TableLike, settings: &Map<String, Json>) {
    for (key, json) in settings {
        if let Some(wanted) = json_to_value(json) {
            set_value(table, key, wanted);
        }
    }
}

fn add_name(section: &mut Item, name: &str) {
    let Some(names) = section
        .as_table_like_mut()
        .and_then(|table| table.get_mut(PACKAGES))
        .and_then(Item::as_array_mut)
    else {
        return;
    };
    if names.iter().any(|known| known.as_str() == Some(name)) {
        return;
    }
    let mut added = Value::from(name);
    if let Some(last) = names.iter().last() {
        let indent = last
            .decor()
            .prefix()
            .and_then(|prefix| prefix.as_str())
            .and_then(|prefix| prefix.rfind('\n').map(|at| &prefix[at..]))
            .unwrap_or(" ");
        added.decor_mut().set_prefix(indent);
    }
    names.push_formatted(added);
}

fn remove_name(section: &mut Item, name: &str) {
    let Some(names) = section
        .as_table_like_mut()
        .and_then(|table| table.get_mut(PACKAGES))
        .and_then(Item::as_array_mut)
    else {
        return;
    };
    let Some(index) = names.iter().position(|known| known.as_str() == Some(name)) else {
        return;
    };
    names.remove(index);
    if index == 0
        && let Some(first) = names.get_mut(0)
        && first.decor().prefix().and_then(|prefix| prefix.as_str()) == Some(" ")
    {
        first.decor_mut().set_prefix("");
    }
}

fn tool_value(package: &PkgRef) -> Value {
    if package.settings.is_empty() {
        return Value::from(package.version.as_deref().unwrap_or(ANY_VERSION));
    }
    let mut table = inline_table(&package.settings);
    if let Some(version) = &package.version {
        table.insert(VERSION, Value::from(version.as_str()));
    }
    Value::InlineTable(table)
}

fn add_tool(section: &mut Item, package: &PkgRef) {
    let Some(tools) = section
        .as_table_like_mut()
        .and_then(|table| table.get_mut(TOOLS))
        .and_then(Item::as_table_like_mut)
    else {
        return;
    };
    let name = package.name.as_str();
    match tools.get_mut(name) {
        None => {
            tools.insert(name, Item::Value(tool_value(package)));
        }
        Some(entry) => {
            if let Some(table) = entry.as_table_like_mut() {
                merge(table, package, VERSION);
            } else if package.settings.is_empty() {
                if let Some(version) = &package.version {
                    set_value(tools, name, Value::from(version.as_str()));
                }
            } else {
                let mut combined = package.clone();
                combined.version = package
                    .version
                    .clone()
                    .or_else(|| entry.as_str().map(str::to_owned));
                set_value(tools, name, tool_value(&combined));
            }
        }
    }
}

fn new_entry(package: &PkgRef) -> Table {
    let mut table = Table::new();
    table.insert(NAME, value(package.name.as_str()));
    if let Some(image) = &package.version {
        table.insert(IMAGE, value(image.as_str()));
    }
    put_settings(&mut table, &package.settings);
    table
}

fn add_entry(section: &mut Item, package: &PkgRef) {
    let Some(entries) = section.as_array_of_tables_mut() else {
        return;
    };
    let position = entries
        .iter()
        .position(|table| table.get(NAME).and_then(Item::as_str) == Some(&package.name));
    match position.and_then(|index| entries.get_mut(index)) {
        Some(table) => merge(table, package, IMAGE),
        None => entries.push(new_entry(package)),
    }
}

fn merge(table: &mut dyn TableLike, package: &PkgRef, version_key: &str) {
    if let Some(version) = &package.version {
        set_value(table, version_key, Value::from(version.as_str()));
    }
    put_settings(table, &package.settings);
}
