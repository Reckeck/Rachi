//! The server side of the socket: peer check, `hello` first, a queue per connection.
//!
//! Every connection has two threads. One reads requests and hands them to
//! the [`Service`]; the other writes what waits in the connection's queue, so
//! a client that does not read never blocks the service or another client.

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::io::{self, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::Duration;

use rachi_agent::AgentError;
use serde_json::Value;

use crate::codec::{self, CodecError};
use crate::topics;
use crate::types::{
    Hello, Kind, Message, PROTOCOL_VERSION, Subscribed, TOPIC_HELLO, TOPIC_SUB, TOPIC_UNSUB,
    Topics, errors,
};

/// How many messages wait for a client that does not read.
pub const DEFAULT_QUEUE: usize = 256;

const DIRECTORY_MODE: u32 = 0o700;
const SOCKET_MODE: u32 = 0o600;
/// How long one write waits for a client that stopped reading before the
/// connection is given up. Only its own writer thread waits.
const WRITE_PATIENCE: Duration = Duration::from_secs(10);
/// A pause after a failed `accept`, which fails at once again when the
/// process has no file descriptor left.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

/// What a daemon answers with.
pub trait Service: Send + Sync + 'static {
    /// The first message of every connection. Its topics are all the service
    /// answers and sends; a request for another one is refused before it
    /// gets here.
    fn hello(&self) -> Hello;

    /// Answers `request` through `reply`, now or later from another thread.
    /// The next request of the same connection waits until this returns, so
    /// long work belongs to a thread of the service: otherwise the client
    /// could not cancel it.
    fn request(&self, request: Request, reply: Reply);

    /// The current state of `topic`, when it is one that sends events;
    /// `None` when nothing can be subscribed to there.
    fn state(&self, topic: &str) -> Option<Value>;
}

/// A request whose topic the service has.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub topic: String,
    pub data: Value,
}

/// The one answer to one request. Dropped without an answer, as by a thread
/// that panicked, it answers `internal.error`: a client never waits in vain.
pub struct Reply {
    answer: Option<(Weak<Connection>, Message)>,
}

impl Reply {
    pub fn send(mut self, result: Result<Value, AgentError>) {
        self.answer_with(result);
    }

    fn answer_with(&mut self, result: Result<Value, AgentError>) {
        let Some((connection, request)) = self.answer.take() else {
            return;
        };
        if let Some(connection) = connection.upgrade() {
            connection.answer(&request, result);
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        self.answer_with(Err(AgentError::internal(
            "the service gave up the request without an answer",
        )));
    }
}

/// What a server allows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// Messages kept for one connection before it is closed with
    /// `ipc.slow_consumer`.
    pub queue: usize,
    /// The only user served.
    pub user: u32,
}

impl Default for Options {
    /// The user this process runs as.
    fn default() -> Self {
        Self {
            queue: DEFAULT_QUEUE,
            user: rustix::process::geteuid().as_raw(),
        }
    }
}

fn locked<Held>(mutex: &Mutex<Held>) -> MutexGuard<'_, Held> {
    // Nothing is left half done under these locks, so a thread that
    // panicked while it held one takes no other thread with it.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What one connection has to send, as whole lines.
#[derive(Default)]
struct Outbox {
    lines: VecDeque<Arc<[u8]>>,
    /// Events that came while the state of a subscription was being read:
    /// they go out after it. `None` when no subscription is under way.
    held: Option<Vec<Arc<[u8]>>>,
    subscribed: BTreeSet<String>,
    /// Nothing is added any more; the writer sends what is left and closes.
    closing: bool,
}

struct Connection {
    stream: UnixStream,
    outbox: Mutex<Outbox>,
    changed: Condvar,
    queue: usize,
}

impl Connection {
    fn new(stream: UnixStream, queue: usize) -> Self {
        Self {
            stream,
            outbox: Mutex::new(Outbox::default()),
            changed: Condvar::new(),
            queue,
        }
    }

    fn push(&self, line: Arc<[u8]>) {
        let mut outbox = locked(&self.outbox);
        if outbox.closing {
            return;
        }
        if outbox.lines.len() >= self.queue {
            self.give_up(&mut outbox);
        } else {
            outbox.lines.push_back(line);
        }
        self.changed.notify_one();
    }

