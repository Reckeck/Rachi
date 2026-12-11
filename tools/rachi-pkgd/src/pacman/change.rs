//! The changing commands of `pacman`: command lines, progress from the
//! lines it prints, the verdict after a failure, and what a failure is.
//!
//! Commands run only through [`Host::follow`] and [`Host::query`]. The
//! signature and network texts are from knowledge of pacman; every other
//! text is in the recordings under `tests/fixtures/pacman`.

use rachi_agent::AgentError;
use rachi_host::{Host, HostError, Output, Watch};
use rachi_pkg_core::errors::{BUSY, DB_STALE};
use rachi_pkg_core::types::{Phase, Progress};

use super::query::{
    self, BACKEND, DatabaseProblem, check_name, command, database_check_command, explicit_command,
    failed, fixed, installed_command, parse_database_check, parse_installed, parse_names,
    unknown_name,
};

/// `-S --needed --noconfirm`: the names are installed unless they are.
pub fn install_command(names: &[&str]) -> Result<Vec<String>, AgentError> {
    command(&["-S", "--needed", "--noconfirm"], &at_least_one(names)?)
}

/// `-D --asexplicit`: the names count as asked for, not as dependencies.
/// `-S --needed` leaves an installed dependency a dependency: it would not
/// be among the packages a person asked for and would go with its last user.
pub fn mark_command(names: &[&str]) -> Result<Vec<String>, AgentError> {
    command(&["-D", "--asexplicit"], &at_least_one(names)?)
}

/// `-Rs --noconfirm`: the names and the dependencies nothing else needs.
pub fn remove_command(names: &[&str]) -> Result<Vec<String>, AgentError> {
    command(&["-Rs", "--noconfirm"], &at_least_one(names)?)
}

/// `-Syu --noconfirm`: synchronise and upgrade the whole system.
pub fn update_command() -> Vec<String> {
    fixed(&["-Syu", "--noconfirm"])
}

/// `-U --noconfirm`: package files, by absolute path.
pub fn install_files_command(paths: &[&str]) -> Result<Vec<String>, AgentError> {
    for path in paths {
        let well_formed = path.starts_with('/')
            && !path.contains(['\n', '\0'])
            && path
                .rsplit('/')
                .next()
                .is_some_and(|file| file.contains(".pkg.tar."));
        if !well_formed {
            return Err(AgentError::invalid_input(format!(
                "`{path}` is not the absolute path of a *.pkg.tar.* file"
            ))
            .detail("value", *path));
        }
    }
    let mut line = fixed(&["-U", "--noconfirm"]);
    line.push("--".to_owned());
    line.extend(at_least_one(paths)?.iter().map(|path| (*path).to_owned()));
    Ok(line)
}

fn at_least_one<'names>(names: &[&'names str]) -> Result<Vec<&'names str>, AgentError> {
    if names.is_empty() {
        return Err(AgentError::invalid_input("nothing is named"));
    }
    Ok(names.to_vec())
}

/// Refuses a `pacman.conf` without `CheckSpace` in `[options]`: with a full
/// disk a package would be recorded as installed with damaged files.
pub fn settings_refusal(pacman_conf: &str) -> Option<AgentError> {
    let mut section = "";
    for raw in pacman_conf.lines() {
        let line = raw.split('#').next().unwrap_or_default().trim();
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            section = name;
        } else if section == "options" && line == "CheckSpace" {
            return None;
        }
    }
    Some(failed(
        "CheckSpace is not enabled in the [options] section of pacman.conf: on a full disk a \
         package would be recorded as installed with damaged files. Add the line `CheckSpace` \
         to [options] and try again"
            .to_owned(),
    ))
}

// ---- progress ----

/// Turns the lines of a change into [`Progress`] steps.
#[derive(Debug, Default)]
pub struct ProgressParser {
    total: Option<u64>,
    done: u64,
}

impl ProgressParser {
    /// `total` is the number of packages when a plan is known.
    pub fn new(total: Option<u64>) -> Self {
        Self { total, done: 0 }
    }

    /// The step a line stands for; `None` for a line that is only text.
    pub fn feed(&mut self, raw: &str) -> Option<Progress> {
        let line = without_escapes(raw);
        let line = line.trim();
        if let Some(count) = packages_count(line) {
            self.total.get_or_insert(count);
            return Some(self.counted(Progress::of(Phase::Resolve)));
        }
        if let Some((phase, package)) = package_step(line) {
            self.done += 1;
            let step = Progress::of(phase).package(package);
            return Some(self.counted(step));
        }
        if let Some(file) = line.strip_suffix(" downloading...") {
            let package = package_of_file(file).unwrap_or(file);
            return Some(Progress::of(Phase::Download).package(package));
        }
        phase_of_line(line).map(Progress::of)
    }

