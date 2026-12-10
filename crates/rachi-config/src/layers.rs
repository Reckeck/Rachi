//! Tables of one configuration file: the defaults, the user's layer, both.

use std::fs;
use std::io;
use std::path::Path;

use serde_json::Value as Json;
use toml::{Table, Value};
use toml_edit::{
    DocumentMut, Item, Table as EditedTable, TableLike, TomlError, Value as EditedValue,
};

pub fn lookup<'table>(table: &'table Table, path: &[&str]) -> Option<&'table Value> {
    let (first, rest) = path.split_first()?;
    let value = table.get(*first)?;
    if rest.is_empty() {
        Some(value)
    } else {
        lookup(value.as_table()?, rest)
    }
}

/// `over` on top of `under`: tables merge key by key, anything else replaces.
pub fn merged(under: &Table, over: &Table) -> Table {
    let mut result = under.clone();
    for (key, value) in over {
        let combined = match (result.get(key), value) {
            (Some(Value::Table(lower)), Value::Table(upper)) => Value::Table(merged(lower, upper)),
            _ => value.clone(),
        };
        result.insert(key.clone(), combined);
    }
    result
}

pub fn set_at(table: &mut Table, path: &[&str], value: Value) {
    let Some((first, rest)) = path.split_first() else {
        return;
    };
    if rest.is_empty() {
        table.insert((*first).to_owned(), value);
        return;
    }
    let below = table
        .entry((*first).to_owned())
        .or_insert_with(|| Value::Table(Table::new()));
    if !below.is_table() {
        *below = Value::Table(Table::new());
    }
    if let Value::Table(below) = below {
        set_at(below, rest, value);
    }
}

fn document(text: &str) -> Result<DocumentMut, String> {
    text.parse()
        .map_err(|cause: TomlError| one_line(&cause.to_string()))
}

/// `text` with `value` at `path`: the comments, the order and the spelling
/// of everything else stay as the user wrote them.
pub fn set_in_text(text: &str, path: &[&str], value: &Value) -> Result<String, String> {
    let Some((last, tables)) = path.split_last() else {
        return Ok(text.to_owned());
    };
    let mut document = document(text)?;
    let mut edited: EditedValue = value
        .to_string()
        .parse()
        .map_err(|cause: TomlError| one_line(&cause.to_string()))?;
    let mut table: &mut dyn TableLike = document.as_table_mut();
    for name in tables {
        let below = table
            .entry(name)
            .or_insert_with(|| Item::Table(EditedTable::new()));
        if !below.is_table_like() {
            *below = Item::Table(EditedTable::new());
        }
        table = below
            .as_table_like_mut()
            .ok_or_else(|| format!("`{name}` cannot hold keys"))?;
    }
    match table.get_mut(last) {
        Some(Item::Value(written)) => {
            *edited.decor_mut() = written.decor().clone();
            *written = edited;
        }
        _ => {
            table.insert(last, Item::Value(edited));
        }
    }
    Ok(document.to_string())
}

fn stands_under_a_comment(item: &Item) -> bool {
    let Item::Table(table) = item else {
        return false;
    };
    let prefix = table.decor().prefix().and_then(|raw| raw.as_str());
    prefix.is_some_and(|raw| raw.contains('#'))
}

fn remove_below(table: &mut dyn TableLike, path: &[&str]) {
    let Some((first, rest)) = path.split_first() else {
        return;
    };
    if rest.is_empty() {
        table.remove(first);
        return;
    }
    let Some(below) = table.get_mut(first) else {
        return;
    };
    let emptied = match below.as_table_like_mut() {
        Some(below_table) => {
            remove_below(below_table, rest);
            below_table.is_empty()
        }
        None => false,
    };
    if emptied && !stands_under_a_comment(below) {
        table.remove(first);
    }
}

/// `text` without what is at `path` and without every table the removal
/// leaves empty, unless a comment stands over the table. The rest stays as
/// the user wrote it.
pub fn remove_in_text(text: &str, path: &[&str]) -> Result<String, String> {
    let mut document = document(text)?;
    remove_below(document.as_table_mut(), path);
    Ok(document.to_string())
}

/// Every value that is not a table, with its dotted key under `prefix`.
pub fn leaves(prefix: &str, table: &Table) -> Vec<(String, Value)> {
    let mut found = Vec::new();
    for (key, value) in table {
        let dotted = format!("{prefix}.{key}");
        match value {
            Value::Table(below) => found.extend(leaves(&dotted, below)),
            other => found.push((dotted, other.clone())),
        }
    }
    found
}

/// The dotted keys of `table` that `known` has no place for.
pub fn unknown_keys(prefix: &str, table: &Table, known: &Table) -> Vec<String> {
    let mut found = Vec::new();
    for (key, value) in table {
        let dotted = format!("{prefix}.{key}");
        match (value, known.get(key)) {
            (_, None) => found.push(dotted),
            (Value::Table(below), Some(Value::Table(known_below))) => {
                found.extend(unknown_keys(&dotted, below, known_below));
            }
            _ => {}
        }
    }
    found
}

/// `table` without the keys `known` has no place for.
pub fn known_only(table: &Table, known: &Table) -> Table {
    let mut result = Table::new();
    for (key, value) in table {
        match (value, known.get(key)) {
            (_, None) => {}
            (Value::Table(below), Some(Value::Table(known_below))) => {
                result.insert(key.clone(), Value::Table(known_only(below, known_below)));
            }
            _ => {
                result.insert(key.clone(), value.clone());
            }
        }
    }
    result
}

pub fn json(value: &Value) -> Json {
    serde_json::to_value(value).unwrap_or(Json::Null)
}

/// The table of a file; an empty one when the file is not there.
pub fn read(file: &Path) -> Result<Table, String> {
    match fs::read_to_string(file) {
        Ok(text) => toml::from_str(&text).map_err(|cause| one_line(&cause.to_string())),
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(Table::new()),
        Err(cause) => Err(cause.to_string()),
    }
}

/// The text of a file; empty when the file is not there.
pub fn read_text(file: &Path) -> io::Result<String> {
    match fs::read_to_string(file) {
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        read => read,
    }
}

pub fn remove_file(file: &Path) -> io::Result<()> {
    match fs::remove_file(file) {
        Err(cause) if cause.kind() != io::ErrorKind::NotFound => Err(cause),
        _ => Ok(()),
    }
}

/// Writes the text so that a reader sees the old file or the new one; a
/// text with nothing in it removes the file.
pub fn write_text(file: &Path, text: &str) -> io::Result<()> {
    if text.trim().is_empty() {
        return remove_file(file);
    }
    if let Some(directory) = file.parent() {
        fs::create_dir_all(directory)?;
    }
    let mut temporary = file.as_os_str().to_owned();
    temporary.push(format!(".{}.tmp", std::process::id()));
    let temporary = Path::new(&temporary);
    let written = fs::write(temporary, text).and_then(|()| fs::rename(temporary, file));
    if written.is_err() {
        let _ = fs::remove_file(temporary);
    }
    written
}

pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
