//! The daemon's side of the helper over a real bus, and a backend process
//! that is started on demand.

use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use rachi_agent::AgentError;
use rachi_dbus::polkit::{Answer, FakeAuthority};
use rachi_pkg_core::backend::PkgBackend;
use rachi_pkg_core::engine::{SystemOp, SystemOutcome, SystemPlan, SystemSteps};
use rachi_pkg_core::errors;
use rachi_pkg_core::types::{BackendId, Phase, Progress};
use rachi_pkgd::daemon::backends::OnDemand;
use rachi_pkgd::daemon::helper::{Bus as HelperBus, HelperSteps};
use rachi_pkgd::helper::service::{BUS_NAME, Helper, OBJECT_PATH};
use zbus::block_on;
use zbus::connection::Builder;

#[path = "common/bus.rs"]
mod bus;
use bus::Bus;

const PATIENCE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq)]
enum Behaviour {
    Succeed,
    WaitForCancel,
    Vanish,
}

struct Scripted(Behaviour);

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
        progress(Progress::of(Phase::Download));
        progress(Progress::of(Phase::Install).package("tool"));
        if self.0 == Behaviour::Succeed {
            return Ok(SystemOutcome {
                changed: true,
                ..SystemOutcome::default()
            });
        }
        let until = Instant::now() + PATIENCE;
        while !cancel.load(Ordering::SeqCst) {
            assert!(Instant::now() < until, "never cancelled");
            thread::sleep(Duration::from_millis(5));
        }
        let pacman = BackendId::new("pacman").unwrap();
        Err(errors::failed(&pacman, "cancelled", true).detail("rolled_back", true))
    }
}

fn serve(bus: &Bus, answer: Answer, behaviour: Behaviour) {
    let address = bus.address.clone();
    let (ready, served) = mpsc::channel();
    thread::spawn(move || {
        block_on(async move {
            let helper = Helper::new(
                FakeAuthority::answering(answer),
                Arc::new(move || Box::new(Scripted(behaviour))),
            );
            let connection = Builder::address(address.as_str())
                .serve_at(OBJECT_PATH, helper)
                .name(BUS_NAME)
                .build()
                .await
                .unwrap();
            ready.send(()).unwrap();
            if behaviour == Behaviour::Vanish {
                // Long enough for the call to arrive, then the process is gone.
                thread::spawn({
                    let connection = connection.clone();
                    move || {
                        thread::sleep(Duration::from_millis(300));
                        block_on(connection.close()).unwrap();
                    }
                });
            }
            std::future::pending::<()>().await;
        });
    });
    served.recv_timeout(PATIENCE).unwrap();
}

fn steps(bus: &Bus) -> HelperSteps {
    HelperSteps::new(
        HelperBus::At(bus.address.clone()),
        Arc::new(AtomicBool::new(true)),
    )
}

#[test]
fn an_operation_goes_over_the_bus_with_its_steps() {
    let bus = Bus::start();
    serve(&bus, Answer::Allowed, Behaviour::Succeed);
    let mut heard = Vec::new();
    let outcome = steps(&bus)
        .apply(
            &SystemOp::Update,
            &mut |step| heard.push(step.phase),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert!(outcome.changed);
    assert_eq!(heard, [Phase::Download, Phase::Install]);
}

#[test]
fn a_cancel_reaches_the_operation_on_the_other_side() {
    let bus = Bus::start();
    serve(&bus, Answer::Allowed, Behaviour::WaitForCancel);
    let cancel = AtomicBool::new(false);
    let error = steps(&bus)
        .apply(
            &SystemOp::Update,
            &mut |step| {
                if step.phase == Phase::Install {
                    cancel.store(true, Ordering::SeqCst);
                }
            },
            &cancel,
        )
        .unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    assert_eq!(error.details()["rolled_back"], true);
}

#[test]
fn a_refusal_of_polkit_comes_back_whole() {
    let bus = Bus::start();
    serve(&bus, Answer::NoAgent, Behaviour::Succeed);
    let error = steps(&bus)
        .apply(&SystemOp::Update, &mut |_| {}, &AtomicBool::new(false))
        .unwrap_err();
    assert_eq!(error.id(), "auth.required");
    assert_eq!(error.details()["reason"], "no_agent");
}

#[test]
fn a_helper_that_is_not_there_changed_nothing() {
    let bus = Bus::start();
    let error = steps(&bus)
        .apply(&SystemOp::Update, &mut |_| {}, &AtomicBool::new(false))
        .unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    assert_eq!(error.details()["changed"], false);
}

#[test]
fn a_helper_that_vanishes_may_have_changed_something() {
    let bus = Bus::start();
    serve(&bus, Answer::Allowed, Behaviour::Vanish);
    let error = steps(&bus)
        .apply(&SystemOp::Update, &mut |_| {}, &AtomicBool::new(false))
        .unwrap_err();
    assert_eq!(error.id(), "pkg.failed", "{error}");
    assert_eq!(error.details()["changed"], true);
}

#[test]
fn a_backend_process_is_started_by_the_first_call() {
    let directory = tempfile::tempdir().unwrap();
    let started = directory.path().join("started");
    let program = directory.path().join("rachi-pkg-backend-tiny");
    std::fs::write(
        &program,
        format!(
            "#!/bin/sh\ntouch {}\n\
             echo '{{\"protocol\":1,\"backend\":\"tiny\",\"caps\":[]}}'\n\
             while read -r line; do echo '{{\"id\":1,\"result\":[]}}'; done\n",
            started.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut backend = OnDemand::new(BackendId::new("tiny").unwrap(), &program);
    assert!(!started.exists());
    assert_eq!(backend.list_installed().unwrap(), []);
    assert!(started.exists());
}

#[test]
fn a_backend_that_cannot_be_started_says_so_at_every_call() {
    let seen = Mutex::new(Vec::new());
    let mut backend = OnDemand::new(BackendId::new("tiny").unwrap(), "/nowhere/program");
    for _ in 0..2 {
        let error = backend.list_installed().unwrap_err();
        seen.lock().unwrap().push(error.id());
        assert!(error.to_string().contains("/nowhere/program"), "{error}");
    }
    assert_eq!(*seen.lock().unwrap(), ["pkg.backend_failed"; 2]);
}
