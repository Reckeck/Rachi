//! The quadlet file: what is written and what is read back.
//!
//! A file is this backend's own when its first line is [`MARK`]; the line is
//! what separates it from a file a person wrote under the same name.

use crate::validate::Spec;
use crate::volumes::Volume;

pub const MARK: &str = "# Written by rachi-pkg-backend-oci. Do not edit: a change is overwritten.";
/// Second line of a file whose image this backend pulled: it can be pulled
/// again, so removing the service may remove the image.
pub const PULLED: &str = "# The image was pulled by this backend.";
pub const EXTENSION: &str = "container";

/// The file of a service for `spec`. `Pull=never`: the image is fetched by
/// the installation, never by the start of the service. Every volume the
/// image declares is a named one.
pub fn render(spec: &Spec, volumes: &[Volume], pulled: bool) -> String {
    let mut text = format!("{MARK}\n");
    if pulled {
        text.push_str(&format!("{PULLED}\n"));
    }
    text.push_str(&format!(
        "[Unit]\nDescription=Container {}\n\n[Container]\nImage={}\nPull=never\n",
        spec.name, spec.image
    ));
    for volume in volumes {
        text.push_str(&format!("Volume={}:{}\n", volume.name, volume.path));
    }
    // Quadlet would put the service after the network is up, and a machine
    // without one waits a minute and a half; the image is here already.
    text.push_str("\n[Quadlet]\nDefaultDependencies=false\n\n[Install]\nWantedBy=default.target\n");
    text
}

/// What the backend reads of a quadlet file in the directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quadlet {
    pub ours: bool,
    pub pulled: bool,
    pub image: Option<String>,
    /// The left side of every `Volume=`: a named volume or a path of the host.
    pub volumes: Vec<String>,
    pub raw: Vec<u8>,
}

pub fn parse(raw: Vec<u8>) -> Quadlet {
    let text = String::from_utf8_lossy(&raw).into_owned();
    let ours = text.lines().next() == Some(MARK);
    let pulled = text.lines().any(|line| line == PULLED);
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
        pulled,
        image,
        volumes,
        raw,
    }
}
