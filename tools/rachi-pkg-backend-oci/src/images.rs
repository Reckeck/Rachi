//! Image references and the list `podman image ls --format json`.

use serde::Deserialize;

/// The reference with the tag it means: `postgres` is `postgres:latest`.
pub fn with_tag(image: &str) -> String {
    let last = image.rsplit('/').next().unwrap_or(image);
    if image.contains('@') || last.contains(':') {
        image.to_owned()
    } else {
        format!("{image}:latest")
    }
}

/// The full name `podman` stores an image under: the registry and the path
/// are there, `docker.io/library/` where nothing was said.
pub fn full_name(image: &str) -> String {
    let tagged = with_tag(image);
    match tagged.split_once('/') {
        None => format!("docker.io/library/{tagged}"),
        Some(("docker.io", rest)) if !rest.contains('/') => format!("docker.io/library/{rest}"),
        Some((first, _)) if first.contains(['.', ':']) || first == "localhost" => tagged,
        Some(_) => format!("docker.io/{tagged}"),
    }
}

#[derive(Deserialize)]
struct Listed {
    #[serde(rename = "Id")]
    id: String,
    #[serde(rename = "Names", default)]
    names: Option<Vec<String>>,
}

/// The id of the image `image` names, from the JSON of `image ls`.
pub fn id_of(listing: &str, image: &str) -> Result<Option<String>, String> {
    let listed: Vec<Listed> =
        serde_json::from_str(listing).map_err(|error| format!("image ls is not JSON: {error}"))?;
    let wanted = full_name(image);
    Ok(listed
        .into_iter()
        .find(|entry| {
            entry
                .names
                .iter()
                .flatten()
                .any(|name| full_name(name) == wanted)
        })
        .map(|entry| entry.id))
}
