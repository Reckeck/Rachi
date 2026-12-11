//! A real server and real clients over a socket in a temporary directory.

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rachi_agent::AgentError;
use rachi_ipc::client::{Client, ClientError};
use rachi_ipc::codec::{self, MAX_LINE_BYTES};
use rachi_ipc::server::{Options, Publisher, Reply, Request, Server, Service, Stopper};
use rachi_ipc::topics;
use rachi_ipc::types::{Hello, Kind, Message, PROTOCOL_VERSION};
use serde_json::{Value, json};

const SOON: Duration = Duration::from_secs(10);
const A_MOMENT: Duration = Duration::from_millis(100);

type Hook = Box<dyn Fn() + Send + Sync>;

/// Echoes requests and counts; what it does at a state read is set by a test.
#[derive(Default)]
struct Echo {
    states: Mutex<BTreeMap<String, Value>>,
    waiting: Mutex<Vec<Reply>>,
    while_reading_state: Mutex<Option<Hook>>,
}

impl Service for Echo {
    fn hello(&self) -> Hello {
        Hello {
            proto: PROTOCOL_VERSION,
            service: "echo".to_owned(),
            version: "0.0.0".to_owned(),
            topics: [
                "echo.say",
                "echo.wait",
                "echo.drop",
                "echo.huge",
                "echo.count",
                "echo.level",
            ]
            .map(str::to_owned)
            .to_vec(),
        }
    }

    fn request(&self, request: Request, reply: Reply) {
        match request.topic.as_str() {
            "echo.wait" => self.waiting.lock().unwrap().push(reply),
            "echo.drop" => drop(reply),
            "echo.huge" => reply.send(Ok(Value::from("x".repeat(MAX_LINE_BYTES)))),
            _ if request.data == json!("refuse") => {
                reply.send(Err(AgentError::invalid_input("asked to refuse")));
            }
            _ => reply.send(Ok(request.data)),
        }
    }

    fn state(&self, topic: &str) -> Option<Value> {
        let state = self.states.lock().unwrap().get(topic).cloned();
        if let Some(hook) = self.while_reading_state.lock().unwrap().as_ref() {
            hook();
        }
        state
    }
}

struct Running {
    service: Arc<Echo>,
    publisher: Publisher,
    stopper: Stopper,
    path: PathBuf,
    thread: Option<JoinHandle<()>>,
    _directory: tempfile::TempDir,
}

