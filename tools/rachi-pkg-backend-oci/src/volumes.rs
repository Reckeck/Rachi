//! The volumes an image declares (`VOLUME` in its build), as named volumes.
//!
//! Quadlet's service ends with `podman rm -v`, which deletes the anonymous
//! volumes of a container at every stop. A volume with a name survives, so
//! every declared path gets a name and a `Volume=<name>:<path>` line.

use std::collections::BTreeMap;

use serde_json::Value;

const PATH_LIMIT: usize = 255;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volume {
    pub name: String,
    pub path: String,
}

/// The name of the volume of `path` in the container `container`: stable,
/// valid for podman, and one for one pair. The length of the container name
/// comes first and every character of the path that is not a letter or a
/// digit is written as `_` and its two hex digits, so no two pairs give the
/// same name (`a` with `/b-c` and `a-b` with `/c` differ).
pub fn volume_name(container: &str, path: &str) -> String {
    let mut name = format!("{}-{container}-", container.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() {
            name.push(char::from(byte));
        } else {
            name.push_str(&format!("_{byte:02x}"));
        }
    }
    name
}

fn safe(path: &str) -> bool {
    let allowed = |symbol: char| symbol.is_ascii_alphanumeric() || "/._+-".contains(symbol);
    path.starts_with('/')
        && path.len() > 1
        && path.len() <= PATH_LIMIT
        && path.chars().all(allowed)
        && path.split('/').all(|part| part != "..")
}

/// The volumes from the JSON of `{{json .Config.Volumes}}`: `null` and `{}`
/// are none, an object has the paths as its keys. An unsafe path refuses the
/// whole declaration.
pub fn declared(container: &str, json: &str) -> Result<Vec<Volume>, String> {
    let value: Value = serde_json::from_str(json.trim())
        .map_err(|error| format!("the volumes of the image are not JSON: {error}"))?;
    let paths: BTreeMap<String, Value> = match value {
        Value::Null => return Ok(Vec::new()),
        Value::Object(map) => map.into_iter().collect(),
        other => {
            return Err(format!(
                "the volumes of the image are not an object: {other}"
            ));
        }
    };
    paths
        .into_keys()
        .map(|path| {
            if safe(&path) {
                Ok(Volume {
                    name: volume_name(container, &path),
                    path,
                })
            } else {
                Err(format!(
                    "the image declares the volume `{}`, which cannot be written to a quadlet file \
                     safely (an absolute path of letters, digits and . _ + - / is allowed)",
                    path.escape_default()
                ))
            }
        })
        .collect()
}
