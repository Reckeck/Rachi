//! The helper's interface over a bus of its own: a real `dbus-daemon`, two
//! callers, an authority and steps that do what the test says.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use futures_util::future::join;
use rachi_agent::AgentError;
use rachi_dbus::error::from_zbus;
use rachi_dbus::polkit::{Answer, Authority, FakeAuthority, Question};
use rachi_pkg_core::engine::{SystemOp, SystemOutcome, SystemPlan, SystemSteps};
use rachi_pkg_core::errors;
use rachi_pkg_core::types::{BackendId, Phase, Progress};
use rachi_pkgd::helper::service::{
    ACTION, BUS_NAME, Helper, Keeper, OBJECT_PATH, State, catalog, leave,
};
use serde_json::{Value, json};
use zbus::connection::Builder;
use zbus::{Connection, Proxy, block_on};

#[path = "common/bus.rs"]
mod bus;
use bus::Bus;

const PATIENCE: Duration = Duration::from_secs(10);

struct Caller(Connection);

impl Caller {
    fn on(bus: &Bus) -> Self {
        Self(block_on(Builder::address(bus.address.as_str()).build()).unwrap())
    }

    async fn proxy(&self) -> Proxy<'_> {
        Proxy::new(&self.0, BUS_NAME, OBJECT_PATH, BUS_NAME)
            .await
            .unwrap()
    }

    async fn apply_text(&self, operation: &str, ask: bool) -> Result<SystemOutcome, AgentError> {
        let answer: String = self
            .proxy()
            .await
            .call("Apply", &(operation, ask))
            .await
            .map_err(told)?;
        Ok(serde_json::from_str(&answer).unwrap())
    }

    async fn apply(&self, operation: &SystemOp) -> Result<SystemOutcome, AgentError> {
        self.apply_text(&serde_json::to_string(operation).unwrap(), true)
            .await
    }

    async fn cancel(&self) -> Result<bool, AgentError> {
        self.proxy().await.call("Cancel", &()).await.map_err(told)
    }

    async fn state(&self) -> State {
        let answer: String = self.proxy().await.call("GetState", &()).await.unwrap();
        serde_json::from_str(&answer).unwrap()
    }

    /// Asks until something runs.
    async fn running(&self) -> State {
        let until = Instant::now() + PATIENCE;
        loop {
            let state = self.state().await;
            let begun = state
                .running
                .as_ref()
                .is_some_and(|running| running.progress.is_some());
            if begun {
                return state;
            }
            assert!(Instant::now() < until, "nothing started");
        }
    }
}

fn told(error: zbus::Error) -> AgentError {
    from_zbus(error, &catalog())
}

#[derive(Clone)]
struct Asked(Arc<FakeAuthority>);

impl Authority for Asked {
    async fn check(&self, question: &Question) -> Result<Answer, AgentError> {
        self.0.check(question).await
    }
}

#[derive(Clone, Copy)]
enum Behaviour {
    Succeed,
    WaitForCancel,
    Panic,
}

struct Scripted {
    behaviour: Behaviour,
    runs: Arc<AtomicUsize>,
}

impl SystemSteps for Scripted {
    fn plan(&mut self, _: &SystemOp) -> Result<SystemPlan, AgentError> {
        panic!("the service plans nothing")
    }

    fn apply(
        &mut self,
        _: &SystemOp,
        progress: &mut dyn FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<SystemOutcome, AgentError> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        progress(Progress::of(Phase::Install).package("tool"));
        match self.behaviour {
            Behaviour::Succeed => Ok(SystemOutcome {
                changed: true,
                what: Some("tool was installed".to_owned()),
                tx: Some("7f".to_owned()),
                joined: false,
            }),
            Behaviour::WaitForCancel => {
                let until = Instant::now() + PATIENCE;
                while !cancel.load(Ordering::SeqCst) {
                    assert!(Instant::now() < until, "never cancelled");
                    thread::sleep(Duration::from_millis(5));
                }
                let pacman = BackendId::new("pacman").unwrap();
                Err(errors::failed(&pacman, "cancelled", true).detail("rolled_back", true))
            }
            Behaviour::Panic => panic!("as asked"),
        }
    }
}

