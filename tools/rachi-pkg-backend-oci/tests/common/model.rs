use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use rachi_host::{FakeHost, FakeTree, Output};
use rachi_pkg_backend_oci::full_name;

use super::dir;

#[derive(Default)]
struct State {
    /// Stored images: full name and id.
    images: BTreeMap<String, String>,
    /// What a registry offers: full name and id.
    registry: BTreeMap<String, String>,
    offline: bool,
    refuse_start: BTreeSet<String>,
    loaded: BTreeSet<String>,
    active: BTreeSet<String>,
    replies: Vec<(String, Output)>,
    /// The paths an image declares as volumes.
    declared: BTreeMap<String, Vec<String>>,
}

/// `podman` and `systemctl --user` as the backend sees them. A clone is the
/// same machine.
#[derive(Clone)]
pub struct Model(Rc<RefCell<State>>);

impl Model {
    pub fn on(host: &FakeHost) -> Self {
        let model = Self(Rc::default());
        let machine = model.clone();
        host.handle(Box::new(move |tree, argv, _stdin| {
            machine.answer(tree, argv)
        }));
        model
    }

    pub fn offer(&self, image: &str, id: &str) {
        self.0
            .borrow_mut()
            .registry
            .insert(full_name(image), id.to_owned());
    }

    pub fn store(&self, image: &str, id: &str) {
        self.0
            .borrow_mut()
            .images
            .insert(full_name(image), id.to_owned());
    }

    pub fn declare_volumes(&self, image: &str, paths: &[&str]) {
        let paths = paths.iter().map(|path| (*path).to_owned()).collect();
        self.0.borrow_mut().declared.insert(full_name(image), paths);
    }

    /// The answer to every command whose line starts with `prefix`, before
    /// the model is asked.
    pub fn reply(&self, prefix: &str, output: Output) {
        self.0
            .borrow_mut()
            .replies
            .push((prefix.to_owned(), output));
    }

    pub fn go_offline(&self) {
        self.0.borrow_mut().offline = true;
    }

    pub fn refuse_start(&self, unit: &str) {
        self.0.borrow_mut().refuse_start.insert(unit.to_owned());
    }

    pub fn has_image(&self, image: &str) -> bool {
        self.0.borrow().images.contains_key(&full_name(image))
    }

    pub fn image_id(&self, image: &str) -> Option<String> {
        self.0.borrow().images.get(&full_name(image)).cloned()
    }

    pub fn is_active(&self, unit: &str) -> bool {
        self.0.borrow().active.contains(unit)
    }

    fn answer(&self, tree: &mut FakeTree, argv: &[&str]) -> Option<Output> {
        let mut state = self.0.borrow_mut();
        let line = argv.join(" ");
        if let Some((_, output)) = state
            .replies
            .iter()
            .rev()
            .find(|(prefix, _)| line.starts_with(prefix.as_str()))
        {
            return Some(output.clone());
        }
        match argv {
            ["env", "LC_ALL=C", "podman", rest @ ..] => state.podman(rest),
            [
                "env",
                "LC_ALL=C",
                "systemctl",
                "--user",
                "--no-ask-password",
                "--no-pager",
                rest @ ..,
            ] => state.systemctl(tree, rest),
            _ => Some(Output::failed(127, "command not found")),
        }
    }
}

impl State {
    fn podman(&mut self, arguments: &[&str]) -> Option<Output> {
        Some(match arguments {
            ["image", "exists", image] => Output {
                status: i32::from(!self.images.contains_key(&full_name(image))),
                ..Output::default()
            },
            ["pull", image] => self.pull(image),
            ["manifest", "inspect", reference] => {
                let image = reference.trim_start_matches("docker://");
                self.reach(image)
                    .map_or_else(|failure| failure, |_| Output::ok("{}"))
            }
            ["image", "ls", "--format", "json"] => Output::ok(self.listing()),
            [
                "image",
                "inspect",
                "--format",
                "{{json .Config.Volumes}}",
                image,
            ] => match self.declared.get(&full_name(image)) {
                None => Output::ok("null\n"),
                Some(paths) => {
                    let keys: Vec<String> =
                        paths.iter().map(|path| format!("{path:?}:{{}}")).collect();
                    Output::ok(format!("{{{}}}\n", keys.join(",")))
                }
            },
            ["rmi", image] => match self.images.remove(&full_name(image)) {
                Some(_) => Output::ok("Untagged\n"),
                None => Output::failed(1, format!("Error: {image}: image not known\n")),
            },
            other => Output::failed(125, format!("unexpected podman {other:?}")),
        })
    }

    fn reach(&self, image: &str) -> Result<String, Output> {
        if self.offline {
            return Err(Output::failed(
                125,
                "Trying to pull x...\nError: initializing source docker://x: pinging container registry: \
                 Get \"https://x/v2/\": dial tcp: lookup x: no such host\n",
            ));
        }
        self.registry
            .get(&full_name(image))
            .cloned()
            .ok_or_else(|| {
                Output::failed(
                    125,
                    format!("Error: initializing source docker://{image}: manifest unknown\n"),
                )
            })
    }

    fn pull(&mut self, image: &str) -> Output {
        match self.reach(image) {
            Ok(id) => {
                self.images.insert(full_name(image), id);
                Output::ok("Writing manifest to image destination\n")
            }
            Err(failure) => failure,
        }
    }

    fn listing(&self) -> String {
        let entries: Vec<String> = self
            .images
            .iter()
            .map(|(name, id)| format!(r#"{{"Id":"{id}","Names":["{name}"],"Size":1}}"#))
            .collect();
        format!("[{}]", entries.join(","))
    }

    fn systemctl(&mut self, tree: &FakeTree, arguments: &[&str]) -> Option<Output> {
        let unit_of = |unit: &str| unit.trim_end_matches(".service").to_owned();
        Some(match arguments {
            ["daemon-reload"] => {
                self.loaded = tree
                    .names_in(&dir())
                    .iter()
                    .filter_map(|file| file.strip_suffix(".container").map(str::to_owned))
                    .chain(self.active.iter().cloned())
                    .collect();
                Output::default()
            }
            ["show", "--property=LoadState", "--value", unit] => {
                let known = self.loaded.contains(&unit_of(unit));
                Output::ok(if known { "loaded\n" } else { "not-found\n" })
            }
            ["start" | "restart", unit] => {
                let name = unit_of(unit);
                if !self.loaded.contains(&name) {
                    Output::failed(
                        5,
                        format!("Failed to start {unit}: Unit {unit} not found.\n"),
                    )
                } else if self.refuse_start.contains(*unit) {
                    Output::failed(1, format!("Job for {unit} failed.\n"))
                } else {
                    self.active.insert(name);
                    Output::default()
                }
            }
            ["stop", unit] => {
                self.active.remove(&unit_of(unit));
                Output::default()
            }
            ["is-active", unit] => {
                if self.active.contains(&unit_of(unit)) {
                    Output::ok("active\n")
                } else {
                    Output {
                        status: 3,
                        stdout: b"inactive\n".to_vec(),
                        stderr: Vec::new(),
                    }
                }
            }
            other => Output::failed(1, format!("unexpected systemctl {other:?}")),
        })
    }
}