    fn counted(&self, mut step: Progress) -> Progress {
        step.done = Some(self.done);
        step.total = self.total;
        step
    }
}

fn phase_of_line(line: &str) -> Option<Phase> {
    match line {
        "resolving dependencies..."
        | "looking for conflicting packages..."
        | "checking dependencies..." => Some(Phase::Resolve),
        ":: Retrieving packages..." | ":: Synchronizing package databases..." => {
            Some(Phase::Download)
        }
        "checking keyring..."
        | "checking package integrity..."
        | "loading package files..."
        | "checking for file conflicts..."
        | "checking available disk space..."
        | ":: Processing package changes..." => Some(Phase::Install),
        ":: Running pre-transaction hooks..." | ":: Running post-transaction hooks..." => {
            Some(Phase::Configure)
        }
        _ => None,
    }
}

fn packages_count(line: &str) -> Option<u64> {
    let rest = line.strip_prefix("Packages (")?;
    rest.split_once(')')?.0.parse().ok()
}

/// `installing x...`, `(2/5) upgrading x...`: the phase and the package.
fn package_step(line: &str) -> Option<(Phase, &str)> {
    let line = match line.strip_prefix('(') {
        Some(rest) => rest.split_once(") ")?.1,
        None => line,
    };
    let (verb, rest) = line.split_once(' ')?;
    let package = rest.strip_suffix("...")?;
    let phase = match verb {
        "installing" | "upgrading" | "reinstalling" | "downgrading" => Phase::Install,
        "removing" => Phase::Remove,
        _ => return None,
    };
    (check_name(package).is_ok()).then_some((phase, package))
}

fn without_escapes(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    let mut symbols = text.chars();
    while let Some(symbol) = symbols.next() {
        if symbol != '\u{1b}' {
            clean.push(symbol);
        } else if symbols.next() == Some('[') {
            for end in symbols.by_ref() {
                if ('@'..='~').contains(&end) {
                    break;
                }
            }
        }
    }
    clean
}

/// A [`Watch`] that gives every step of the progress to a function and asks
/// another whether to stop.
pub struct ProgressWatch<'sinks> {
    parser: ProgressParser,
    sink: &'sinks mut dyn FnMut(Progress),
    stop: &'sinks dyn Fn() -> bool,
}

impl<'sinks> ProgressWatch<'sinks> {
    pub fn new(
        total: Option<u64>,
        sink: &'sinks mut dyn FnMut(Progress),
        stop: &'sinks dyn Fn() -> bool,
    ) -> Self {
        Self {
            parser: ProgressParser::new(total),
            sink,
            stop,
        }
    }
}

impl Watch for ProgressWatch<'_> {
    fn line(&mut self, line: &str) {
        if let Some(step) = self.parser.feed(line) {
            (self.sink)(step);
        }
    }

    fn cancelled(&self) -> bool {
        (self.stop)()
    }
}

// ---- failures ----

/// What a failed change turned out to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    Busy,
    NotFound,
    DatabaseStale,
    FileConflict,
    MissingDependency,
    NoSpace,
    HookRefused,
    Signature,
    Network,
    NotRoot,
    Cancelled,
    Unknown,
}

/// A failed command, told apart, and the error to answer with: there is no
/// id of its own for most kinds, so they are `pkg.failed` with the text of
/// the tool in `reason`.
#[derive(Clone, Debug, PartialEq)]
pub struct Classified {
    pub kind: FailureKind,
    pub error: AgentError,
}

/// Reads both streams of a failed change.
pub fn classify(output: &Output) -> Classified {
    let text = both_streams(output);
    let kind = kind_of(&text);
    let error = match kind {
        FailureKind::Busy => AgentError::new(BUSY, format!("the database is locked: {text}")),
        FailureKind::NotFound => query::failure(output),
        FailureKind::DatabaseStale => stale(&text),
        _ => failed(text),
    };
    Classified { kind, error }
}

fn both_streams(output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    [stdout.trim(), stderr.trim()]
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\n")
}