struct Served {
    bus: Bus,
    authority: Asked,
    keeper: Keeper,
    runs: Arc<AtomicUsize>,
}

fn serve(answer: Answer, behaviour: Behaviour) -> Served {
    let bus = Bus::start();
    let authority = Asked(Arc::new(FakeAuthority::answering(answer)));
    let runs = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&runs);
    let helper = Helper::new(
        authority.clone(),
        Arc::new(move || {
            Box::new(Scripted {
                behaviour,
                runs: Arc::clone(&counted),
            })
        }),
    );
    let keeper = helper.keeper();
    let address = bus.address.clone();
    let (ready, served) = mpsc::channel();
    thread::spawn(move || {
        block_on(async move {
            let _connection = Builder::address(address.as_str())
                .serve_at(OBJECT_PATH, helper)
                .name(BUS_NAME)
                .build()
                .await
                .unwrap();
            ready.send(()).unwrap();
            std::future::pending::<()>().await;
        });
    });
    served.recv_timeout(PATIENCE).unwrap();
    Served {
        bus,
        authority,
        keeper,
        runs,
    }
}

fn install(names: &[&str]) -> SystemOp {
    SystemOp::Install {
        names: names.iter().map(|name| (*name).to_owned()).collect(),
    }
}

#[test]
fn a_confirmed_operation_runs_and_the_question_names_all_of_it() {
    let served = serve(Answer::Allowed, Behaviour::Succeed);
    let caller = Caller::on(&served.bus);
    let outcome = block_on(caller.apply(&install(&["tool", "other"]))).unwrap();
    assert_eq!(outcome.tx.as_deref(), Some("7f"));
    let asked = served.authority.0.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].action, ACTION);
    assert_eq!(asked[0].caller, caller.0.unique_name().unwrap().as_str());
    assert_eq!(asked[0].details["operation"], "install tool other");
    assert!(asked[0].ask);
}

