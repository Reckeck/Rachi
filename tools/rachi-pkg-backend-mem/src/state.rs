//! The state file: what the source offers and what is installed, as JSON,
//! so that a new process sees what the last one did.

use std::fs;
use std::io;
use std::path::Path;

use rachi_pkg_core::mem::Snapshot;

/// `None` when there is no file yet.
pub fn load(path: &Path) -> io::Result<Option<Snapshot>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Written beside and renamed, so that a process killed in the middle of
/// writing leaves the old state, not half of the new one.
pub fn save(path: &Path, snapshot: &Snapshot) -> io::Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".new");
    fs::write(&temporary, serde_json::to_vec_pretty(snapshot)?)?;
    fs::rename(temporary, path)
}
