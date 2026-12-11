//! The cases every package backend must pass, over a small model of
//! `flatpak` on a fake machine: a remote that offers applications, a list
//! of what is installed, and the changing commands.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use rachi_host::{FakeHost, Output};
use rachi_pkg_backend_flatpak::FlatpakBackend;
use rachi_pkg_core::backend::PkgBackend;
use rachi_pkg_core::contract::{self, Fixture};
use rachi_pkg_core::types::{BackendId, PkgRef};

const REMOTE: &str = "flathub";

/// What the remote offers and what the user has, as application id to
/// commit.
#[derive(Default)]
struct Model {
    offered: BTreeMap<String, String>,
    installed: BTreeMap<String, String>,
}

fn ok(text: String) -> Option<Output> {
    Some(Output::ok(text))
}

impl Model {
    fn id_of(reference: &str) -> &str {
        reference.split("//").next().unwrap_or(reference)
    }

    fn answer(&mut self, words: &[&str]) -> Option<Output> {
        let (verb, rest) = words.get(3..)?.split_first()?;
        let names: Vec<&str> = rest
            .iter()
            .skip_while(|word| **word != "--")
            .skip(1)
            .copied()
            .collect();
        match *verb {
            "list" => ok(self
                .installed
                .iter()
                .map(|(id, commit)| {
                    format!(
                        "{id}\tstable\t{REMOTE}\tx86_64\t{id}/x86_64/stable\t{commit}\t\tcurrent\n"
                    )
                })
                .collect()),
            "remotes" => ok(format!("{REMOTE}\thttps://example.invalid/repo\n")),
            "remote-ls" if rest.contains(&"--updates") => ok(self
                .installed
                .iter()
                .filter(|(id, commit)| self.offered.get(*id).is_some_and(|new| new != *commit))
                .map(|(id, _)| format!("{id}\tstable\t{REMOTE}\t{}\n", self.offered[id]))
                .collect()),
            "remote-ls" => ok(self
                .offered
                .keys()
                .map(|id| format!("{id}\tstable\t{REMOTE}\tapp/{id}/x86_64/stable\n"))
                .collect()),
            "install" => {
                let mut printed = String::new();
                for reference in names.iter().skip(1) {
                    let id = Self::id_of(reference);
                    let commit = self.offered.get(id)?.clone();
                    self.installed.insert(id.to_owned(), commit);
                    printed.push_str(&format!("Installing app/{id}/x86_64/stable\n"));
                }
                ok(printed)
            }
            "uninstall" if rest.contains(&"--unused") => ok(String::new()),
            "uninstall" => {
                let mut printed = String::new();
                for reference in &names {
                    self.installed.remove(Self::id_of(reference))?;
                    printed.push_str(&format!("Uninstalling app/{reference}/x86_64/stable\n"));
                }
                ok(printed)
            }
            "update" => {
                self.installed = self
                    .installed
                    .keys()
                    .map(|id| (id.clone(), self.offered[id].clone()))
                    .collect();
                ok("Nothing to update.\n".to_owned())
            }
            "search" => {
                let hits: String = self
                    .offered
                    .keys()
                    .filter(|id| id.contains(names[0]))
                    .map(|id| format!("{id}\tstable\t{REMOTE}\n"))
                    .collect();
                ok(if hits.is_empty() {
                    "No matches found\n".to_owned()
                } else {
                    hits
                })
            }
            "info" => ok("Installed Size: 1.5\u{a0}kB\n".to_owned()),
            _ => None,
        }
    }
}

struct FlatpakFixture {
    host: FakeHost,
    model: Rc<RefCell<Model>>,
}

impl FlatpakFixture {
    fn new() -> Self {
        let model = Rc::new(RefCell::new(Model::default()));
        for id in ["org.rachi.test.Alpha", "org.rachi.test.Beta"] {
            model
                .borrow_mut()
                .offered
                .insert(id.to_owned(), "aaaaaaaaaaaa".to_owned());
        }
        let host = FakeHost::new();
        host.set_effective_uid(1000);
        let shared = Rc::clone(&model);
        host.handle(Box::new(move |_tree, words, _stdin| {
            shared.borrow_mut().answer(words)
        }));
        Self { host, model }
    }

    fn package(name: &str) -> PkgRef {
        PkgRef::new(BackendId::new("flatpak").unwrap(), name)
    }
}

impl Fixture for FlatpakFixture {
    fn backend(&self) -> Box<dyn PkgBackend> {
        Box::new(FlatpakBackend::new(self.host.clone()).unwrap())
    }

    fn offered(&self) -> [PkgRef; 2] {
        [
            Self::package("org.rachi.test.Alpha"),
            Self::package("org.rachi.test.Beta"),
        ]
    }

    fn unknown(&self) -> PkgRef {
        Self::package("org.rachi.test.Nothing")
    }

    fn release(&self, package: &PkgRef) -> bool {
        let mut model = self.model.borrow_mut();
        model
            .offered
            .insert(package.name.clone(), "bbbbbbbbbbbb".to_owned());
        true
    }
}

#[test]
fn every_case_of_the_contract_holds() {
    for (name, case) in contract::CASES {
        let fixture = FlatpakFixture::new();
        eprintln!("case {name}");
        case(&fixture);
    }
}
