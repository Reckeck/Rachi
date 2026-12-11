//! A model of a machine that records what was changed on it.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::follow::replay;
use crate::{FileLock, Host, HostError, Output, Result, Watch, command_line};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    File { content: Vec<u8>, mode: u32 },
    Directory,
}

/// The files of the fake machine. A directory is there when it was made or
/// when something lies under it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FakeTree {
    entries: BTreeMap<PathBuf, Entry>,
}

impl FakeTree {
    pub fn file(&self, path: &Path) -> Option<&[u8]> {
        match self.entries.get(path) {
            Some(Entry::File { content, .. }) => Some(content),
            _ => None,
        }
    }

    pub fn mode(&self, path: &Path) -> Option<u32> {
        match self.entries.get(path) {
            Some(Entry::File { mode, .. }) => Some(*mode),
            _ => None,
        }
    }

    pub fn exists(&self, path: &Path) -> bool {
        self.entries.keys().any(|known| known.starts_with(path))
    }

    pub fn is_dir(&self, path: &Path) -> bool {
        self.exists(path) && self.file(path).is_none()
    }

    /// The names directly under a directory, sorted.
    pub fn names_in(&self, directory: &Path) -> Vec<String> {
        let names: BTreeSet<String> = self
            .entries
            .keys()
            .filter_map(|known| known.strip_prefix(directory).ok())
            .filter_map(|below| below.components().next())
            .map(|name| name.as_os_str().to_string_lossy().into_owned())
            .collect();
        names.into_iter().collect()
    }

    /// Every file and every directory that was made, in path order.
    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.entries.keys().map(PathBuf::as_path)
    }

    pub fn put_file(&mut self, path: impl Into<PathBuf>, content: impl Into<Vec<u8>>, mode: u32) {
        let entry = Entry::File {
            content: content.into(),
            mode,
        };
        self.entries.insert(path.into(), entry);
    }

    pub fn put_dir(&mut self, path: impl Into<PathBuf>) {
        self.entries.entry(path.into()).or_insert(Entry::Directory);
    }

    /// Removes a file, or a directory with everything under it.
    pub fn remove(&mut self, path: &Path) {
        self.entries.retain(|known, _| !known.starts_with(path));
    }

    fn take(&mut self, root: &Path) -> Vec<(PathBuf, Entry)> {
        let inside: Vec<PathBuf> = self
            .entries
            .keys()
            .filter(|known| known.starts_with(root))
            .cloned()
            .collect();
        let mut taken = Vec::new();
        for known in inside {
            if let Some(entry) = self.entries.remove(&known) {
                let below = known
                    .strip_prefix(root)
                    .expect("the path was selected by this prefix")
                    .to_path_buf();
                taken.push((below, entry));
            }
        }
        taken
    }

    fn plant(&mut self, root: &Path, taken: Vec<(PathBuf, Entry)>) {
        if taken.is_empty() {
            self.put_dir(root);
        }
        for (below, entry) in taken {
            let path = if below.as_os_str().is_empty() {
                root.to_path_buf()
            } else {
                root.join(below)
            };
            self.entries.insert(path, entry);
        }
    }

    /// As `rename(2)`: a file replaces a file, a directory only an empty one.
    pub fn rename(&mut self, from: &Path, to: &Path) -> std::result::Result<(), String> {
        if !self.exists(from) {
            return Err(format!("no such file or directory: {}", from.display()));
        }
        if self.is_dir(to)
            && self
                .entries
                .keys()
                .any(|known| known != to && known.starts_with(to))
        {
            return Err(format!("directory not empty: {}", to.display()));
        }
        if self.exists(to) && self.is_dir(from) != self.is_dir(to) {
            return Err(format!(
                "a file and a directory cannot replace each other: {}",
                to.display()
            ));
        }
        self.remove(to);
        let taken = self.take(from);
        self.plant(to, taken);
        Ok(())
    }

    /// As `renameat2(RENAME_EXCHANGE)`: both names must be there.
    pub fn exchange(&mut self, first: &Path, second: &Path) -> std::result::Result<(), String> {
        for name in [first, second] {
            if !self.exists(name) {
                return Err(format!("no such file or directory: {}", name.display()));
            }
        }
        let (first_content, second_content) = (self.take(first), self.take(second));
        self.plant(first, second_content);
        self.plant(second, first_content);
        Ok(())
    }
}

