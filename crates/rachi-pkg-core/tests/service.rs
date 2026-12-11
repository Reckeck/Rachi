//! The daemon over a real socket, with backends in memory.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rachi_agent::ErrorBody;
use rachi_caps::CapSet;
use rachi_host::RealHost;
use rachi_ipc::client::{Client, ClientError};
use rachi_ipc::server::{Options, Server, Stopper};
use rachi_pkg_core::backend::{Job, PkgBackend, Result};
use rachi_pkg_core::engine::{Answered, Change, Compared, Engine};
use rachi_pkg_core::errors;
use rachi_pkg_core::mem::MemBackend;
use rachi_pkg_core::service::{About, Daemon, Ended, Ending, Running, Sources};
use rachi_pkg_core::types::{BackendId, Phase, PkgInfo, PkgRef, PkgUpdate, Progress};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const PATIENCE: Duration = Duration::from_secs(10);

fn id(text: &str) -> BackendId {
    BackendId::new(text).unwrap()
}

/// A backend whose `install` of `slow` waits for a cancel and whose `install`
/// of `broken` panics.
#[derive(Clone)]
struct Moody {
    inner: MemBackend,
    may_ask: Arc<AtomicBool>,
    asked: Arc<Mutex<Vec<bool>>>,
}

impl PkgBackend for Moody {
    fn id(&self) -> BackendId {
        self.inner.id()
    }

    fn caps(&self) -> CapSet {
        self.inner.caps()
    }

    fn search(&mut self, query: &str) -> Result<Vec<PkgRef>> {
        self.inner.search(query)
    }

    fn info(&mut self, package: &PkgRef) -> Result<PkgInfo> {
        self.inner.info(package)
    }

    fn install(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        self.asked
            .lock()
            .unwrap()
            .push(self.may_ask.load(Ordering::SeqCst));
        match packages[0].name.as_str() {
            "slow" => {
                job.report(Progress::of(Phase::Download).package("slow"));
                let until = Instant::now() + PATIENCE;
                while !job.is_cancelled() {
                    assert!(Instant::now() < until, "never cancelled");
                    thread::sleep(Duration::from_millis(5));
                }
                Err(errors::failed(&self.id(), "cancelled", false))
            }
            "broken" => panic!("as asked"),
            _ => self.inner.install(packages, job),
        }
    }

    fn remove(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        self.inner.remove(packages, job)
    }

    fn update(&mut self, job: &mut Job<'_>) -> Result<()> {
        self.inner.update(job)
    }

    fn list_installed(&mut self) -> Result<Vec<PkgInfo>> {
        self.inner.list_installed()
    }

    fn list_updates(&mut self) -> Result<Vec<PkgUpdate>> {
        self.inner.list_updates()
    }
}

struct MemSources {
    directory: std::path::PathBuf,
    enabled: Arc<Mutex<Vec<BackendId>>>,
    moody: Moody,
}

impl Sources for MemSources {
    fn enabled(&self) -> Result<Vec<BackendId>> {
        Ok(self.enabled.lock().unwrap().clone())
    }

    fn is_installed(&self, backend: &BackendId) -> Result<bool> {
        Ok(backend.as_str() == "flatpak")
    }

    fn engine(&self, enabled: &[BackendId]) -> Result<Engine<RealHost>> {
        let mut engine = Engine::new(
            RealHost,
            self.directory.join("packages.toml"),
            self.directory.join("packages.applied.toml"),
        );
        for backend in enabled {
            if *backend == self.moody.id() {
                engine.enable_shared(self.moody.clone())?;
            } else {
                let other = MemBackend::new(backend.clone());
                other.offer("extra", "1.0");
                engine.enable_shared(other)?;
            }
        }
        Ok(engine)
    }
}

struct World {
    directory: tempfile::TempDir,
    daemon: Daemon,
    stopper: Stopper,
    server: Option<thread::JoinHandle<()>>,
    enabled: Arc<Mutex<Vec<BackendId>>>,
    asked: Arc<Mutex<Vec<bool>>>,
}