fn kind_of(text: &str) -> FailureKind {
    let has = |needle: &str| text.contains(needle);
    if has("unable to lock database") || has("could not lock database") {
        FailureKind::Busy
    } else if text.lines().any(|line| unknown_name(line).is_some()) {
        FailureKind::NotFound
    } else if has("unless you are root") {
        FailureKind::NotRoot
    } else if has("conflicting files") || has("exists in filesystem") {
        FailureKind::FileConflict
    } else if has("unable to satisfy dependency")
        || has("cannot resolve \"")
        || has("could not satisfy dependencies")
    {
        FailureKind::MissingDependency
    } else if has("not enough free disk space")
        || has("too full")
        || has("(Write failed)")
        || has("Failure writing output")
    {
        FailureKind::NoSpace
    } else if has("failed to run transaction hooks") || has("command failed to execute correctly") {
        FailureKind::HookRefused
    } else if has("signature") || has("invalid or corrupted package") || has("PGP") {
        FailureKind::Signature
    } else if has("failed retrieving file")
        && (has("404") || has("Could not open file") || has("not found"))
    {
        FailureKind::DatabaseStale
    } else if has("Could not resolve host")
        || has("Failed to connect")
        || has("Connection timed out")
        || has("failed retrieving file")
    {
        FailureKind::Network
    } else {
        FailureKind::Unknown
    }
}

fn stale(text: &str) -> AgentError {
    let file = text
        .split("failed retrieving file '")
        .nth(1)
        .and_then(|rest| rest.split('\'').next());
    let error = AgentError::new(
        DB_STALE,
        format!(
            "the mirror no longer has a file the database lists; update the database first: {text}"
        ),
    )
    .detail("backend", BACKEND);
    match file.and_then(package_of_file) {
        Some(name) => error.detail("package", name),
        None => error,
    }
}

/// `big-1.0-1-any.pkg.tar.zst` is the package `big`.
fn package_of_file(file: &str) -> Option<&str> {
    let stem = file.split(".pkg.tar").next()?;
    let mut parts = stem.rsplitn(4, '-');
    parts.nth(2)?;
    parts.next()
}

// ---- the verdict ----

/// The packages and the database problems at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    packages: Vec<(String, String)>,
    /// The packages asked for, not installed as a dependency.
    explicit: Vec<String>,
    problems: Vec<DatabaseProblem>,
}

impl State {
    /// Whether exactly this version is installed.
    pub fn has(&self, name: &str, version: &str) -> bool {
        self.packages
            .iter()
            .any(|(known, installed)| known == name && installed == version)
    }

    /// Those of `names` that are installed as a dependency only.
    pub fn not_asked_for<'names>(&self, names: &[&'names str]) -> Vec<&'names str> {
        names
            .iter()
            .copied()
            .filter(|name| {
                self.packages.iter().any(|(known, _)| known == name)
                    && !self.explicit.iter().any(|known| known == name)
            })
            .collect()
    }
}

/// Whether a change left the system as it was: the same list of packages,
/// asked for or not as before, and no problem in `-Dk` that was not there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    NothingChanged,
    Changed { what: String },
}

/// `-Q`, `-Qqe` and `-Dk` through the host.
pub fn observe<H: Host + ?Sized>(host: &mut H) -> Result<State, AgentError> {
    let listed = ask(host, &installed_command(&[])?)?;
    let explicit = ask(host, &explicit_command())?;
    let checked = ask(host, &database_check_command())?;
    let mut packages: Vec<(String, String)> = parse_installed(&listed)?
        .into_iter()
        .map(|info| (info.name, info.version.unwrap_or_default()))
        .collect();
    packages.sort();
    Ok(State {
        packages,
        explicit: parse_names(&explicit)?,
        problems: parse_database_check(&checked)?,
    })
}

/// Compares what was seen before a change with what is seen after it.
pub fn verdict(before: &State, after: &State) -> Verdict {
    let mut what = Vec::new();
    for (name, version) in &after.packages {
        match before.packages.iter().find(|(known, _)| known == name) {
            None => what.push(format!("{name} {version} was added")),
            Some((_, was)) if was != version => what.push(format!("{name} {was} became {version}")),
            Some(_) => {
                let asked_for = |state: &State| state.explicit.contains(name);
                match (asked_for(before), asked_for(after)) {
                    (false, true) => what.push(format!("{name} was marked as asked for")),
                    (true, false) => what.push(format!("{name} was marked as a dependency")),
                    _ => {}
                }
            }
        }
    }
    for (name, version) in &before.packages {
        if !after.packages.iter().any(|(known, _)| known == name) {
            what.push(format!("{name} {version} was removed"));
        }
    }
    let new_problems: Vec<&DatabaseProblem> = after
        .problems
        .iter()
        .filter(|problem| !before.problems.contains(problem))
        .collect();
    if !new_problems.is_empty() {
        what.push(format!(
            "the package database has new problems: {new_problems:?}"
        ));
    }
    if what.is_empty() {
        Verdict::NothingChanged
    } else {
        Verdict::Changed {
            what: what.join("; "),
        }
    }
}

