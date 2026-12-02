//! Finding the virtio-serial port the harness talks through.

use std::fs;
use std::path::{Path, PathBuf};

use rachi_vmtest::protocol::PORT_NAME;

/// Looks through `<sys_root>/class/virtio-ports/*/name` for the port called
/// [`PORT_NAME`] and returns its device node under `dev_root`.
pub fn discover(sys_root: &Path, dev_root: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(sys_root.join("class/virtio-ports")).ok()?;
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| {
            fs::read_to_string(entry.path().join("name")).is_ok_and(|name| name.trim() == PORT_NAME)
        })
        .map(|entry| dev_root.join(entry.file_name()))
        .collect();
    found.sort();
    found.into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add_port(sys_root: &Path, entry: &str, name: &str) {
        let dir = sys_root.join("class/virtio-ports").join(entry);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("name"), name).unwrap();
    }

    #[test]
    fn finds_the_named_port() {
        let sys = tempfile::tempdir().unwrap();
        add_port(sys.path(), "vport0p1", PORT_NAME);
        assert_eq!(
            discover(sys.path(), Path::new("/dev")),
            Some(PathBuf::from("/dev/vport0p1"))
        );
    }

    #[test]
    fn trailing_newline_is_ignored() {
        let sys = tempfile::tempdir().unwrap();
        add_port(sys.path(), "vport1p2", &format!("{PORT_NAME}\n"));
        assert!(discover(sys.path(), Path::new("/dev")).is_some());
    }

    #[test]
    fn missing_port_is_none() {
        let sys = tempfile::tempdir().unwrap();
        assert_eq!(discover(sys.path(), Path::new("/dev")), None);
        add_port(sys.path(), "vport0p1", "something.else");
        assert_eq!(discover(sys.path(), Path::new("/dev")), None);
    }

    #[test]
    fn picks_the_right_one_among_several() {
        let sys = tempfile::tempdir().unwrap();
        add_port(sys.path(), "vport0p1", "other");
        add_port(sys.path(), "vport0p2", PORT_NAME);
        add_port(sys.path(), "vport0p3", "another");
        assert_eq!(
            discover(sys.path(), Path::new("/dev")),
            Some(PathBuf::from("/dev/vport0p2"))
        );
    }
}
