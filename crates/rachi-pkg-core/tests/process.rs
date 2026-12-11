//! The two sides of the backend protocol joined by pipes: the contract holds
//! through them, and a backend that misbehaves never takes the daemon along.

use std::io::{self, BufRead, BufReader, Cursor, PipeReader, PipeWriter, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rachi_caps::{CapSet, pkg};
use rachi_pkg_core::backend::{Job, PkgBackend};
use rachi_pkg_core::contract::{self, Fixture};
use rachi_pkg_core::mem::MemBackend;
use rachi_pkg_core::process::{Patience, ProcessBackend, Started, Starter};
use rachi_pkg_core::protocol::{Call, Method, schemas};
use rachi_pkg_core::serve::serve;
use rachi_pkg_core::types::{BackendId, PkgRef, TxCtx};
use serde_json::{Value, json};

const SHORT: Patience = Patience {
    handshake: Duration::from_millis(300),
    reading: Duration::from_millis(300),
    silence: Duration::from_millis(300),
    cancel: Duration::from_millis(300),
};

const HELLO: &str = r#"{"protocol":1,"backend":"mem","caps":["pkg.search"]}"#;

fn id() -> BackendId {
    BackendId::new("mem").unwrap()
}

fn package(name: &str) -> PkgRef {
    PkgRef::new(id(), name)
}

fn mem(caps: CapSet) -> MemBackend {
    let backend = MemBackend::new(id()).with_caps(caps);
    for name in ["editor", "viewer"] {
        backend.offer(name, "1.0");
    }
    backend
}

/// A "process" that is a thread running `body` over two pipes. `starts`
/// counts how often it was started.
fn started_by(
    starts: &Arc<AtomicUsize>,
    body: impl Fn(PipeReader, PipeWriter) + Send + Sync + 'static,
) -> Starter {
    let starts = Arc::clone(starts);
    let body = Arc::new(body);
    Box::new(move || {
        starts.fetch_add(1, Ordering::SeqCst);
        let (calls, input) = io::pipe()?;
        let (output, answers) = io::pipe()?;
        let body = Arc::clone(&body);
        thread::spawn(move || body(calls, answers));
        Ok(Started {
            input: Box::new(input),
            output: Box::new(output),
            end: Box::new(|| {}),
        })
    })
}

fn over(backend: &MemBackend, patience: Patience) -> ProcessBackend {
    let backend = backend.clone();
    let starter = started_by(&Arc::default(), move |calls, answers| {
        let _ = serve(&mut backend.clone(), BufReader::new(calls), answers);
    });
    ProcessBackend::start(id(), starter, patience).unwrap()
}

struct ThroughPipes(MemBackend);

impl Fixture for ThroughPipes {
    fn backend(&self) -> Box<dyn PkgBackend> {
        Box::new(over(&self.0, Patience::default()))
    }

    fn offered(&self) -> [PkgRef; 2] {
        ["editor", "viewer"].map(package)
    }

    fn unknown(&self) -> PkgRef {
        package("nothing")
    }

    fn release(&self, package: &PkgRef) -> bool {
        self.0.offer(&package.name, "2.0");
        true
    }
}

#[test]
fn the_contract_holds_through_the_protocol() {
    for caps in [CapSet::new(), CapSet::of(&pkg::ALL)] {
        for (name, case) in contract::CASES {
            println!("{name} with {caps:?}");
            case(&ThroughPipes(mem(caps.clone())));
        }
    }
}

#[test]
fn the_schemas_of_the_protocol_are_stable() {
    insta::assert_json_snapshot!(schemas());
}

#[test]
fn a_call_looks_like_the_one_in_the_plan() {
    let call = Call {
        id: 1,
        method: Method::Install {
            packages: vec![package("editor")],
            context: TxCtx::inside("7f"),
        },
    };
    let written = serde_json::to_value(&call).unwrap();
    assert_eq!(
        written,
        json!({
            "id": 1,
            "method": "install",
            "params": {
                "packages": [{"backend": "mem", "name": "editor"}],
                "dry_run": false,
                "tx": "7f",
            },
        })
    );
    assert_eq!(serde_json::from_value::<Call>(written).unwrap(), call);
    let from_later: Call = serde_json::from_value(json!({
        "id": 2, "method": "list_installed", "params": {"since": "later"}, "trace": true,
    }))
    .unwrap();
    assert_eq!(from_later.method, Method::ListInstalled {});
}

/// Lines a backend process prints for the lines it is given.
fn answers_to(backend: &mut MemBackend, calls: &str) -> Vec<Value> {
    let mut output = Vec::new();
    let _ = serve(backend, Cursor::new(calls.to_owned()), &mut output);
    output
        .lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .collect()
}

#[test]
fn a_backend_speaks_first_and_ends_on_garbage_without_a_panic() {
    let mut backend = mem(CapSet::of(&[pkg::SEARCH]));
    assert_eq!(
        answers_to(&mut backend, ""),
        [serde_json::from_str::<Value>(HELLO).unwrap()]
    );
    for garbage in [
        "not json\n",
        "{\"id\":1}\n",
        "{\"id\":1,\"method\":\"explode\",\"params\":{}}\n",
    ] {
        let answers = answers_to(&mut backend, garbage);
        assert_eq!(answers.len(), 1, "{garbage}");
        let error = serve(&mut backend, Cursor::new(garbage), Vec::new()).unwrap_err();
        assert_eq!(error.protocol().unwrap().id(), "ipc.invalid_message");
    }
    let answers = answers_to(
        &mut backend,
        "{\"id\":5,\"method\":\"list_installed\",\"params\":{}}\n",
    );
    assert_eq!(answers[1], json!({"id": 5, "result": []}));
}

#[test]
fn an_error_of_the_backend_arrives_whole() {
    let mut backend = over(&mem(CapSet::new()), Patience::default());
    let error = backend.info(&package("nothing")).unwrap_err();
    assert_eq!(error.id(), "pkg.not_found");
    assert_eq!(error.code().as_u8(), 2);
    assert_eq!(error.details()["package"], "nothing");
    assert!(
        backend.is_running(),
        "a refusal is no failure of the process"
    );
}

/// A process that says `hello` and answers the first call with `line`.
fn answering(hello: &'static str, line: &'static str) -> Starter {
    started_by(&Arc::default(), move |calls, mut answers| {
        let _ = writeln!(answers, "{hello}");
        let mut call = String::new();
        let _ = BufReader::new(calls).read_line(&mut call);
        let _ = write!(answers, "{line}");
    })
}

#[test]
fn a_backend_that_is_not_what_was_expected_is_not_used() {
    for (hello, expected) in [
        (r#"{"protocol":2,"backend":"mem","caps":[]}"#, "version 2"),
        (r#"{"protocol":1,"backend":"other","caps":[]}"#, "`other`"),
        (
            r#"{"protocol":1,"backend":"mem","caps":["pkg.fly"]}"#,
            "`pkg.fly`",
        ),
        ("hello", "broke the protocol"),
    ] {
        let error = ProcessBackend::start(id(), answering(hello, ""), SHORT)
            .err()
            .expect("it is refused");
        assert_eq!(error.id(), "pkg.backend_failed");
        let reason = error.details()["reason"].as_str().unwrap();
        assert!(reason.contains(expected), "{reason}");
    }
    let silent = started_by(&Arc::default(), |_calls, _answers| {
        thread::sleep(Duration::from_secs(1));
    });
    let error = ProcessBackend::start(id(), silent, SHORT).err().unwrap();
    assert_eq!(error.id(), "pkg.backend_failed");
    let absent: Starter = Box::new(|| Err(io::Error::from(io::ErrorKind::NotFound)));
    assert!(ProcessBackend::start(id(), absent, SHORT).is_err());
}

#[test]
fn garbage_and_an_answer_of_another_shape_fail_the_call() {
    for line in [
        "not json\n",
        "{\"id\":1,\"result\":7}\n",
        "{\"id\":1,\"res",
        "",
    ] {
        let mut backend = ProcessBackend::start(id(), answering(HELLO, line), SHORT).unwrap();
        let error = backend.list_installed().unwrap_err();
        assert_eq!(error.id(), "pkg.backend_failed", "{line}");
        assert!(!backend.is_running());
    }
}

#[test]
fn an_error_nobody_declared_here_is_a_failed_backend_with_its_words() {
    let line = "{\"id\":1,\"error\":{\"code\":1,\"id\":\"pkg.later\",\"message\":\"new\",\"details\":{\"colour\":\"red\"}}}\n";
    let mut backend = ProcessBackend::start(id(), answering(HELLO, line), SHORT).unwrap();
    let error = backend.list_installed().unwrap_err();
    assert_eq!(error.id(), "pkg.backend_failed");
    assert!(
        error.details()["reason"]
            .as_str()
            .unwrap()
            .contains("pkg.later")
    );

    let line = "{\"id\":1,\"error\":{\"code\":2,\"id\":\"pkg.not_found\",\"message\":\"no\",\"details\":{\"backend\":\"mem\",\"package\":\"a\",\"colour\":\"red\"}}}\n";
    let mut backend = ProcessBackend::start(id(), answering(HELLO, line), SHORT).unwrap();
    let error = backend.list_installed().unwrap_err();
    assert_eq!(error.id(), "pkg.not_found");
    assert!(
        !error.details().contains_key("colour"),
        "a field nobody declared is dropped"
    );
}

#[test]
fn messages_nobody_asked_for_are_passed_over() {
    let line = "{\"id\":9,\"result\":[7]}\n{\"id\":1,\"event\":\"weather\",\"data\":{}}\n{\"id\":1,\"result\":[]}\n";
    let mut backend = ProcessBackend::start(id(), answering(HELLO, line), SHORT).unwrap();
    assert_eq!(backend.list_installed().unwrap(), []);
}

#[test]
fn a_process_that_died_is_started_again_by_the_next_call() {
    let source = mem(CapSet::new());
    let starts = Arc::new(AtomicUsize::new(0));
    let served = source.clone();
    let count = Arc::clone(&starts);
    let starter = started_by(&starts, move |calls, mut answers| {
        if count.load(Ordering::SeqCst) == 1 {
            // Dies in the middle of the first call, with half of it done.
            let _ = writeln!(answers, "{}", HELLO.replace("\"pkg.search\"", ""));
            let mut call = String::new();
            let _ = BufReader::new(calls).read_line(&mut call);
            served.put("editor", "1.0");
        } else {
            let _ = serve(&mut served.clone(), BufReader::new(calls), answers);
        }
    });
    let mut backend = ProcessBackend::start(id(), starter, Patience::default()).unwrap();
    let packages = [package("editor"), package("viewer")];
    let error = backend
        .install(&packages, &mut Job::new(TxCtx::outside()))
        .unwrap_err();
    assert_eq!(error.id(), "pkg.backend_failed");
    assert_eq!(starts.load(Ordering::SeqCst), 1);

    let there: Vec<String> = backend
        .list_installed()
        .unwrap()
        .into_iter()
        .map(|info| info.name)
        .collect();
    assert_eq!(starts.load(Ordering::SeqCst), 2);
    assert_eq!(there, ["editor"], "what it did before it died is seen");
    backend
        .install(&packages, &mut Job::new(TxCtx::outside()))
        .unwrap();
    assert_eq!(source.installed().len(), 2);
}

#[test]
fn a_process_that_hangs_is_ended() {
    let ended = Arc::new(Mutex::new(0));
    let count = Arc::clone(&ended);
    let mut hang = started_by(&Arc::default(), |calls, mut answers| {
        let _ = writeln!(answers, "{HELLO}");
        // Reads for ever and never answers.
        for _ in BufReader::new(calls).lines() {}
    });
    let starter: Starter = Box::new(move || {
        let mut started = hang()?;
        let count = Arc::clone(&count);
        started.end = Box::new(move || *count.lock().unwrap() += 1);
        Ok(started)
    });
    let mut backend = ProcessBackend::start(id(), starter, SHORT).unwrap();
    let began = Instant::now();
    let error = backend.list_installed().unwrap_err();
    assert_eq!(error.id(), "pkg.backend_failed");
    let error = backend.update(&mut Job::new(TxCtx::outside())).unwrap_err();
    assert_eq!(error.id(), "pkg.backend_failed");
    assert!(began.elapsed() < Duration::from_secs(5));
    assert_eq!(*ended.lock().unwrap(), 2, "each of the two was ended once");
}

#[test]
fn progress_keeps_a_long_call_alive_and_a_cancel_ends_it() {
    let source = mem(CapSet::new());
    for number in 0..12 {
        source.offer(&format!("package-{number:02}"), "1.0");
    }
    source.slow_down(Duration::from_millis(60));
    let packages: Vec<PkgRef> = (0..12)
        .map(|number| package(&format!("package-{number:02}")))
        .collect();
    let mut backend = over(&source, SHORT);
    backend
        .install(&packages, &mut Job::new(TxCtx::outside()))
        .expect("12 times 60 ms is longer than the silence allowed, but it is not silent");

    let cancelled = AtomicBool::new(false);
    let error = backend
        .remove(
            &packages,
            &mut Job::new(TxCtx::outside())
                .with_progress(&mut |_| cancelled.store(true, Ordering::SeqCst))
                .with_cancel(&cancelled),
        )
        .unwrap_err();
    assert_eq!(
        error.id(),
        "pkg.failed",
        "the backend stopped by itself: {error}"
    );
    let left = source.installed().len();
    assert!((1..12).contains(&left), "{left} packages are left");
    assert!(backend.is_running());
}