/// A change that went through. `verdict` says what it did: an upgrade with
/// nothing to upgrade succeeds and changes nothing.
#[derive(Clone, Debug)]
pub struct Done {
    pub output: Output,
    pub verdict: Verdict,
}

/// A change that did not, and what it left behind.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub kind: FailureKind,
    /// Complete for the one who asked, `changed` included.
    pub error: AgentError,
    pub verdict: Verdict,
}

impl Failure {
    /// Whatever the error was, one that left changes behind is `pkg.failed`
    /// with `changed`: no other id can say it.
    fn new(classified: Classified, verdict: Verdict) -> Self {
        let Classified { kind, error } = classified;
        let error = match &verdict {
            Verdict::NothingChanged => error,
            Verdict::Changed { what } => {
                let said = error
                    .details()
                    .get("reason")
                    .and_then(|reason| reason.as_str())
                    .unwrap_or(error.message());
                failed(format!("{said}\nleft behind: {what}")).detail("changed", true)
            }
        };
        Self {
            kind,
            error,
            verdict,
        }
    }

    /// Refused or failed before the command could change anything.
    fn before_it(error: AgentError) -> Self {
        Self {
            kind: FailureKind::Unknown,
            error,
            verdict: Verdict::NothingChanged,
        }
    }
}

pub type Change = Result<Done, Box<Failure>>;

// ---- running ----

/// Installs the names and marks those that were there as dependencies as
/// asked for.
pub fn install<H: Host + ?Sized>(host: &mut H, names: &[&str], watch: &mut dyn Watch) -> Change {
    change(host, install_command(names), names, watch)
}

pub fn remove<H: Host + ?Sized>(host: &mut H, names: &[&str], watch: &mut dyn Watch) -> Change {
    change(host, remove_command(names), &[], watch)
}

pub fn update<H: Host + ?Sized>(host: &mut H, watch: &mut dyn Watch) -> Change {
    change(host, Ok(update_command()), &[], watch)
}

pub fn install_files<H: Host + ?Sized>(
    host: &mut H,
    paths: &[&str],
    watch: &mut dyn Watch,
) -> Change {
    change(host, install_files_command(paths), &[], watch)
}

/// Observes, runs the command watched and observes again. A cancelled
/// command is a failure whatever its status: pacman finishes the package it
/// is at, leaves the others and exits with 0.
fn change<H: Host + ?Sized>(
    host: &mut H,
    argv: Result<Vec<String>, AgentError>,
    asked_for: &[&str],
    watch: &mut dyn Watch,
) -> Change {
    let argv = argv.map_err(|error| Box::new(Failure::before_it(error)))?;
    let before = observe(host).map_err(|error| Box::new(Failure::before_it(error)))?;
    let result = run_watched(host, &argv, watch)
        .and_then(|output| mark(host, asked_for, watch).map(|()| output));
    let verdict = match observe(host) {
        Ok(after) => verdict(&before, &after),
        Err(error) => Verdict::Changed {
            what: format!(
                "the state could not be read afterwards: {}",
                error.message()
            ),
        },
    };
    match result {
        Ok(output) => Ok(Done { output, verdict }),
        Err(classified) => Err(Box::new(Failure::new(classified, verdict))),
    }
}

fn run_watched<H: Host + ?Sized>(
    host: &mut H,
    argv: &[String],
    watch: &mut dyn Watch,
) -> Result<Output, Classified> {
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    match host.follow(&words, watch) {
        Ok(_) if watch.cancelled() => Err(Classified {
            kind: FailureKind::Cancelled,
            error: failed("cancelled".to_owned()),
        }),
        Ok(output) if output.success() => Ok(output),
        Ok(output) => Err(classify(&output)),
        Err(error) => Err(unknown(host_failure(error))),
    }
}

fn mark<H: Host + ?Sized>(
    host: &mut H,
    names: &[&str],
    watch: &mut dyn Watch,
) -> Result<(), Classified> {
    if names.is_empty() {
        return Ok(());
    }
    let installed = observe(host).map_err(unknown)?;
    let names = installed.not_asked_for(names);
    if names.is_empty() {
        return Ok(());
    }
    run_watched(host, &mark_command(&names).map_err(unknown)?, watch).map(|_| ())
}

fn unknown(error: AgentError) -> Classified {
    Classified {
        kind: FailureKind::Unknown,
        error,
    }
}

fn ask<H: Host + ?Sized>(host: &mut H, argv: &[String]) -> Result<Output, AgentError> {
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    host.query(&words).map_err(host_failure)
}

fn host_failure(error: HostError) -> AgentError {
    failed(format!("{}: {}", error.operation(), error.cause()))
}
