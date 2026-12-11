//! The quadlet file: what is written and what is read back.
//!
//! A file is this backend's own when its first line is [`MARK`]; the line is
//! what separates it from a file a person wrote under the same name.

use crate::validate::Spec;

pub const MARK: &str = "# Written by rachi-pkg-backend-oci. Do not edit: a change is overwritten.";
pub const EXTENSION: &str = "container";

/// The file of a service for `spec`. `Pull=never`: the image is fetched by
/// the installation, never by the start of the service.
pub fn render(spec: &Spec) -> String {
    format!(
        "{MARK}\n[Unit]\nDescription=Container {name}\n\n[Container]\nImage={image}\nPull=never\n\n[Install]\nWantedBy=default.target\n",
        name = spec.name,
        image = spec.image,
    )
}

/// What the backend reads of a quadlet file in the directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quadlet {
    pub ours: bool,
    pub image: Option<String>,
    /// The left side of every `Volume=`: a named volume or a path of the host.
    pub volumes: Vec<String>,
    pub raw: Vec<u8>,
}

pub fn parse(raw: Vec<u8>) -> Quadlet {
    let text = String::from_utf8_lossy(&raw).into_owned();
    let ours = text.lines().next() == Some(MARK);
    let mut image = None;
    let mut volumes = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "Image" if image.is_none() => image = Some(value.trim().to_owned()),
            "Volume" => {
                let source = value.trim().split(':').next().unwrap_or_default();
                if !source.is_empty() {
                    volumes.push(source.to_owned());
                }
            }
            _ => {}
        }
    }
    Quadlet {
        ours,
        image,
        volumes,
        raw,
    }
}