#[test]
fn without_a_confirmation_nothing_runs() {
    for (answer, reason) in [(Answer::NoAgent, "no_agent"), (Answer::Refused, "refused")] {
        let served = serve(answer, Behaviour::Succeed);
        let error = block_on(Caller::on(&served.bus).apply(&SystemOp::Update)).unwrap_err();
        assert_eq!(error.id(), "auth.required");
        assert_eq!(error.details()["reason"], reason);
        assert_eq!(served.runs.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn a_caller_that_forbids_the_question_is_taken_at_its_word() {
    let served = serve(Answer::NoAgent, Behaviour::Succeed);
    let refused = block_on(Caller::on(&served.bus).apply_text(r#"{"op":"update"}"#, false));
    assert_eq!(refused.unwrap_err().id(), "auth.required");
    assert!(!served.authority.0.asked()[0].ask);
}

#[test]
fn what_cannot_be_done_is_refused_before_anybody_is_asked() {
    let served = serve(Answer::Allowed, Behaviour::Succeed);
    let caller = Caller::on(&served.bus);
    let refused = [
        ("not json".to_owned(), "input.invalid"),
        (json!({"op": "format"}).to_string(), "input.invalid"),
        (
            json!({"op": "install", "names": []}).to_string(),
            "input.invalid",
        ),
        (
            json!({"op": "install", "names": ["tool", "--root=/tmp"]}).to_string(),
            "input.invalid",
        ),
        (
            json!({"op": "remove", "names": ["tool\nother"]}).to_string(),
            "input.invalid",
        ),
        (
            json!({"op": "install_files", "files": ["/tmp/a.pkg.tar.zst"]}).to_string(),
            "module.deferred",
        ),
    ];
    for (operation, id) in refused {
        let error = block_on(caller.apply_text(&operation, true)).unwrap_err();
        assert_eq!(error.id(), id, "{operation}");
    }
    assert!(served.authority.0.asked().is_empty());
    assert_eq!(served.runs.load(Ordering::SeqCst), 0);
}

#[test]
fn while_one_runs_others_see_it_wait_outside_and_cannot_stop_it() {
    let served = serve(Answer::Allowed, Behaviour::WaitForCancel);
    let (first, second) = (Caller::on(&served.bus), Caller::on(&served.bus));
    let operation = install(&["tool"]);
    let (ended, ()) = block_on(join(first.apply(&operation), async {
        let state = second.running().await.running.unwrap();
        assert_eq!(state.operation, operation);
        assert_eq!(state.progress.unwrap().package.as_deref(), Some("tool"));
        let busy = second.apply(&SystemOp::Update).await.unwrap_err();
        assert_eq!(busy.id(), "pkg.busy");
        let refused = second.cancel().await.unwrap_err();
        assert_eq!(refused.id(), "auth.required");
        assert!(!served.keeper.idle().gt(&Duration::ZERO));
        assert!(first.cancel().await.unwrap());
    }));
    let error = ended.unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    assert_eq!(error.details()["rolled_back"], true);
    assert_eq!(served.authority.0.asked().len(), 1);
    assert_eq!(block_on(second.state()), State::default());
    assert!(!block_on(first.cancel()).unwrap());
}

#[test]
fn the_steps_are_signals_anybody_can_hear() {
    let served = serve(Answer::Allowed, Behaviour::Succeed);
    let (caller, listener) = (Caller::on(&served.bus), Caller::on(&served.bus));
    let step = block_on(async {
        let mut steps = listener
            .proxy()
            .await
            .receive_signal("Progress")
            .await
            .unwrap();
        caller.apply(&SystemOp::Update).await.unwrap();
        steps.next().await.unwrap()
    });
    let text: String = step.body().deserialize().unwrap();
    let step: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(step, json!({"phase": "install", "package": "tool"}));
}

#[test]
fn an_operation_that_breaks_off_is_an_error_and_frees_the_place() {
    let served = serve(Answer::Allowed, Behaviour::Panic);
    let caller = Caller::on(&served.bus);
    for _ in 0..2 {
        let error = block_on(caller.apply(&SystemOp::Update)).unwrap_err();
        assert_eq!(error.id(), "internal.error");
    }
    assert_eq!(served.runs.load(Ordering::SeqCst), 2);
}

#[test]
fn a_service_that_stops_lets_the_operation_end_and_takes_no_other() {
    let served = serve(Answer::Allowed, Behaviour::WaitForCancel);
    let (first, second) = (Caller::on(&served.bus), Caller::on(&served.bus));
    let (ended, ()) = block_on(join(first.apply(&SystemOp::Update), async {
        second.running().await;
        served.keeper.stop();
        let refused = second.apply(&SystemOp::Update).await.unwrap_err();
        assert_eq!(refused.id(), "pkg.busy");
    }));
    assert_eq!(ended.unwrap_err().id(), "pkg.failed");
    let until = Instant::now() + PATIENCE;
    while served.keeper.is_working() {
        assert!(Instant::now() < until, "still busy");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Asks over the connection the interface is served on, as polkit is asked.
struct OverTheSameBus {
    _connection: Connection,
}

impl Authority for OverTheSameBus {
    async fn check(&self, _: &Question) -> Result<Answer, AgentError> {
        panic!("nobody asks")
    }
}

#[test]
fn the_helper_ends_although_its_authority_holds_the_connection() {
    let bus = Bus::start();
    let address = bus.address.clone();
    let (ended, end) = mpsc::channel();
    thread::spawn(move || {
        block_on(async move {
            let connection = Builder::address(address.as_str()).build().await.unwrap();
            let authority = OverTheSameBus {
                _connection: connection.clone(),
            };
            let helper = Helper::new(authority, Arc::new(|| panic!("nothing runs")));
            connection
                .object_server()
                .at(OBJECT_PATH, helper)
                .await
                .unwrap();
            leave::<OverTheSameBus>(connection).await;
            ended.send(()).unwrap();
        });
    });
    end.recv_timeout(PATIENCE)
        .expect("the helper waits for itself");
}