/// What a command does to the fake machine and prints; `None` leaves the
/// command to the scripted replies.
pub type Handler = Box<dyn FnMut(&mut FakeTree, &[&str], Option<&[u8]>) -> Option<Output>>;

struct Machine {
    tree: FakeTree,
    replies: Vec<(String, Output)>,
    handler: Option<Handler>,
    transcript: Vec<String>,
    fail_on: Option<String>,
    fail_at: Option<usize>,
    uid: u32,
    boot_id: String,
    locked: BTreeSet<PathBuf>,
    root_only: BTreeSet<PathBuf>,
}

struct HeldLock {
    machine: Rc<RefCell<Machine>>,
    path: PathBuf,
}

impl Drop for HeldLock {
    fn drop(&mut self) {
        if let Ok(mut machine) = self.machine.try_borrow_mut() {
            machine.locked.remove(&self.path);
        }
    }
}

impl Machine {
    fn allowed(&self, operation: &str, path: &Path) -> Result<()> {
        if self.uid != 0 && self.root_only.iter().any(|kept| path.starts_with(kept)) {
            return Err(HostError::denied(
                format!("{operation}: {}", path.display()),
                "permission denied",
            ));
        }
        Ok(())
    }

    fn interrupt(&mut self, line: &str) -> Result<()> {
        if self.fail_at == Some(self.transcript.len()) {
            self.fail_at = None;
            return Err(HostError::new(line, "injected failure"));
        }
        if let Some(prefix) = &self.fail_on
            && line.starts_with(prefix.as_str())
        {
            self.fail_on = None;
            return Err(HostError::new(line, "injected failure"));
        }
        Ok(())
    }

    fn change(
        &mut self,
        line: String,
        apply: impl FnOnce(&mut FakeTree) -> std::result::Result<(), String>,
    ) -> Result<()> {
        self.interrupt(&line)?;
        apply(&mut self.tree).map_err(|cause| HostError::new(line.clone(), cause))?;
        self.transcript.push(line);
        Ok(())
    }

    fn answer(&mut self, argv: &[&str], stdin: Option<&[u8]>) -> Option<Output> {
        if let Some(handler) = self.handler.as_mut()
            && let Some(output) = handler(&mut self.tree, argv, stdin)
        {
            return Some(output);
        }
        let line = command_line(argv);
        self.replies
            .iter()
            .rev()
            .find(|(prefix, _)| line.starts_with(prefix.as_str()))
            .map(|(_, output)| output.clone())
    }
}

/// A machine in memory. Every call that changes it adds a line to the
/// transcript; calls that only read do not. A clone is a second handle to the
/// same machine, so a test keeps one to look at after giving the other away.
#[derive(Clone)]
pub struct FakeHost {
    machine: Rc<RefCell<Machine>>,
}

impl Default for FakeHost {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeHost {
    /// An empty machine, run by root, in its first boot.
    pub fn new() -> Self {
        Self {
            machine: Rc::new(RefCell::new(Machine {
                tree: FakeTree::default(),
                replies: Vec::new(),
                handler: None,
                transcript: Vec::new(),
                fail_on: None,
                fail_at: None,
                uid: 0,
                boot_id: "boot-0001".to_owned(),
                locked: BTreeSet::new(),
                root_only: BTreeSet::new(),
            })),
        }
    }

    pub fn with_file(self, path: impl Into<PathBuf>, content: impl Into<Vec<u8>>) -> Self {
        self.tree_mut(|tree| tree.put_file(path, content, 0o644));
        self
    }

    pub fn with_dir(self, path: impl Into<PathBuf>) -> Self {
        self.tree_mut(|tree| tree.put_dir(path));
        self
    }

    /// The answer to every command whose line starts with `prefix`; of two
    /// matching replies the one given later wins.
    pub fn with_reply(self, prefix: &str, output: Output) -> Self {
        self.reply(prefix, output);
        self
    }

    pub fn reply(&self, prefix: &str, output: Output) {
        let mut machine = self.machine.borrow_mut();
        machine.replies.push((prefix.to_owned(), output));
    }

