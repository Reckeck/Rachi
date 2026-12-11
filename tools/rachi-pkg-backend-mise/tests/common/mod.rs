//! Helpers of the tests: the recordings and a scripted machine.
#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use rachi_host::{FakeHost, Output};
use rachi_pkg_backend_mise::MiseBackend;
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
    PkgRef::new(BackendId::new("mise").unwrap(), name)
}

pub const HELLO: &str = "http:hello";
pub const HELLO_URL: &str = "file:///w/mise/hello-1.0.0.tar.gz";

/// `http:hello` at 1.0.0 from the recorded address.
pub fn hello() -> PkgRef {
    package(HELLO).at("1.0.0").with_setting("url", HELLO_URL)
}

pub const LS_GLOBAL: &str = "env LC_ALL=C MISE_YES=1 mise ls --global";
pub const LS_INSTALLED: &str = "env LC_ALL=C MISE_YES=1 mise ls --installed";
pub const LS_ALL: &str = "env LC_ALL=C MISE_YES=1 mise ls --json";
pub const USE: &str = "env LC_ALL=C MISE_YES=1 mise use --global";
pub const UNINSTALL: &str = "env LC_ALL=C MISE_YES=1 mise uninstall";
pub const OUTDATED: &str = "env LC_ALL=C MISE_YES=1 mise outdated";
pub const UPGRADE: &str = "env LC_ALL=C MISE_YES=1 mise upgrade";

pub fn empty() -> Output {
    recorded("ls-json-empty", 0)
}

pub fn configured() -> Output {
    recorded("ls-json-after-file-url", 0)
}

pub fn on_disk() -> Output {
    recorded("ls-installed-json", 0)
}

type Sequences = Vec<(String, VecDeque<Output>)>;

/// A machine run by an ordinary user whose commands are logged and whose
/// answers are scripted by prefix; a sequence of answers is given one after
/// the other and its last one stays.
pub struct Scripted {
    pub host: FakeHost,
    log: Rc<RefCell<Vec<String>>>,
    sequences: Rc<RefCell<Sequences>>,
}

impl Scripted {
    pub fn new() -> Self {
        let host = FakeHost::new();
        host.set_effective_uid(1000);
        let log = Rc::new(RefCell::new(Vec::new()));
        let sequences: Rc<RefCell<Sequences>> = Rc::default();
        let (seen, scripted) = (Rc::clone(&log), Rc::clone(&sequences));
        host.handle(Box::new(move |_tree, argv, _stdin| {
            let line = argv.join(" ");
            seen.borrow_mut().push(line.clone());
            let mut scripted = scripted.borrow_mut();
            let (_, queue) = scripted
                .iter_mut()
                .rev()
                .find(|(prefix, _)| line.starts_with(prefix.as_str()))?;
            if queue.len() > 1 {
                queue.pop_front()
            } else {
                queue.front().cloned()
            }
        }));
        Self {
            host,
            log,
            sequences,
        }
    }

    /// The answers to every command that starts with `prefix`, in turn.
    pub fn then(self, prefix: &str, outputs: Vec<Output>) -> Self {
        self.sequences
            .borrow_mut()
            .push((prefix.to_owned(), outputs.into()));
        self
    }

    pub fn reply(self, prefix: &str, output: Output) -> Self {
        self.then(prefix, vec![output])
    }

    pub fn backend(&self) -> MiseBackend<FakeHost> {
        MiseBackend::new(self.host.clone()).expect("an ordinary user may run it")
    }

    pub fn log(&self) -> Vec<String> {
        self.log.borrow().clone()
    }

    pub fn ran(&self, prefix: &str) -> bool {
        self.log().iter().any(|line| line.starts_with(prefix))
    }
}