    /// An event of `topic`, when this connection asked for it.
    fn push_event(&self, topic: &str, line: &Arc<[u8]>) {
        let mut outbox = locked(&self.outbox);
        if outbox.closing || !outbox.subscribed.contains(topic) {
            return;
        }
        let waiting = outbox.lines.len() + outbox.held.as_ref().map_or(0, Vec::len);
        if waiting >= self.queue {
            self.give_up(&mut outbox);
        } else if let Some(held) = outbox.held.as_mut() {
            held.push(Arc::clone(line));
        } else {
            outbox.lines.push_back(Arc::clone(line));
        }
        self.changed.notify_one();
    }

    /// The client reads too slowly: what waits is dropped for the error that
    /// says so, and the connection ends with it.
    fn give_up(&self, outbox: &mut Outbox) {
        let error = AgentError::new(
            errors::SLOW_CONSUMER,
            format!("more than {} messages wait to be read", self.queue),
        )
        .detail("queue", self.queue);
        outbox.lines.clear();
        outbox.held = None;
        if let Ok(line) = codec::encode(&Message::farewell(&error)) {
            outbox.lines.push_back(line.into());
        }
        outbox.closing = true;
    }

    fn answer(&self, request: &Message, result: Result<Value, AgentError>) {
        let message = match result {
            Ok(data) => Message::response(request, data),
            Err(error) => Message::refusal(&request.id, &request.topic, &error),
        };
        let line = codec::encode(&message).or_else(|error| {
            // An answer longer than a line may be: the client learns that
            // instead of waiting for it.
            codec::encode(&Message::refusal(&request.id, &request.topic, &error))
        });
        match line {
            Ok(line) => self.push(line.into()),
            // Not even the refusal fits: the id of the request is that long.
            Err(error) => self.farewell(&error),
        }
    }

    /// Ends the connection with an error that answers no request.
    fn farewell(&self, error: &AgentError) {
        if let Ok(line) = codec::encode(&Message::farewell(error)) {
            self.push(line.into());
        }
        self.finish();
    }

    /// Lets the writer send what waits and close.
    fn finish(&self) {
        locked(&self.outbox).closing = true;
        self.changed.notify_one();
    }