impl Running {
    fn new(options: Options) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rachi").join("echo.sock");
        let service = Arc::new(Echo::default());
        *service.states.lock().unwrap() = BTreeMap::from([
            ("echo.count".to_owned(), json!(0)),
            ("echo.level".to_owned(), json!(7)),
        ]);
        let server =
            Server::bind(&path, Arc::clone(&service) as Arc<dyn Service>, options).unwrap();
        Self {
            service,
            publisher: server.publisher(),
            stopper: server.stopper(),
            path,
            thread: Some(thread::spawn(move || server.run())),
            _directory: directory,
        }
    }

    fn client(&self) -> Client {
        Client::connect(&self.path).unwrap()
    }

    fn raw(&self) -> BufReader<UnixStream> {
        let stream = UnixStream::connect(&self.path).unwrap();
        stream.set_read_timeout(Some(SOON)).unwrap();
        BufReader::new(stream)
    }

    fn stop(&mut self) {
        self.stopper.stop();
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

fn refused_id(error: ClientError) -> String {
    match error {
        ClientError::Refused(body) => body.id,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn the_server_speaks_first_and_nobody_else_may_open_the_socket() {
    let running = Running::new(Options::default());
    let mut raw = running.raw();
    let first = codec::read_message(&mut raw).unwrap().unwrap();
    assert_eq!((first.kind, first.topic.as_str()), (Kind::Event, "hello"));
    assert_eq!(first.data["proto"], PROTOCOL_VERSION);

    let mode = |path: &std::path::Path| path.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&running.path), 0o600);
    assert_eq!(mode(running.path.parent().unwrap()), 0o700);
}

#[test]
fn a_request_is_answered_and_a_refusal_is_the_envelope() {
    let running = Running::new(Options::default());
    let mut client = running.client();
    assert_eq!(client.hello().service, "echo");
    assert_eq!(
        client.request("echo.say", json!({"word": 1})).unwrap(),
        json!({"word": 1})
    );
    let refused = client.request("echo.say", json!("refuse")).unwrap_err();
    assert_eq!(refused_id(refused), "input.invalid");
    let unknown = client.request("echo.sing", Value::Null).unwrap_err();
    assert_eq!(refused_id(unknown), "ipc.unknown_topic");
    assert_eq!(
        client.request("echo.say", json!(2)).unwrap(),
        json!(2),
        "the connection lives on"
    );
}

#[test]
fn an_answer_may_come_later_and_is_never_forgotten() {
    let running = Running::new(Options::default());
    let mut client = running.client();
    let dropped = client.request("echo.drop", Value::Null).unwrap_err();
    assert_eq!(refused_id(dropped), "internal.error");

    let service = Arc::clone(&running.service);
    let late = thread::spawn(move || {
        loop {
            if let Some(reply) = service.waiting.lock().unwrap().pop() {
                return reply.send(Ok(json!("late")));
            }
            thread::sleep(Duration::from_millis(5));
        }
    });
    assert_eq!(
        client.request("echo.wait", Value::Null).unwrap(),
        json!("late")
    );
    late.join().unwrap();
}

#[test]
fn a_second_connection_overtakes_a_request_that_waits() {
    let running = Running::new(Options::default());
    let mut waiting = running.client();
    waiting.set_silence_limit(Some(A_MOMENT));
    let error = waiting.request("echo.wait", Value::Null).unwrap_err();
    assert!(
        matches!(&error, ClientError::Connection(cause) if cause.kind() == io::ErrorKind::TimedOut),
        "{error:?}"
    );
    assert_eq!(
        running.client().request("echo.say", json!(1)).unwrap(),
        json!(1)
    );
    // The late answer to the request given up is not taken for another one.
    let reply = running.service.waiting.lock().unwrap().pop().unwrap();
    reply.send(Ok(json!("late")));
    waiting.set_silence_limit(None);
    assert_eq!(waiting.request("echo.say", json!(2)).unwrap(), json!(2));
}

#[test]
fn an_answer_longer_than_a_line_is_a_refusal() {
    let running = Running::new(Options::default());
    let mut client = running.client();
    let refused = client.request("echo.huge", Value::Null).unwrap_err();
    assert_eq!(refused_id(refused), "ipc.frame_too_large");
    assert_eq!(client.request("echo.say", json!(1)).unwrap(), json!(1));
    let refused = running
        .publisher
        .publish("echo.count", Value::from("x".repeat(MAX_LINE_BYTES)))
        .unwrap_err();
    assert_eq!(refused.id(), "ipc.frame_too_large");
}

#[test]
fn a_subscription_answers_with_the_state_and_names_what_nobody_knows() {
    let running = Running::new(Options::default());
    let mut client = running.client();
    running.publisher.publish("echo.count", json!(1)).unwrap();

    let answer = client
        .subscribe(&["echo.*", "weather.*", "echo.say"])
        .unwrap();
    assert_eq!(
        answer.state,
        BTreeMap::from([
            ("echo.count".to_owned(), json!(0)),
            ("echo.level".to_owned(), json!(7))
        ])
    );
    let unknown: Vec<_> = answer
        .errors
        .iter()
        .map(|error| (error.id.as_str(), error.details["topic"].as_str().unwrap()))
        .collect();
    assert_eq!(
        unknown,
        [
            ("ipc.unknown_topic", "weather.*"),
            ("ipc.unknown_topic", "echo.say")
        ],
        "a topic without a state cannot be subscribed to"
    );

    running.publisher.publish("echo.count", json!(2)).unwrap();
    running
        .publisher
        .publish("echo.say", json!("not for anybody"))
        .unwrap();
    running.publisher.publish("echo.level", json!(8)).unwrap();
    let seen: Vec<_> = (0..2)
        .map(|_| {
            let event = client.next_event(Some(SOON)).unwrap().unwrap();
            (event.topic, event.data)
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("echo.count".to_owned(), json!(2)),
            ("echo.level".to_owned(), json!(8))
        ]
    );

    client.unsubscribe(&["echo.count"]).unwrap();
    running.publisher.publish("echo.count", json!(3)).unwrap();
    running.publisher.publish("echo.level", json!(9)).unwrap();
    let event = client.next_event(Some(SOON)).unwrap().unwrap();
    assert_eq!((event.topic.as_str(), event.data), ("echo.level", json!(9)));
    assert!(client.next_event(Some(A_MOMENT)).unwrap().is_none());
}

#[test]
fn an_event_during_the_reading_of_the_state_comes_after_it() {
    let running = Running::new(Options::default());
    let publisher = running.publisher.clone();
    *running.service.while_reading_state.lock().unwrap() = Some(Box::new(move || {
        publisher.publish("echo.count", json!(1)).unwrap();
    }));
    let mut raw = running.raw();
    codec::read_message(&mut raw).unwrap().unwrap();
    let request = Message::request("1", "sub", json!({"topics": ["echo.count"]}));
    codec::write_message(raw.get_mut(), &request).unwrap();
    let answer = codec::read_message(&mut raw).unwrap().unwrap();
    assert_eq!(
        (answer.kind, answer.id.as_str()),
        (Kind::Response, "1"),
        "the state goes first"
    );
    let event = codec::read_message(&mut raw).unwrap().unwrap();
    assert_eq!(
        (event.kind, event.data),
        (Kind::Event, json!(1)),
        "and no event is lost"
    );
}

#[test]
fn events_during_a_request_wait_or_go_to_whoever_asked() {
    let running = Running::new(Options::default());
    let mut client = running.client();
    client.subscribe(&["echo.count"]).unwrap();
    running.publisher.publish("echo.count", json!(1)).unwrap();
    client.request("echo.say", Value::Null).unwrap();
    assert_eq!(
        client.next_event(Some(SOON)).unwrap().unwrap().data,
        json!(1)
    );

    running.publisher.publish("echo.count", json!(2)).unwrap();
    let mut seen = Vec::new();
    client
        .request_with("echo.say", Value::Null, &mut |event| seen.push(event.data))
        .unwrap();
    assert_eq!(seen, [json!(2)]);
}

#[test]
fn a_client_that_does_not_read_is_told_and_closed_and_holds_up_nobody() {
    const QUEUE: usize = 8;
    let running = Running::new(Options {
        queue: QUEUE,
        ..Options::default()
    });
    let mut slow = running.client();
    let mut quick = running.client();
    slow.subscribe(&["echo.count"]).unwrap();
    quick.subscribe(&["echo.level"]).unwrap();
    // More than the socket's own buffer and the queue take together.
    let bulk = "x".repeat(64 * 1024);
    for _ in 0..200 {
        running
            .publisher
            .publish("echo.count", json!(bulk))
            .unwrap();
    }
    running.publisher.publish("echo.level", json!(1)).unwrap();
    assert_eq!(
        quick.next_event(Some(SOON)).unwrap().unwrap().data,
        json!(1)
    );

    let end = loop {
        match slow.next_event(Some(SOON)) {
            Ok(Some(_)) => {}
            Ok(None) => panic!("neither an event nor the end"),
            Err(end) => break end,
        }
    };
    let ClientError::Refused(body) = end else {
        panic!("closed without the reason: {end:?}");
    };
    assert_eq!(body.id, "ipc.slow_consumer");
    assert_eq!(body.details["queue"], QUEUE);
    assert!(
        slow.next_event(Some(SOON)).is_err(),
        "and the connection is over"
    );
}

#[test]
fn a_broken_line_ends_the_connection_with_the_reason() {
    let running = Running::new(Options::default());
    let endless = vec![b'x'; MAX_LINE_BYTES + 2];
    let cases: [(&[u8], &str); 3] = [
        (b"not json\n", "ipc.invalid_message"),
        (
            b"{\"v\":2,\"id\":\"1\",\"kind\":\"request\",\"topic\":\"echo.say\"}\n",
            "ipc.invalid_message",
        ),
        (&endless, "ipc.frame_too_large"),
    ];
    for (bytes, expected) in cases {
        let mut raw = running.raw();
        codec::read_message(&mut raw).unwrap().unwrap();
        let _ = raw.get_mut().write_all(bytes);
        let farewell = codec::read_message(&mut raw).unwrap().unwrap();
        assert_eq!(farewell.id, "");
        assert_eq!(farewell.error().unwrap().error.id, expected);
        let mut rest = Vec::new();
        let _ = raw.read_to_end(&mut rest);
        assert!(rest.is_empty(), "nothing follows");
    }
    assert!(running.client().request("echo.say", Value::Null).is_ok());
}

#[test]
fn what_is_not_a_request_is_ignored() {
    let running = Running::new(Options::default());
    let mut raw = running.raw();
    codec::read_message(&mut raw).unwrap().unwrap();
    raw.get_mut()
        .write_all(b"{\"v\":1,\"id\":\"1\",\"kind\":\"stream\",\"topic\":\"echo.say\"}\n")
        .unwrap();
    codec::write_message(raw.get_mut(), &Message::event("2", "echo.say", Value::Null)).unwrap();
    codec::write_message(raw.get_mut(), &Message::request("3", "echo.say", json!(3))).unwrap();
    assert_eq!(codec::read_message(&mut raw).unwrap().unwrap().id, "3");
}

#[test]
fn another_user_gets_nothing() {
    let running = Running::new(Options {
        user: rustix_user() + 1,
        ..Options::default()
    });
    let mut raw = running.raw();
    let mut line = String::new();
    assert_eq!(
        raw.read_line(&mut line).unwrap_or(0),
        0,
        "not even hello: {line}"
    );
    assert!(matches!(
        Client::connect(&running.path),
        Err(ClientError::Closed)
    ));
}

fn rustix_user() -> u32 {
    Options::default().user
}

#[test]
fn a_dead_socket_is_replaced_a_live_one_is_not() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("echo.sock");
    let bind = || Server::bind(&path, Arc::new(Echo::default()), Options::default());

    drop(UnixListener::bind(&path).unwrap());
    let server = bind().expect("nobody answers there");
    let busy = bind().err().expect("the first one lives");
    assert_eq!(busy.kind(), io::ErrorKind::AddrInUse);
    drop(server);
    assert!(!path.exists(), "a server removes its socket");

    std::fs::write(&path, "a file of somebody").unwrap();
    assert_eq!(bind().err().unwrap().kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "a file of somebody"
    );
}