    /// Commands go to `handler` first: this is how a model of a tool is put
    /// on the machine.
    pub fn handle(&self, handler: Handler) {
        self.machine.borrow_mut().handler = Some(handler);
    }

    /// The next changing call whose transcript line starts with `prefix`
    /// fails and changes nothing; the calls after it work again. This is a
    /// power cut just before that call.
    pub fn fail_on(&self, prefix: &str) {
        self.machine.borrow_mut().fail_on = Some(prefix.to_owned());
    }

    /// The changing call that would be line `position` of the transcript,
    /// counted from 0, fails and changes nothing; the calls after it work
    /// again. Unlike `fail_on` it tells two calls with the same line apart.
    pub fn fail_at(&self, position: usize) {
        self.machine.borrow_mut().fail_at = Some(position);
    }

    pub fn set_effective_uid(&self, uid: u32) {
        self.machine.borrow_mut().uid = uid;
    }

    /// Only root may list this directory, and read or look for anything
    /// under it.
    pub fn set_root_only(&self, path: impl Into<PathBuf>) {
        self.machine.borrow_mut().root_only.insert(path.into());
    }

    /// A reboot, as far as the boot id tells.
    pub fn set_boot_id(&self, boot_id: &str) {
        self.machine.borrow_mut().boot_id = boot_id.to_owned();
    }

    /// The changing calls so far, one line each, in order.
    pub fn transcript(&self) -> Vec<String> {
        self.machine.borrow().transcript.clone()
    }

    /// A copy of the files as they are now.
    pub fn tree(&self) -> FakeTree {
        self.machine.borrow().tree.clone()
    }

    /// Changes the files behind the transcript's back, as the world outside
    /// rachi does.
    pub fn tree_mut<Changed>(&self, change: impl FnOnce(&mut FakeTree) -> Changed) -> Changed {
        change(&mut self.machine.borrow_mut().tree)
    }

    pub fn file(&self, path: impl AsRef<Path>) -> Option<Vec<u8>> {
        let machine = self.machine.borrow();
        machine.tree.file(path.as_ref()).map(<[u8]>::to_vec)
    }
}

impl Host for FakeHost {
    fn run(&mut self, argv: &[&str], stdin: Option<&[u8]>) -> Result<Output> {
        let mut line = format!("run: {}", command_line(argv));
        if let Some(input) = stdin {
            line.push_str(&format!(" <<< {} bytes", input.len()));
        }
        let mut machine = self.machine.borrow_mut();
        machine.interrupt(&line)?;
        let output = machine.answer(argv, stdin).unwrap_or_default();
        machine.transcript.push(line);
        Ok(output)
    }

    fn follow(&mut self, argv: &[&str], watch: &mut dyn Watch) -> Result<Output> {
        let output = self.run(argv, None)?;
        replay(&output, watch);
        if watch.cancelled() {
            let line = format!("interrupt: {}", command_line(argv));
            self.machine.borrow_mut().transcript.push(line);
        }
        Ok(output)
    }

    fn query(&mut self, argv: &[&str]) -> Result<Output> {
        let mut machine = self.machine.borrow_mut();
        machine.answer(argv, None).ok_or_else(|| {
            HostError::new(
                format!("query: {}", command_line(argv)),
                "the fake has no reply for this command",
            )
        })
    }

    fn read(&mut self, path: &Path) -> Result<Option<Vec<u8>>> {
        let machine = self.machine.borrow();
        machine.allowed("read", path)?;
        if machine.tree.is_dir(path) {
            return Err(HostError::new(
                format!("read: {}", path.display()),
                "is a directory",
            ));
        }
        Ok(machine.tree.file(path).map(<[u8]>::to_vec))
    }

    fn exists(&mut self, path: &Path) -> Result<bool> {
        let machine = self.machine.borrow();
        machine.allowed("stat", path)?;
        Ok(machine.tree.exists(path))
    }

    fn list(&mut self, path: &Path) -> Result<Option<Vec<String>>> {
        let machine = self.machine.borrow();
        machine.allowed("list", path)?;
        if machine.tree.file(path).is_some() {
            return Err(HostError::new(
                format!("list: {}", path.display()),
                "not a directory",
            ));
        }
        if !machine.tree.exists(path) {
            return Ok(None);
        }
        Ok(Some(machine.tree.names_in(path)))
    }

