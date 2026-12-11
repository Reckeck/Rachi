//! A watched command: real `sh` for `RealHost`, scripted replies for `FakeHost`.

use std::time::{Duration, Instant};

use rachi_host::{FakeHost, Host, Output, RealHost, Watch};

struct Recorder {
    lines: Vec<(Duration, String)>,
    started: Instant,
    cancel_on: Option<&'static str>,
    cancel: bool,
}

impl Recorder {
    fn new(cancel_on: Option<&'static str>) -> Self {
        Self {
            lines: Vec::new(),
            started: Instant::now(),
            cancel_on,
            cancel: false,
        }
    }

    fn texts(&self) -> Vec<&str> {
        self.lines.iter().map(|(_, text)| text.as_str()).collect()
    }
}

impl Watch for Recorder {
    fn line(&mut self, line: &str) {
        self.lines.push((self.started.elapsed(), line.to_owned()));
        if self.cancel_on == Some(line) {
            self.cancel = true;
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel
    }
}

#[test]
fn lines_arrive_before_the_command_ends() {
    let mut watch = Recorder::new(None);
    let output = RealHost
        .follow(&["sh", "-c", "echo one; sleep 1; echo two"], &mut watch)
        .unwrap();
    assert_eq!(watch.texts(), ["one", "two"]);
    assert!(watch.lines[0].0 < Duration::from_millis(700));
    assert_eq!(output, Output::ok("one\ntwo\n"));
}

#[test]
fn a_carriage_return_ends_a_line_and_the_tail_counts() {
    let mut watch = Recorder::new(None);
    let script = r"printf 'a\rb\r\nc'; printf 'bad \377 byte\n' >&2; exit 4";
    let output = RealHost.follow(&["sh", "-c", script], &mut watch).unwrap();
    let mut texts = watch.texts();
    texts.sort_unstable();
    assert_eq!(texts, ["a", "b", "bad \u{fffd} byte", "c"]);
    assert_eq!(output.status, 4);
    assert_eq!(output.stdout, b"a\rb\r\nc");
}

#[test]
fn the_command_reads_nothing_and_runs_in_the_c_locale() {
    let mut watch = Recorder::new(None);
    RealHost
        .follow(&["sh", "-c", "cat; echo \"$LC_ALL\""], &mut watch)
        .unwrap();
    assert_eq!(watch.texts(), ["C"]);
}

#[test]
fn a_cancel_gets_sigint_and_the_status_after_a_trap_is_kept() {
    let mut watch = Recorder::new(Some("ready"));
    let script = r#"trap 'echo stopping; exit 9' INT; echo ready; while :; do sleep 0.05; done"#;
    let output = RealHost.follow(&["sh", "-c", script], &mut watch).unwrap();
    assert_eq!(watch.texts(), ["ready", "stopping"]);
    assert_eq!(output.status, 9);
}

#[test]
fn a_cancel_reaches_a_child_of_the_child() {
    let mut watch = Recorder::new(Some("ready"));
    let inner =
        r#"trap "echo inner-stopping; exit 7" INT; echo ready; while :; do sleep 0.05; done"#;
    let script = format!("trap ':' INT; sh -c '{inner}'; echo outer-saw:$?; exit 7");
    let output = RealHost.follow(&["sh", "-c", &script], &mut watch).unwrap();
    assert_eq!(watch.texts(), ["ready", "inner-stopping", "outer-saw:7"]);
    assert_eq!(output.status, 7);
}

#[test]
fn a_command_that_ignores_the_cancel_is_waited_for_not_killed() {
    let mut watch = Recorder::new(Some("ready"));
    let script = "trap '' INT; echo ready; sleep 1; echo finished";
    let output = RealHost.follow(&["sh", "-c", script], &mut watch).unwrap();
    assert_eq!(watch.texts(), ["ready", "finished"]);
    assert_eq!(output.status, 0);
}

#[test]
fn a_background_grandchild_does_not_hang_the_call() {
    let mut watch = Recorder::new(None);
    let started = Instant::now();
    let output = RealHost
        .follow(&["sh", "-c", "echo done; sleep 5 & exit 0"], &mut watch)
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(watch.texts(), ["done"]);
    assert_eq!(output.status, 0);
}

#[test]
fn a_program_that_is_not_there_is_an_error() {
    let mut watch = Recorder::new(None);
    let missing = ["rachi-host-test-no-such-program"];
    assert!(RealHost.follow(&missing, &mut watch).is_err());
    assert!(RealHost.follow(&[], &mut watch).is_err());
}

#[test]
fn the_fake_gives_stdout_then_stderr_and_records_a_cancel() {
    let mut host = FakeHost::new();
    host.reply(
        "tool go",
        Output {
            status: 1,
            stdout: b"first\nsecond\n".to_vec(),
            stderr: b"third".to_vec(),
        },
    );
    let mut calm = Recorder::new(None);
    let output = host.follow(&["tool", "go"], &mut calm).unwrap();
    assert_eq!(calm.texts(), ["first", "second", "third"]);
    assert_eq!(output.status, 1);
    assert_eq!(host.transcript(), ["run: tool go"]);

    let mut stopped = Recorder::new(Some("second"));
    host.follow(&["tool", "go"], &mut stopped).unwrap();
    assert_eq!(
        host.transcript(),
        ["run: tool go", "run: tool go", "interrupt: tool go"]
    );
}

#[test]
fn a_borrowed_host_follows_too() {
    let mut host = FakeHost::new();
    host.reply("tool", Output::ok("x\n"));
    let lender = &mut host;
    let mut watch = Recorder::new(None);
    lender.follow(&["tool"], &mut watch).unwrap();
    assert_eq!(watch.texts(), ["x"]);
}
