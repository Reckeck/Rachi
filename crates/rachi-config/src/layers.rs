//! Tables of one configuration file: the defaults, the user's layer, both.

use std::fs;
use std::io;
use std::path::Path;

use serde_json::Value as Json;
use toml::{Table, Value};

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

/// Removes what is at `path` and every table the removal leaves empty.
pub fn remove_at(table: &mut Table, path: &[&str]) {
    let Some((first, rest)) = path.split_first() else {
        table.clear();
        return;
    };
    if rest.is_empty() {
        table.remove(*first);
        return;
    }
    if let Some(Value::Table(below)) = table.get_mut(*first) {
        remove_at(below, rest);
        if below.is_empty() {
            table.remove(*first);
        }
    }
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

/// Writes the table so that a reader sees the old file or the new one; an
/// empty table removes the file.
pub fn write(file: &Path, table: &Table) -> io::Result<()> {
    if table.is_empty() {
        return match fs::remove_file(file) {
            Err(cause) if cause.kind() != io::ErrorKind::NotFound => Err(cause),
            _ => Ok(()),
        };
    }
    let text = toml::to_string(table).map_err(io::Error::other)?;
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