    fn lock(&mut self, path: &Path) -> Result<Option<FileLock>> {
        if !self.machine.borrow_mut().locked.insert(path.to_path_buf()) {
            return Ok(None);
        }
        Ok(Some(FileLock::holding(HeldLock {
            machine: Rc::clone(&self.machine),
            path: path.to_path_buf(),
        })))
    }

    fn write_atomic(&mut self, path: &Path, content: &[u8], mode: u32) -> Result<()> {
        let line = format!(
            "write: {} mode {mode:o}, {} bytes",
            path.display(),
            content.len()
        );
        self.machine.borrow_mut().change(line, |tree| {
            if tree.is_dir(path) {
                return Err("is a directory".to_owned());
            }
            tree.put_file(path, content, mode);
            Ok(())
        })
    }

    fn create_dir(&mut self, path: &Path) -> Result<()> {
        let line = format!("mkdir: {}", path.display());
        self.machine.borrow_mut().change(line, |tree| {
            if tree.file(path).is_some() {
                return Err("a file is in the way".to_owned());
            }
            tree.put_dir(path);
            Ok(())
        })
    }

    fn remove(&mut self, path: &Path) -> Result<()> {
        let line = format!("remove: {}", path.display());
        self.machine.borrow_mut().change(line, |tree| {
            if tree.is_dir(path) {
                return Err("is a directory".to_owned());
            }
            tree.remove(path);
            Ok(())
        })
    }

    fn rename(&mut self, from: &Path, to: &Path) -> Result<()> {
        let line = format!("rename: {} -> {}", from.display(), to.display());
        let mut machine = self.machine.borrow_mut();
        machine.change(line, |tree| tree.rename(from, to))
    }

    fn exchange(&mut self, first: &Path, second: &Path) -> Result<()> {
        let line = format!("exchange: {} <-> {}", first.display(), second.display());
        let mut machine = self.machine.borrow_mut();
        machine.change(line, |tree| tree.exchange(first, second))
    }

    fn sync(&mut self, path: &Path) -> Result<()> {
        let line = format!("sync: {}", path.display());
        self.machine.borrow_mut().change(line, |tree| {
            if tree.exists(path) {
                Ok(())
            } else {
                Err("no such file or directory".to_owned())
            }
        })
    }

    fn effective_uid(&self) -> u32 {
        self.machine.borrow().uid
    }

