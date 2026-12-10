use schemars::JsonSchema;
use serde::Serialize;
use toml::{Table, Value};

/// What the install record says about the shape of the system. The host name,
/// the users, the target device and the paths of secret files are in the
/// record and are not repeated here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Install {
    /// The schema of the record itself.
    pub schema: u32,
    /// `disk`, `usb-full` or `usb-persist`.
    pub mode: String,
    pub firmware: Option<String>,
    pub source: Option<String>,
    pub scenario: Option<String>,
    pub encrypted: bool,
    /// Id of the `fs` module the root was made with.
    pub fs: Option<String>,
    pub fs_inner: Option<String>,
    /// Ids of the installed `wm` modules.
    pub wm: Vec<String>,
    pub sets: Vec<String>,
    pub locale: Option<String>,
    pub keymap: Vec<String>,
}

impl Install {
    /// Reads a record of any schema: what this version understands is kept,
    /// the rest is ignored. Only `schema` and `mode` have to be there.
    pub fn from_toml(text: &str) -> Result<Self, String> {
        let record: Table = toml::from_str(text).map_err(|cause| cause.to_string())?;
        let schema = record
            .get("schema")
            .and_then(Value::as_integer)
            .and_then(|number| u32::try_from(number).ok())
            .ok_or("the field `schema` is missing or is not a number")?;
        let mode = text_at(&record, &["mode"]).ok_or("the field `mode` is missing")?;
        Ok(Self {
            schema,
            mode,
            firmware: text_at(&record, &["firmware"]),
            source: text_at(&record, &["source"]),
            scenario: text_at(&record, &["disk", "scenario"]),
            encrypted: value_at(&record, &["disk", "encryption"]).is_some(),
            fs: text_at(&record, &["storage", "fs"]),
            fs_inner: text_at(&record, &["storage", "fs_inner"]),
            wm: texts_at(&record, &["session", "wm"]),
            sets: texts_at(&record, &["session", "sets"]),
            locale: text_at(&record, &["locale"]),
            keymap: texts_at(&record, &["keymap"]),
        })
    }
}

fn value_at<'record>(record: &'record Table, keys: &[&str]) -> Option<&'record Value> {
    let (last, tables) = keys.split_last()?;
    let mut table = record;
    for key in tables {
        table = table.get(*key)?.as_table()?;
    }
    table.get(*last)
}

fn text_at(record: &Table, keys: &[&str]) -> Option<String> {
    value_at(record, keys)?.as_str().map(str::to_owned)
}

fn texts_at(record: &Table, keys: &[&str]) -> Vec<String> {
    value_at(record, keys)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}
