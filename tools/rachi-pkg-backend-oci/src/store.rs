//! The directory of quadlet files, and who wrote each file in it.

use std::path::PathBuf;

use rachi_host::Host;

use crate::failure::Problem;
use crate::images;
use crate::quadlet::{self, EXTENSION, Quadlet};

const FILE_MODE: u32 = 0o644;

/// What stands under a name.
#[derive(Debug)]
pub enum Slot {
    Free,
    Ours(Quadlet),
    /// A file somebody else wrote: never overwritten, never removed.
    Foreign,
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.{EXTENSION}"))
    }

    pub fn slot(&self, host: &mut impl Host, name: &str) -> Result<Slot, Problem> {
        Ok(match host.read(&self.path(name))? {
            None => Slot::Free,
            Some(raw) => {
                let file = quadlet::parse(raw);
                if file.ours {
                    Slot::Ours(file)
                } else {
                    Slot::Foreign
                }
            }
        })
    }

    fn names(&self, host: &mut impl Host) -> Result<Vec<String>, Problem> {
        let suffix = format!(".{EXTENSION}");
        Ok(host
            .list(&self.dir)?
            .unwrap_or_default()
            .into_iter()
            .filter_map(|file| file.strip_suffix(&suffix).map(str::to_owned))
            .collect())
    }

    /// The services this backend wrote, by name.
    pub fn own(&self, host: &mut impl Host) -> Result<Vec<(String, Quadlet)>, Problem> {
        let mut own = Vec::new();
        for name in self.names(host)? {
            if let Slot::Ours(file) = self.slot(host, &name)? {
                own.push((name, file));
            }
        }
        Ok(own)
    }

    /// Whether a file of another name, written by anybody, uses the image:
    /// then the image is not removed with the service.
    pub fn shared(&self, host: &mut impl Host, image: &str, except: &str) -> Result<bool, Problem> {
        let wanted = images::full_name(image);
        for name in self.names(host)?.into_iter().filter(|name| name != except) {
            let raw = host.read(&self.path(&name))?.unwrap_or_default();
            let uses = quadlet::parse(raw).image;
            if uses.is_some_and(|other| images::full_name(&other) == wanted) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn write(&self, host: &mut impl Host, name: &str, content: &[u8]) -> Result<(), Problem> {
        Ok(host.write_atomic(&self.path(name), content, FILE_MODE)?)
    }

    pub fn delete(&self, host: &mut impl Host, name: &str) -> Result<(), Problem> {
        Ok(host.remove(&self.path(name))?)
    }
}
