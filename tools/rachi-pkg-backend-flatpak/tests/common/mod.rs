//! Helpers of the tests: the recordings and a scripted machine.
#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use rachi_host::{FakeHost, Output};
use rachi_pkg_backend_flatpak::FlatpakBackend;
use rachi_pkg_core::types::{BackendId, PkgRef};

/// The recording `<name>.stdout` and `<name>.stderr`; a missing file is an
/// empty stream, as the experiment stored it.
pub fn recorded(name: &str, status: i32) -> Output {
    let stream = |extension: &str| {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(format!("{name}.{extension}"));
        fs::read(path).unwrap_or_default()
    };
    Output {
        status,
        stdout: stream("stdout"),
        stderr: stream("stderr"),
    }
}

pub fn text(name: &str) -> String {
    recorded(name, 0).stdout_text()
}

pub fn typed(status: i32, stdout: &str, stderr: &str) -> Output {
    Output {
        status,
        stdout: stdout.into(),
        stderr: stderr.into(),
    }
}

pub fn package(name: &str) -> PkgRef {
    PkgRef::new(BackendId::new("flatpak").unwrap(), name)
}

pub const HELLO: &str = "org.rachi.test.Hello";

/// A machine run by an ordinary user whose commands are logged, whose
/// answers are scripted by prefix and whose `list` answers one output after
/// the other (the last one stays).
pub struct Scripted {
    pub host: FakeHost,
    log: Rc<RefCell<Vec<String>>>,
    lists: Rc<RefCell<VecDeque<Output>>>,
}

impl Scripted {
    pub fn new() -> Self {
        let host = FakeHost::new();
        host.set_effective_uid(1000);
        let log = Rc::new(RefCell::new(Vec::new()));
        let lists: Rc<RefCell<VecDeque<Output>>> = Rc::default();
        let (seen, queue) = (Rc::clone(&log), Rc::clone(&lists));
        host.handle(Box::new(move |_tree, argv, _stdin| {
            seen.borrow_mut().push(argv.join(" "));
            if argv.get(3) != Some(&"list") {
                return None;
            }
            let mut queue = queue.borrow_mut();
            if queue.len() > 1 {
                queue.pop_front()
            } else {
                queue.front().cloned()
            }
        }));
        Self { host, log, lists }
    }

    pub fn lists(self, outputs: Vec<Output>) -> Self {
        self.lists.borrow_mut().extend(outputs);
        self
    }

    pub fn reply(self, prefix: &str, output: Output) -> Self {
        self.host.reply(prefix, output);
        self
    }

    pub fn backend(&self) -> FlatpakBackend<FakeHost> {
        FlatpakBackend::new(self.host.clone()).expect("an ordinary user may run it")
    }

    pub fn log(&self) -> Vec<String> {
        self.log.borrow().clone()
    }
}

/// The `list` output of what `list-all` records, only the application.
pub fn only_hello() -> Output {
    typed(
        0,
        "org.rachi.test.Hello\t1\trachi-test\tx86_64\torg.rachi.test.Hello/x86_64/1\t32e6d5df12ea\torg.rachi.test.Platform/x86_64/1\tcurrent\n",
        "",
    )
}

pub fn nothing() -> Output {
    typed(0, "", "")
}

pub fn both() -> Output {
    recorded("list-all", 0)
}

pub fn remote_setting(name: &str) -> PkgRef {
    package(name).with_setting("remote", "rachi-test")
}