impl World {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let may_ask = Arc::new(AtomicBool::new(false));
        let inner = MemBackend::new(id("pacman"));
        for name in ["tool", "slow", "broken"] {
            inner.offer(name, "1.0");
        }
        let asked = Arc::default();
        let enabled = Arc::new(Mutex::new(vec![id("pacman")]));
        let sources = MemSources {
            directory: directory.path().to_owned(),
            enabled: Arc::clone(&enabled),
            moody: Moody {
                inner,
                may_ask: Arc::clone(&may_ask),
                asked: Arc::clone(&asked),
            },
        };
        let daemon = Daemon::new(sources, may_ask);
        let server = Server::bind(
            &directory.path().join("pkgd.sock"),
            Arc::new(daemon.clone()),
            Options::default(),
        )
        .unwrap();
        daemon.publish_through(server.publisher());
        let stopper = server.stopper();
        Self {
            directory,
            daemon,
            stopper,
            server: Some(thread::spawn(move || server.run())),
            enabled,
            asked,
        }
    }

    fn client(&self) -> Client {
        Client::connect(&self.directory.path().join("pkgd.sock")).unwrap()
    }

    /// Asks on a connection of its own, as another program would.
    fn begin(&self, topic: &'static str, data: Value) -> thread::JoinHandle<Answer> {
        let mut client = self.client();
        thread::spawn(move || client.request(topic, data))
    }
}

type Answer = std::result::Result<Value, ClientError>;

impl Drop for World {
    fn drop(&mut self) {
        self.daemon.stop();
        self.stopper.stop();
        let _ = self.server.take().unwrap().join();
    }
}

fn refusal(answer: Answer) -> ErrorBody {
    match answer {
        Err(ClientError::Refused(body)) => body,
        other => panic!("not refused: {other:?}"),
    }
}

fn read<Data: DeserializeOwned>(answer: Answer) -> Data {
    serde_json::from_value(answer.unwrap()).unwrap()
}

fn next(client: &mut Client, topic: &str) -> Value {
    loop {
        let event = client
            .next_event(Some(PATIENCE))
            .unwrap()
            .expect("an event");
        if event.topic == topic {
            return event.data;
        }
    }
}

#[test]
fn an_installation_is_answered_and_heard_by_whoever_listens() {
    let world = World::new();
    let mut listener = world.client();
    let state = listener
        .subscribe(&["pkg.progress", "pkg.done"])
        .unwrap()
        .state;
    assert_eq!(state["pkg.progress"], Value::Null);
    assert_eq!(state["pkg.done"], Value::Null);
    let change: Change = read(
        world
            .client()
            .request("pkg.install", json!({"names": ["tool"], "ask": true})),
    );
    assert!(change.changed);
    let ended: Ended = serde_json::from_value(next(&mut listener, "pkg.done")).unwrap();
    assert_eq!(ended.operation, "pkg.install");
    assert_eq!(ended.how, Ending::Change(change));
    let manifest = std::fs::read_to_string(world.directory.path().join("packages.toml")).unwrap();
    assert!(manifest.contains("tool"), "{manifest}");
    let found: Answered<PkgInfo> = read(world.client().request("pkg.list", Value::Null));
    assert_eq!(found.items.len(), 1);
    let compared: Compared = read(world.client().request("pkg.diff", Value::Null));
    assert!(compared.diff.missing.is_empty());
    assert_eq!(*world.asked.lock().unwrap(), [true]);
}

