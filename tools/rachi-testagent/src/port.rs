//! Finding the port the harness talks through: a virtio-serial port by its
//! name, or, on a hypervisor without one, the machine's second serial port.

use std::fs;
use std::path::{Path, PathBuf};

use rachi_vmtest::protocol::{PORT_NAME, SERIAL_PORT};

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

/// The second serial port, when the machine really has one: the kernel
/// lists four of them whatever the hardware, and gives the absent ones the
/// type 0.
pub fn discover_serial(sys_root: &Path, dev_root: &Path) -> Option<PathBuf> {
    let kind =
        fs::read_to_string(sys_root.join("class/tty").join(SERIAL_PORT).join("type")).ok()?;
    (kind.trim() != "0").then(|| dev_root.join(SERIAL_PORT))
}

/// Whether the port is a serial line, which has to be put into raw mode.
pub fn is_serial(port: &Path) -> bool {
    port.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with("ttyS"))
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

    #[test]
    fn a_second_serial_port_counts_only_when_it_is_there() {
        let sys = tempfile::tempdir().unwrap();
        let dir = sys.path().join("class/tty").join(SERIAL_PORT);
        assert_eq!(discover_serial(sys.path(), Path::new("/dev")), None);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("type"), "0\n").unwrap();
        assert_eq!(discover_serial(sys.path(), Path::new("/dev")), None);
        fs::write(dir.join("type"), "4\n").unwrap();
        assert_eq!(
            discover_serial(sys.path(), Path::new("/dev")),
            Some(PathBuf::from("/dev/ttyS1"))
        );
        assert!(is_serial(Path::new("/dev/ttyS1")));
        assert!(!is_serial(Path::new("/dev/vport0p1")));
    }
}