#[test]
fn a_server_that_stops_closes_its_clients() {
    let mut running = Running::new(Options::default());
    let mut client = running.client();
    let (sender, receiver) = mpsc::channel();
    let waiting = thread::spawn(move || {
        sender.send(()).unwrap();
        client.request("echo.wait", Value::Null)
    });
    receiver.recv().unwrap();
    running.stop();
    assert!(waiting.join().unwrap().is_err());
    assert!(!running.path.exists());
    assert!(
        running.publisher.publish("echo.count", json!(1)).is_ok(),
        "nobody is left to hear"
    );
}

#[test]
fn a_server_of_another_version_is_not_talked_to() {
    for (line, expected) in [
        (
            &b"{\"v\":1,\"id\":\"1\",\"kind\":\"event\",\"topic\":\"hello\",\"data\":{\"proto\":2,\"service\":\"x\",\"version\":\"9\",\"topics\":[]}}\n"[..],
            "version 2",
        ),
        (
            &b"{\"v\":1,\"id\":\"1\",\"kind\":\"event\",\"topic\":\"pkg.done\"}\n"[..],
            "not `hello`",
        ),
    ] {
        let (mut server, client) = UnixStream::pair().unwrap();
        server.write_all(line).unwrap();
        let Err(ClientError::Protocol(error)) = Client::over(client) else {
            panic!("it was talked to");
        };
        let reason = error.details()["reason"].as_str().unwrap().to_owned();
        assert!(reason.contains(expected), "{reason}");
    }
}

#[test]
fn a_pattern_means_what_is_below_its_prefix() {
    for (wanted, topic, expected) in [
        ("pkg.progress", "pkg.progress", true),
        ("pkg.*", "pkg.progress", true),
        ("pkg.*", "pkg.", false),
        ("pkg.*", "pkgd.progress", false),
        ("pkg.progress", "pkg.progress.more", false),
        ("*", "pkg.progress", false),
        (".*", ".progress", false),
        ("pk*", "pkg.progress", false),
    ] {
        assert_eq!(topics::matches(wanted, topic), expected, "{wanted} {topic}");
    }
}
