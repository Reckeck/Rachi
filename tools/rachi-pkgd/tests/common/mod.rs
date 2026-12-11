//! Helpers of the tests over the recordings.

use std::fs;
use std::path::PathBuf;

use rachi_host::Output;

/// The recording `<name>.stdout` and `<name>.stderr`; a missing file is an
/// empty stream, as the experiment stored it.
pub fn recorded(name: &str, status: i32) -> Output {
    let stream = |extension: &str| {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/pacman")
            .join(format!("{name}.{extension}"));
        fs::read(path).unwrap_or_default()
    };
    Output {
        status,
        stdout: stream("stdout"),
        stderr: stream("stderr"),
    }
}

pub fn typed(status: i32, stdout: &str, stderr: &str) -> Output {
    Output {
        status,
        stdout: stdout.into(),
        stderr: stderr.into(),
    }
}
