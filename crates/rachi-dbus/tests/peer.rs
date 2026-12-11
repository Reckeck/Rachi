//! The pieces over a real D-Bus connection: two peers on a socket pair, no
//! bus daemon. The service side answers like a privileged service would; the
//! client side is a proxy, as in `rachi`.

use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread;

use rachi_agent::{AgentError, ErrorCatalog};
use rachi_dbus::error::{BusError, from_zbus};
use rachi_dbus::polkit::{Answer, Authority, FakeAuthority, Question, SystemAuthority};
use zbus::connection::Builder;
use zbus::{Connection, Guid, Proxy, block_on};

/// A service that asks its authority before it acts, as `rachi-pkgd`'s helper does.
struct Service {
    authority: FakeAuthority,
}

#[zbus::interface(name = "dev.rachios.Test1")]
impl Service {
    async fn apply(&self, caller: String, ask: bool) -> Result<String, BusError> {
        let question = Question::new(caller, "org.rachi.test.system", ask).detail("packages", "fd");
        let answer = self.authority.check(&question).await?;
        answer.into_result(&question.action)?;
        Ok("done".to_owned())
    }

    async fn explode(&self) -> Result<(), BusError> {
        Err(zbus::Error::Failure("not an envelope".to_owned()).into())
    }
}

/// What the fake polkit saw: the caller, the action, the details, the flags.
type Seen = (String, String, HashMap<String, String>, u32);

struct FakePolkit {
    reply: (bool, bool),
    seen: Arc<Mutex<Vec<Seen>>>,
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.Authority")]
impl FakePolkit {
    async fn check_authorization(
        &self,
        subject: (String, HashMap<String, zbus::OwnedVariant>),
        action_id: String,
        details: HashMap<String, String>,
        flags: u32,
        _cancellation_id: String,
    ) -> (bool, bool, HashMap<String, String>) {
        let name: String = subject.1["name"].clone().try_into().unwrap();
        assert_eq!(subject.0, "system-bus-name");
        self.seen
            .lock()
            .unwrap()
            .push((name, action_id, details, flags));
        (self.reply.0, self.reply.1, HashMap::new())
    }
}

/// Serves `interface` at `path` on one end of a socket pair and hands back
/// the other end as a client connection. The server runs on its own thread:
/// `zbus` drives a connection on the thread that blocks on it.
fn peers<Interface: zbus::object_server::Interface>(
    path: &'static str,
    interface: Interface,
) -> Connection {
    let (server_end, client_end) = UnixStream::pair().unwrap();
    let guid = Guid::generate();
    thread::spawn(move || {
        block_on(async move {
            let _server = Builder::unix_stream(server_end)
                .p2p()
                .server(guid)
                .serve_at(path, interface)
                .build()
                .await
                .unwrap();
            std::future::pending::<()>().await;
        });
    });
    block_on(Builder::unix_stream(client_end).p2p().build()).unwrap()
}

fn call_apply(client: &Connection, ask: bool) -> Result<String, AgentError> {
    block_on(async {
        let proxy = Proxy::new(client, "dev.rachios.Test1", "/test", "dev.rachios.Test1")
            .await
            .unwrap();
        proxy
            .call("Apply", &(":1.7", ask))
            .await
            .map_err(|cause| from_zbus(cause, &ErrorCatalog::core()))
    })
}

#[test]
fn allowed_goes_through() {
    let service = Service {
        authority: FakeAuthority::answering(Answer::Allowed),
    };
    let client = peers("/test", service);
    assert_eq!(call_apply(&client, true).unwrap(), "done");
}

#[test]
fn a_refusal_reaches_the_client_as_the_same_auth_required() {
    for (answer, reason) in [(Answer::NoAgent, "no_agent"), (Answer::Refused, "refused")] {
        let client = peers(
            "/test",
            Service {
                authority: FakeAuthority::answering(answer),
            },
        );
        let error = call_apply(&client, false).unwrap_err();
        assert_eq!(error.id(), "auth.required");
        assert_eq!(error.code(), rachi_agent::ExitCode::AuthRequired);
        assert_eq!(error.details()["reason"], reason);
        assert_eq!(error.details()["action"], "org.rachi.test.system");
    }
}

#[test]
fn an_error_of_the_bus_is_internal_and_names_itself() {
    let client = peers(
        "/test",
        Service {
            authority: FakeAuthority::answering(Answer::Allowed),
        },
    );
    let error = block_on(async {
        let proxy = Proxy::new(&client, "dev.rachios.Test1", "/test", "dev.rachios.Test1")
            .await
            .unwrap();
        proxy
            .call::<_, _, ()>("Explode", &())
            .await
            .map_err(|cause| from_zbus(cause, &ErrorCatalog::core()))
    })
    .unwrap_err();
    assert_eq!(error.id(), "internal.error");
}

fn ask_system_authority(reply: (bool, bool), question: &Question) -> (Answer, Vec<Seen>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let client = peers(
        "/org/freedesktop/PolicyKit1/Authority",
        FakePolkit {
            reply,
            seen: Arc::clone(&seen),
        },
    );
    let answer = block_on(SystemAuthority::new(client).check(question)).unwrap();
    let seen = seen.lock().unwrap().clone();
    (answer, seen)
}

#[test]
fn the_system_authority_asks_polkit_for_the_caller_and_reads_the_flags() {
    let question = Question::new(":1.42", "org.rachi.pkg.system", true).detail("packages", "fd");
    for (reply, expected) in [
        ((true, false), Answer::Allowed),
        ((false, true), Answer::NoAgent),
        ((false, false), Answer::Refused),
    ] {
        let (answer, seen) = ask_system_authority(reply, &question);
        assert_eq!(answer, expected);
        assert_eq!(
            seen,
            [(
                ":1.42".to_owned(),
                "org.rachi.pkg.system".to_owned(),
                HashMap::from([("packages".to_owned(), "fd".to_owned())]),
                1
            )]
        );
    }
}

#[test]
fn without_permission_to_ask_the_flag_is_zero() {
    let question = Question::new(":1.42", "org.rachi.pkg.system", false);
    let (_, seen) = ask_system_authority((false, true), &question);
    assert_eq!(seen[0].3, 0);
}
