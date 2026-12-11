//! The question for a password in a terminal.
//!
//! polkit asks an agent registered for the process that makes the call, here
//! the daemon. `pkttyagent` is that agent for the time of one command; with
//! `--fallback` it leaves the question to the agent of a desktop when there
//! is one.

use std::io::{IsTerminal, Read, stdin};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const READY_PATIENCE: Duration = Duration::from_secs(5);

pub struct Prompt(Child);

impl Prompt {
    /// `None` when nobody can be asked: no terminal, or no agent.
    pub fn start(daemon: u32) -> Option<Self> {
        if !stdin().is_terminal() {
            return None;
        }
        // The agent talks to the terminal itself, so its standard output is
        // free to be the descriptor it closes once it is registered.
        let mut child = Command::new("pkttyagent")
            .args(["--process", &daemon.to_string()])
            .args(["--fallback", "--notify-fd", "1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut notice = child.stdout.take()?;
        let mut prompt = Self(child);
        let (sender, ready) = mpsc::channel();
        thread::spawn(move || {
            let _ = notice.read_to_end(&mut Vec::new());
            let _ = sender.send(());
        });
        ready.recv_timeout(READY_PATIENCE).ok()?;
        // It closes the descriptor by ending, too.
        match prompt.0.try_wait() {
            Ok(None) => Some(prompt),
            _ => None,
        }
    }
}

impl Drop for Prompt {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
