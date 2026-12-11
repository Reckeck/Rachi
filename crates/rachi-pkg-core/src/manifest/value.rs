//! TOML values and JSON values, both ways: the settings of a package are
//! JSON in a [`PkgRef`](crate::types::PkgRef) and TOML in a file.

use serde_json::{Map, Number, Value as Json};
use toml_edit::{Array, InlineTable, Item, TableLike, Value};

pub(super) fn value_to_json(value: &Value) -> Json {
    match value {
        Value::String(text) => Json::String(text.value().clone()),
        Value::Integer(number) => Json::from(*number.value()),
        Value::Float(number) => Number::from_f64(*number.value()).map_or(Json::Null, Json::Number),
        Value::Boolean(flag) => Json::Bool(*flag.value()),
        Value::Datetime(moment) => Json::String(moment.value().to_string()),
        Value::Array(array) => Json::Array(array.iter().map(value_to_json).collect()),
        Value::InlineTable(table) => table_to_json(table),
    }
}

pub(super) fn item_to_json(item: &Item) -> Json {
    match item {
        Item::None => Json::Null,
        Item::Value(value) => value_to_json(value),
        Item::Table(table) => table_to_json(table),
        Item::ArrayOfTables(tables) => {
            Json::Array(tables.iter().map(|table| table_to_json(table)).collect())
        }
    }
}

fn table_to_json(table: &dyn TableLike) -> Json {
    Json::Object(
        table
            .iter()
            .map(|(key, item)| (key.to_owned(), item_to_json(item)))
            .collect(),
    )
}

/// `None` for `null`, which TOML cannot hold.
pub(super) fn json_to_value(json: &Json) -> Option<Value> {
    match json {
        Json::Null => None,
        Json::Bool(flag) => Some(Value::from(*flag)),
        Json::Number(number) => number
            .as_i64()
            .map(Value::from)
            .or_else(|| number.as_f64().map(Value::from)),
        Json::String(text) => Some(Value::from(text.as_str())),
        Json::Array(items) => Some(Value::Array(
            items.iter().filter_map(json_to_value).collect::<Array>(),
        )),
        Json::Object(map) => Some(Value::InlineTable(inline_table(map))),
    }
}

pub(super) fn inline_table(map: &Map<String, Json>) -> InlineTable {
    let mut table = InlineTable::new();
    for (key, json) in map {
        if let Some(value) = json_to_value(json) {
            table.insert(key, value);
        }
    }
    table
}

/// Sets `key` to `value`; the spacing and the comment around an old value
/// stay.
pub(super) fn set_value(table: &mut dyn TableLike, key: &str, mut value: Value) {
    if let Some(Item::Value(old)) = table.get_mut(key) {
        *value.decor_mut() = old.decor().clone();
        *old = value;
    } else {
        table.insert(key, Item::Value(value));
    }
}