    fn boot_id(&mut self) -> Result<String> {
        Ok(self.machine.borrow().boot_id.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(text: &str) -> &Path {
        Path::new(text)
    }

    #[test]
    fn list_gives_the_names_directly_under_a_directory() {
        let mut host = FakeHost::new()
            .with_file("/top/second/deep/file", "")
            .with_file("/top/first", "")
            .with_dir("/top/third");
        assert_eq!(
            host.list(path("/top")).unwrap(),
            Some(vec![
                "first".to_owned(),
                "second".to_owned(),
                "third".to_owned()
            ])
        );
        assert_eq!(host.list(path("/top/third")).unwrap(), Some(Vec::new()));
        assert_eq!(host.list(path("/absent")).unwrap(), None);
        assert!(host.list(path("/top/first")).is_err());
    }

    #[test]
    fn a_lock_is_held_for_every_handle_until_it_is_dropped() {
        let mut host = FakeHost::new();
        let mut other = host.clone();
        let held = host.lock(path("/volatile/lock")).unwrap();
        assert!(held.is_some());
        assert!(other.lock(path("/volatile/lock")).unwrap().is_none());
        assert!(other.lock(path("/volatile/other")).unwrap().is_some());
        drop(held);
        assert!(other.lock(path("/volatile/lock")).unwrap().is_some());
        assert!(host.transcript().is_empty());
        assert!(!host.tree().exists(path("/volatile")));
    }

    #[test]
    fn only_changing_calls_reach_the_transcript() {
        let mut host = FakeHost::new()
            .with_file("/top/current/etc/hostname", "rachi\n")
            .with_reply("tool list", Output::ok("[]"));
        assert_eq!(
            host.query(&["tool", "list", "--json"]).unwrap().stdout,
            b"[]"
        );
        assert!(
            host.read(path("/top/current/etc/hostname"))
                .unwrap()
                .is_some()
        );
        assert!(host.exists(path("/top/current")).unwrap());
        assert_eq!(host.effective_uid(), 0);
        host.boot_id().unwrap();
        assert!(host.transcript().is_empty());

        host.run(&["tool", "create", "--print-number"], None)
            .unwrap();
        host.run(&["tool", "import"], Some(b"12345")).unwrap();
        host.create_dir(path("/work/top")).unwrap();
        host.write_atomic(path("/state/tx/current.json"), b"{}", 0o600)
            .unwrap();
        host.rename(path("/state/tx/current.json"), path("/state/tx/old.json"))
            .unwrap();
        host.exchange(path("/top/current"), path("/work/top"))
            .unwrap();
        host.sync(path("/top")).unwrap();
        host.remove(path("/state/tx/old.json")).unwrap();
        assert_eq!(
            host.transcript(),
            [
                "run: tool create --print-number",
                "run: tool import <<< 5 bytes",
                "mkdir: /work/top",
                "write: /state/tx/current.json mode 600, 2 bytes",
                "rename: /state/tx/current.json -> /state/tx/old.json",
                "exchange: /top/current <-> /work/top",
                "sync: /top",
                "remove: /state/tx/old.json",
            ]
        );
    }

    #[test]
    fn a_root_only_directory_is_denied_to_a_normal_user() {
        let mut host = FakeHost::new().with_file("/top/image", "");
        host.set_root_only("/top");
        assert!(host.list(path("/top")).is_ok());
        assert!(host.read(path("/top/image")).is_ok());
        host.set_effective_uid(1000);
        assert!(host.list(path("/top")).unwrap_err().is_denied());
        assert!(host.read(path("/top/image")).unwrap_err().is_denied());
        assert!(host.exists(path("/top/absent")).unwrap_err().is_denied());
        assert_eq!(host.exists(path("/elsewhere")), Ok(false));
    }

    #[test]
    fn fail_on_stops_one_call_by_its_prefix_and_changes_nothing() {
        let mut host = FakeHost::new().with_file("/esp/image.next", "new");
        host.fail_on("rename: /esp/image.next");
        host.write_atomic(path("/esp/marker"), b"1", 0o644).unwrap();
        let error = host
            .rename(path("/esp/image.next"), path("/esp/image"))
            .unwrap_err();
        assert_eq!(error.operation(), "rename: /esp/image.next -> /esp/image");
        assert_eq!(error.cause(), "injected failure");
        assert_eq!(host.file("/esp/image.next").unwrap(), b"new");
        assert_eq!(host.file("/esp/image"), None);
        assert_eq!(host.transcript(), ["write: /esp/marker mode 644, 1 bytes"]);

        host.rename(path("/esp/image.next"), path("/esp/image"))
            .unwrap();
        assert_eq!(host.file("/esp/image").unwrap(), b"new");
        assert_eq!(host.transcript().len(), 2);
    }

    #[test]
    fn fail_at_stops_the_call_at_one_position_of_the_transcript() {
        let mut host = FakeHost::new().with_dir("/a");
        host.fail_at(1);
        host.sync(path("/a")).unwrap();
        let error = host.sync(path("/a")).unwrap_err();
        assert_eq!(error.cause(), "injected failure");
        host.sync(path("/a")).unwrap();
        assert_eq!(host.transcript(), ["sync: /a", "sync: /a"]);
    }

    #[test]
    fn fail_on_stops_a_command_before_it_acts() {
        let mut host = FakeHost::new();
        host.handle(Box::new(|tree, argv, _| {
            (argv == ["tool", "create"]).then(|| {
                tree.put_dir("/snapshots/1");
                Output::ok("1\n")
            })
        }));
        host.fail_on("run: tool create");
        assert!(host.run(&["tool", "create"], None).is_err());
        assert!(!host.tree().exists(path("/snapshots/1")));
        assert_eq!(host.run(&["tool", "create"], None).unwrap().stdout, b"1\n");
        assert!(host.tree().is_dir(path("/snapshots/1")));
        assert_eq!(host.transcript(), ["run: tool create"]);
    }

    #[test]
    fn exchange_swaps_two_trees() {
        let mut host = FakeHost::new()
            .with_file("/top/current/etc/marker", "old root")
            .with_file("/top/next/marker", "new root")
            .with_dir("/top/next/empty");
        host.exchange(path("/top/current"), path("/top/next"))
            .unwrap();
        assert_eq!(host.file("/top/current/marker").unwrap(), b"new root");
        assert!(host.tree().is_dir(path("/top/current/empty")));
        assert_eq!(host.file("/top/next/etc/marker").unwrap(), b"old root");
        assert_eq!(host.file("/top/current/etc/marker"), None);
    }

    #[test]
    fn exchange_needs_both_names_and_swaps_files_too() {
        let mut host = FakeHost::new()
            .with_file("/esp/image", "old")
            .with_file("/esp/image.next", "new");
        assert!(
            host.exchange(path("/esp/image"), path("/esp/absent"))
                .is_err()
        );
        assert!(host.transcript().is_empty());
        host.exchange(path("/esp/image"), path("/esp/image.next"))
            .unwrap();
        assert_eq!(host.file("/esp/image").unwrap(), b"new");
        assert_eq!(host.file("/esp/image.next").unwrap(), b"old");
    }

    #[test]
    fn rename_moves_a_tree_and_refuses_a_full_directory() {
        let mut host = FakeHost::new()
            .with_file("/top/next/etc/marker", "kept")
            .with_file("/top/full/file", "in the way")
            .with_dir("/top/empty");
        assert!(host.rename(path("/top/next"), path("/top/full")).is_err());
        assert!(
            host.rename(path("/top/absent"), path("/top/backup"))
                .is_err()
        );
        host.rename(path("/top/next"), path("/top/empty")).unwrap();
        host.rename(path("/top/empty"), path("/top/backup"))
            .unwrap();
        assert_eq!(host.file("/top/backup/etc/marker").unwrap(), b"kept");
        assert!(!host.tree().exists(path("/top/next")));
        assert!(!host.tree().exists(path("/top/empty")));
    }

    #[test]
    fn a_query_without_a_reply_is_an_error_and_a_run_without_one_succeeds() {
        let mut host = FakeHost::new();
        let error = host.query(&["tool", "list"]).unwrap_err();
        assert_eq!(error.operation(), "query: tool list");
        assert_eq!(
            host.run(&["tool", "cleanup"], None).unwrap(),
            Output::ok("")
        );
    }

    #[test]
    fn the_later_reply_wins_and_the_handler_goes_first() {
        let mut host = FakeHost::new()
            .with_reply("tool", Output::ok("general"))
            .with_reply("tool list", Output::failed(1, "broken"));
        assert_eq!(host.query(&["tool", "list"]).unwrap().status, 1);
        assert_eq!(host.query(&["tool", "usage"]).unwrap().stdout, b"general");
        host.handle(Box::new(|_, argv, _| {
            argv.contains(&"usage").then(|| Output::ok("handled"))
        }));
        assert_eq!(host.query(&["tool", "usage"]).unwrap().stdout, b"handled");
        assert_eq!(host.query(&["tool", "list"]).unwrap().status, 1);
    }

    #[test]
    fn a_clone_is_the_same_machine() {
        let observer = FakeHost::new();
        let mut given_away = observer.clone();
        observer.set_effective_uid(1000);
        observer.set_boot_id("boot-0002");
        given_away
            .write_atomic(path("/state/flag"), b"", 0o644)
            .unwrap();
        assert_eq!(given_away.effective_uid(), 1000);
        assert_eq!(given_away.boot_id().unwrap(), "boot-0002");
        assert_eq!(observer.transcript().len(), 1);
        assert_eq!(observer.tree().mode(path("/state/flag")), Some(0o644));
    }

    #[test]
    fn files_and_directories_do_not_pass_for_each_other() {
        let mut host = FakeHost::new().with_file("/top/current/file", "content");
        assert!(host.read(path("/top/current")).is_err());
        assert!(host.remove(path("/top/current")).is_err());
        assert!(host.write_atomic(path("/top/current"), b"", 0o644).is_err());
        assert!(host.create_dir(path("/top/current/file")).is_err());
        assert!(host.sync(path("/top/absent")).is_err());
        host.remove(path("/top/absent")).unwrap();
        assert_eq!(host.read(path("/top/absent")).unwrap(), None);
        assert_eq!(host.transcript(), ["remove: /top/absent"]);
    }
}