#[test]
fn who_comes_late_sees_what_runs_and_a_second_change_is_busy() {
    let world = World::new();
    let mut first = world.client();
    first.subscribe(&["pkg.progress"]).unwrap();
    let installing = world.begin("pkg.install", json!({"names": ["slow"]}));
    next(&mut first, "pkg.progress");

    let mut late = world.client();
    let state = late.subscribe(&["pkg.*"]).unwrap().state;
    let running: Running = serde_json::from_value(state["pkg.progress"].clone()).unwrap();
    assert_eq!(running.operation, "pkg.install");
    assert_eq!(
        running.step.unwrap().progress.package.as_deref(),
        Some("slow")
    );
    let busy = refusal(late.request("pkg.update", Value::Null));
    assert_eq!(busy.id, "pkg.busy");
    read::<Answered<PkgRef>>(late.request("pkg.search", json!({"query": "tool"})));

    assert_eq!(
        late.request("pkg.cancel", Value::Null).unwrap(),
        json!(true)
    );
    assert_eq!(refusal(installing.join().unwrap()).id, "pkg.failed");
    let ended: Ended = serde_json::from_value(next(&mut late, "pkg.done")).unwrap();
    assert!(matches!(ended.how, Ending::Failure(_)));
    assert_eq!(*world.asked.lock().unwrap(), [false]);
    assert_eq!(
        late.request("pkg.cancel", Value::Null).unwrap(),
        json!(false)
    );
}

#[test]
fn a_connection_hears_a_cancel_of_its_own_request() {
    let world = World::new();
    let mut client = world.client();
    client.subscribe(&["pkg.progress", "pkg.done"]).unwrap();
    client.set_silence_limit(Some(Duration::from_millis(200)));
    assert!(
        client
            .request("pkg.install", json!({"names": ["slow"]}))
            .is_err()
    );
    client.set_silence_limit(Some(PATIENCE));
    assert_eq!(
        client.request("pkg.cancel", Value::Null).unwrap(),
        json!(true)
    );
    next(&mut client, "pkg.done");
}

#[test]
fn an_operation_outlives_the_client_that_asked_for_it() {
    let world = World::new();
    let mut listener = world.client();
    listener.subscribe(&["pkg.progress", "pkg.done"]).unwrap();
    let mut leaving = world.client();
    leaving.set_silence_limit(Some(Duration::from_millis(100)));
    assert!(
        leaving
            .request("pkg.install", json!({"names": ["slow"]}))
            .is_err()
    );
    drop(leaving);
    next(&mut listener, "pkg.progress");
    assert!(world.daemon.is_working());
    world.daemon.stop();
    next(&mut listener, "pkg.done");
    let refused = refusal(listener.request("pkg.sync", Value::Null));
    assert_eq!(refused.id, "pkg.busy");
}

#[test]
fn a_backend_that_panics_frees_the_place() {
    let world = World::new();
    let mut client = world.client();
    let broken = refusal(client.request("pkg.install", json!({"names": ["broken"]})));
    assert_eq!(broken.id, "internal.error");
    read::<Change>(client.request("pkg.install", json!({"names": ["tool"]})));
}

#[test]
fn a_module_enabled_meanwhile_is_there_at_the_next_request() {
    let world = World::new();
    let mut client = world.client();
    let wanted = json!({"query": "extra", "via": "flatpak"});
    let refused = refusal(client.request("pkg.search", wanted.clone()));
    assert_eq!(refused.id, "module.unsupported");
    assert_eq!(refused.details["module"], "pkg.flatpak");
    let unknown = refusal(client.request("pkg.list", json!({"via": "nobody"})));
    assert_eq!(unknown.id, "input.invalid");
    world.enabled.lock().unwrap().push(id("flatpak"));
    let found: Answered<PkgRef> = read(client.request("pkg.search", wanted));
    assert_eq!(found.items[0].name, "extra");
}

#[test]
fn a_dry_run_changes_nothing() {
    let world = World::new();
    let mut client = world.client();
    let change: Change =
        read(client.request("pkg.install", json!({"names": ["tool"], "dry_run": true})));
    assert!(!change.changed);
    assert!(!world.directory.path().join("packages.toml").exists());
}

#[test]
fn what_is_not_a_request_is_refused_by_name() {
    let world = World::new();
    let mut client = world.client();
    for (topic, data) in [
        ("pkg.install", Value::Null),
        ("pkg.install", json!({"names": "tool"})),
        ("pkg.search", json!({"query": "tool", "via": "No Such"})),
        ("pkg.done", Value::Null),
    ] {
        assert_eq!(refusal(client.request(topic, data)).id, "input.invalid");
    }
    let about: About = read(client.request("pkg.daemon", Value::Null));
    assert_eq!(about.pid, std::process::id());
}