    /// Closes at once, whatever waits.
    fn abandon(&self) {
        let mut outbox = locked(&self.outbox);
        outbox.lines.clear();
        outbox.closing = true;
        self.changed.notify_one();
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    /// The writer thread.
    fn write_out(&self) {
        let mut stream = &self.stream;
        loop {
            let line = {
                let mut outbox = locked(&self.outbox);
                loop {
                    if let Some(line) = outbox.lines.pop_front() {
                        break line;
                    }
                    if outbox.closing {
                        let _ = self.stream.shutdown(Shutdown::Both);
                        return;
                    }
                    outbox = self
                        .changed
                        .wait(outbox)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            if stream.write_all(&line).is_err() {
                self.abandon();
                return;
            }
        }
    }
}

struct Hub {
    service: Arc<dyn Service>,
    options: Options,
    connections: Mutex<Vec<Arc<Connection>>>,
    events: AtomicU64,
    stopping: AtomicBool,
}

impl Hub {
    fn event(&self, topic: &str, data: Value) -> Message {
        let number = self.events.fetch_add(1, Ordering::Relaxed);
        Message::event(format!("event-{number}"), topic, data)
    }

    fn publish(&self, topic: &str, data: Value) -> Result<(), AgentError> {
        let line: Arc<[u8]> = codec::encode(&self.event(topic, data))?.into();
        for connection in locked(&self.connections).iter() {
            connection.push_event(topic, &line);
        }
        Ok(())
    }

    fn serve(self: &Arc<Self>, stream: UnixStream) -> io::Result<()> {
        let peer = rustix::net::sockopt::socket_peercred(&stream)?;
        if peer.uid.as_raw() != self.options.user {
            return Ok(());
        }
        stream.set_write_timeout(Some(WRITE_PATIENCE))?;
        let reader = BufReader::new(stream.try_clone()?);
        let connection = Arc::new(Connection::new(stream, self.options.queue));

        let hello = self.service.hello();
        let offered = hello.topics.clone();
        let data = serde_json::to_value(hello).map_err(io::Error::other)?;
        let line = codec::encode(&self.event(TOPIC_HELLO, data)).map_err(io::Error::other)?;
        connection.push(line.into());

        {
            let mut connections = locked(&self.connections);
            if self.stopping.load(Ordering::SeqCst) {
                return Ok(());
            }
            connections.push(Arc::clone(&connection));
        }
        let writing = Arc::clone(&connection);
        let reading = (Arc::clone(self), Arc::clone(&connection));
        let spawned = thread::Builder::new()
            .name("ipc-write".to_owned())
            .spawn(move || writing.write_out())
            .and_then(|_| {
                thread::Builder::new()
                    .name("ipc-read".to_owned())
                    .spawn(move || {
                        let (hub, connection) = reading;
                        hub.read_requests(&connection, reader, &offered);
                        hub.forget(&connection);
                    })
            });
        if spawned.is_err() {
            connection.abandon();
            self.forget(&connection);
        }
        spawned.map(drop)
    }

    fn forget(&self, connection: &Arc<Connection>) {
        locked(&self.connections).retain(|known| !Arc::ptr_eq(known, connection));
    }

    /// The reader thread, until the client closes or breaks the protocol.
    fn read_requests(
        &self,
        connection: &Arc<Connection>,
        mut reader: BufReader<UnixStream>,
        offered: &[String],
    ) {
        loop {
            match codec::read_message(&mut reader) {
                Ok(Some(message)) if message.v != PROTOCOL_VERSION => {
                    connection.farewell(
                        &AgentError::new(
                            errors::INVALID_MESSAGE,
                            format!(
                                "version {} of the protocol is not spoken here, only {PROTOCOL_VERSION}",
                                message.v
                            ),
                        )
                        .detail("reason", "version"),
                    );
                    return;
                }
                Ok(Some(message)) if message.kind == Kind::Request => {
                    self.handle(connection, message, offered);
                }
                Ok(Some(_)) => {}
                // Nobody asks any more: what waits is still sent, an answer
                // that comes later is not.
                Ok(None) => return connection.finish(),
                Err(CodecError::Protocol(error)) => return connection.farewell(&error),
                Err(CodecError::Io(_)) => return connection.abandon(),
            }
        }
    }

    fn handle(&self, connection: &Arc<Connection>, message: Message, offered: &[String]) {
        match message.topic.as_str() {
            TOPIC_SUB => match message.data_as::<Topics>() {
                Ok(wanted) => self.subscribe(connection, &message, &wanted.topics, offered),
                Err(error) => connection.answer(&message, Err(error)),
            },
            TOPIC_UNSUB => {
                let result = message.data_as::<Topics>().map(|unwanted| {
                    locked(&connection.outbox).subscribed.retain(|topic| {
                        !unwanted
                            .topics
                            .iter()
                            .any(|pattern| topics::matches(pattern, topic))
                    });
                    Value::Object(serde_json::Map::new())
                });
                connection.answer(&message, result);
            }
            topic if offered.iter().any(|known| known == topic) => {
                let request = Request {
                    topic: message.topic.clone(),
                    data: message.data.clone(),
                };
                let reply = Reply {
                    answer: Some((Arc::downgrade(connection), message)),
                };
                self.service.request(request, reply);
            }
            topic => {
                let error = unknown_topic(topic);
                connection.answer(&message, Err(error));
            }
        }
    }

    /// Answers with the state of every topic meant and sends their events
    /// after it. The events are asked for before the state is read and held
    /// back meanwhile: an event may repeat what the state already shows, and
    /// none is lost between the two.
    fn subscribe(
        &self,
        connection: &Arc<Connection>,
        request: &Message,
        wanted: &[String],
        offered: &[String],
    ) {
        let candidates: BTreeSet<&String> = offered
            .iter()
            .filter(|topic| wanted.iter().any(|pattern| topics::matches(pattern, topic)))
            .collect();
        let added: Vec<String> = {
            let mut outbox = locked(&connection.outbox);
            if outbox.closing {
                return;
            }
            outbox.held = Some(Vec::new());
            let new = candidates
                .iter()
                .filter(|topic| !outbox.subscribed.contains(**topic))
                .map(|topic| (*topic).clone())
                .collect::<Vec<_>>();
            outbox.subscribed.extend(new.iter().cloned());
            new
        };

        let mut answer = Subscribed::default();
        for topic in candidates {
            if let Some(state) = self.service.state(topic) {
                answer.state.insert(topic.clone(), state);
            }
        }
        answer.errors = wanted
            .iter()
            .filter(|pattern| {
                !answer
                    .state
                    .keys()
                    .any(|topic| topics::matches(pattern, topic))
            })
            .map(|pattern| unknown_topic(pattern).envelope().error)
            .collect();

        {
            let mut outbox = locked(&connection.outbox);
            for topic in added {
                if !answer.state.contains_key(&topic) {
                    outbox.subscribed.remove(&topic);
                }
            }
        }
        let data = serde_json::to_value(answer).map_err(AgentError::internal);
        connection.answer(request, data);

        let mut outbox = locked(&connection.outbox);
        let held = outbox.held.take().unwrap_or_default();
        if !outbox.closing {
            outbox.lines.extend(held);
        }
        connection.changed.notify_one();
    }
}

fn unknown_topic(topic: &str) -> AgentError {
    AgentError::new(
        errors::UNKNOWN_TOPIC,
        format!("the service has no topic `{topic}`"),
    )
    .detail("topic", topic)
}

/// Sends the events of a service; every clone sends to the same clients.
#[derive(Clone)]
pub struct Publisher {
    hub: Weak<Hub>,
}

impl Publisher {
    /// Sends `data` to whoever subscribed to `topic`. Never waits for a
    /// client. Refuses with `ipc.frame_too_large` what does not fit a line.
    pub fn publish(&self, topic: &str, data: Value) -> Result<(), AgentError> {
        self.hub
            .upgrade()
            .map_or(Ok(()), |hub| hub.publish(topic, data))
    }
}

/// Looks after a [`Server`] from another thread: ends [`Server::run`] and
/// tells whether anybody is connected.
#[derive(Clone)]
pub struct Stopper {
    hub: Weak<Hub>,
    listener: Arc<UnixListener>,
}

impl Stopper {
    /// How many clients are connected now.
    pub fn connections(&self) -> usize {
        self.hub
            .upgrade()
            .map_or(0, |hub| locked(&hub.connections).len())
    }

    pub fn stop(&self) {
        if let Some(hub) = self.hub.upgrade() {
            hub.stopping.store(true, Ordering::SeqCst);
        }
        // Wakes the thread that waits in `accept`.
        let _ = rustix::net::shutdown(&*self.listener, rustix::net::Shutdown::Both);
    }
}

/// A service on its socket. Dropping it closes every connection and removes
/// the socket it made.
pub struct Server {
    hub: Arc<Hub>,
    listener: Arc<UnixListener>,
    path: Option<PathBuf>,
}

impl Server {
    /// Makes the socket at `path`, for this user only. A socket that a
    /// daemon left when it died is replaced; `AddrInUse` when one answers
    /// there.
    pub fn bind(path: &Path, service: Arc<dyn Service>, options: Options) -> io::Result<Self> {
        if let Some(directory) = path.parent() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(DIRECTORY_MODE)
                .create(directory)?;
        }
        remove_dead_socket(path)?;
        let listener = UnixListener::bind(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(SOCKET_MODE))?;
        let mut server = Self::on(listener, service, options);
        server.path = Some(path.to_owned());
        Ok(server)
    }

    /// Serves on a socket somebody else made and removes.
    pub fn on(listener: UnixListener, service: Arc<dyn Service>, options: Options) -> Self {
        Self {
            hub: Arc::new(Hub {
                service,
                options,
                connections: Mutex::default(),
                events: AtomicU64::new(1),
                stopping: AtomicBool::new(false),
            }),
            listener: Arc::new(listener),
            path: None,
        }
    }

    pub fn publisher(&self) -> Publisher {
        Publisher {
            hub: Arc::downgrade(&self.hub),
        }
    }

    pub fn stopper(&self) -> Stopper {
        Stopper {
            hub: Arc::downgrade(&self.hub),
            listener: Arc::clone(&self.listener),
        }
    }

    /// Accepts connections until [`Stopper::stop`].
    pub fn run(&self) {
        while !self.hub.stopping.load(Ordering::SeqCst) {
            // One client that cannot be served is no reason to stop.
            let served = self
                .listener
                .accept()
                .and_then(|(stream, _)| self.hub.serve(stream));
            if served.is_err() && !self.hub.stopping.load(Ordering::SeqCst) {
                thread::sleep(ACCEPT_PAUSE);
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.hub.stopping.store(true, Ordering::SeqCst);
        for connection in locked(&self.hub.connections).drain(..) {
            connection.abandon();
        }
        if let Some(path) = &self.path {
            let _ = fs::remove_file(path);
        }
    }
}

fn remove_dead_socket(path: &Path) -> io::Result<()> {
    let found = match fs::symlink_metadata(path) {
        Ok(found) => found,
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(cause) => return Err(cause),
    };
    if !found.file_type().is_socket() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "something that is not a socket is in its place",
        ));
    }
    match UnixStream::connect(path) {
        Err(cause) if cause.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(path),
        Err(cause) => Err(cause),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "another daemon answers on this socket",
        )),
    }
}
