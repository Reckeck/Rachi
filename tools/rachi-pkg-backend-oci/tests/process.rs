//! The binary says what it is on its first line and ends when its input ends.
//! It runs no `podman` and no `systemctl`: nothing is called before a call.

use std::process::{Command, Stdio};

#[test]
fn the_first_line_is_the_handshake() {
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rachi-pkg-backend-oci"))
        .env_clear()
        .env("HOME", home.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    if text.is_empty() {
        let refusal = String::from_utf8_lossy(&output.stderr);
        assert!(
            refusal.contains("root"),
            "no handshake and no reason: {refusal}"
        );
        return;
    }
    insta::assert_snapshot!(text);
    assert!(output.status.success());
}
