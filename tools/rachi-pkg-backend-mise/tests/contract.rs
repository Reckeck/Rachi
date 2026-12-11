//! The cases every package backend must pass, over a small model of `mise`
//! on a fake machine: tools it can install, the global configuration, what
//! is on the disk, and the changing commands.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use rachi_host::{FakeHost, Output};
use rachi_pkg_backend_mise::MiseBackend;
use rachi_pkg_core::backend::PkgBackend;
use rachi_pkg_core::contract::{self, Fixture};
use rachi_pkg_core::types::{BackendId, PkgRef};
use serde_json::{Value, json};

/// The versions the source offers, the requests of the global configuration
/// and the versions on the disk, by tool.
#[derive(Default)]
struct Model {
    offered: BTreeMap<String, String>,
    requested: BTreeMap<String, String>,
    on_disk: BTreeMap<String, Vec<String>>,
}

fn printed(value: Value) -> Option<Output> {
    Some(Output::ok(value.to_string()))
}

fn quiet() -> Option<Output> {
    Some(Output::ok(""))
}

impl Model {
    fn entry(&self, tool: &str, version: &str) -> Value {
        let requested = self.requested.get(tool);
        let mut entry = json!({
            "version": version,
            "installed": true,
            "active": requested.is_some(),
        });
        if let Some(request) = requested {
            entry["requested_version"] = json!(request);
            entry["source"] = json!({ "type": "mise.toml", "path": "global" });
        }
        entry
    }

    /// The tool and version of an argument `tool[…]@version`.
    fn split(argument: &str) -> (&str, Option<&str>) {
        let (head, version) = match argument.rsplit_once('@') {
            Some((head, version)) => (head, Some(version)),
            None => (argument, None),
        };
        (head.split('[').next().unwrap_or(head), version)
    }

    fn refuse(tool: &str) -> Option<Output> {
        Some(Output::failed(
            1,
            format!("mise ERROR Failed to install {tool}@1: local artifact not found: nowhere\n"),
        ))
    }

    fn answer(&mut self, words: &[&str]) -> Option<Output> {
        let rest = words.get(4..)?;
        let flag = |name: &str| rest.contains(&name);
        let arguments: Vec<&str> = rest
            .iter()
            .skip(1)
            .filter(|word| !word.starts_with("--"))
            .copied()
            .collect();
        match *rest.first()? {
            "ls" if flag("--installed") => printed(Value::Object(
                self.on_disk
                    .iter()
                    .map(|(tool, versions)| {
                        let entries: Vec<Value> =
                            versions.iter().map(|version| self.entry(tool, version)).collect();
                        (tool.clone(), Value::Array(entries))
                    })
                    .collect(),
            )),
            "ls" => printed(Value::Object(
                self.requested
                    .keys()
                    .map(|tool| {
                        let version = self.on_disk.get(tool).and_then(|versions| versions.last());
                        let entry = match version {
                            Some(version) => self.entry(tool, version),
                            None => json!({"version": self.requested[tool], "requested_version": self.requested[tool], "installed": false, "active": false}),
                        };
                        (tool.clone(), json!([entry]))
                    })
                    .collect(),
            )),
            "use" if flag("--remove") => {
                self.requested.remove(arguments[0]);
                Some(Output::ok(format!("mise removed: {}\n", arguments[0])))
            }
            "use" => {
                let parsed: Vec<(&str, Option<&str>)> = arguments.iter().map(|argument| Self::split(argument)).collect();
                if let Some((tool, _)) = parsed.iter().find(|(tool, _)| !self.offered.contains_key(*tool)) {
                    return Self::refuse(tool);
                }
                if flag("--dry-run") {
                    return quiet();
                }
                let mut printed = String::new();
                for (tool, version) in parsed {
                    let version = version.unwrap_or(&self.offered[tool]).to_owned();
                    self.requested.insert(tool.to_owned(), version.clone());
                    let versions = self.on_disk.entry(tool.to_owned()).or_default();
                    if !versions.contains(&version) {
                        versions.push(version.clone());
                    }
                    printed.push_str(&format!("mise ✓ {tool}@{version}  1ms\n"));
                }
                Some(Output {
                    status: 0,
                    stdout: Vec::new(),
                    stderr: printed.into_bytes(),
                })
            }
            "uninstall" if flag("--all") => {
                self.on_disk.remove(arguments[0]);
                quiet()
            }
            "uninstall" => {
                let (tool, version) = Self::split(arguments[0]);
                self.on_disk.get_mut(tool)?.retain(|known| Some(known.as_str()) != version);
                quiet()
            }
            "outdated" => printed(Value::Object(
                self.requested
                    .keys()
                    .filter_map(|tool| {
                        let current = self.on_disk.get(tool)?.last()?;
                        let latest = &self.offered[tool];
                        (current != latest).then(|| {
                            (tool.clone(), json!({"name": tool, "current": current, "latest": latest}))
                        })
                    })
                    .collect(),
            )),
            "upgrade" => {
                for tool in &arguments {
                    let latest = self.offered[*tool].clone();
                    self.requested.insert((*tool).to_owned(), latest.clone());
                    self.on_disk.entry((*tool).to_owned()).or_default().push(latest);
                }
                quiet()
            }
            "ls-remote" => match self.offered.get(arguments[0]) {
                Some(version) => Some(Output::ok(format!("{version}\n"))),
                None => Self::refuse(arguments[0]),
            },
            _ => None,
        }
    }
}

struct MiseFixture {
    host: FakeHost,
    model: Rc<RefCell<Model>>,
}

impl MiseFixture {
    fn new() -> Self {
        let model = Rc::new(RefCell::new(Model::default()));
        for tool in ["http:alpha", "http:beta"] {
            model
                .borrow_mut()
                .offered
                .insert(tool.to_owned(), "1.0.0".to_owned());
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
        PkgRef::new(BackendId::new("mise").unwrap(), name)
    }
}

impl Fixture for MiseFixture {
    fn backend(&self) -> Box<dyn PkgBackend> {
        Box::new(MiseBackend::new(self.host.clone()).unwrap())
    }

    fn offered(&self) -> [PkgRef; 2] {
        [Self::package("http:alpha"), Self::package("http:beta")]
    }

    fn unknown(&self) -> PkgRef {
        Self::package("http:nothing")
    }

    fn release(&self, package: &PkgRef) -> bool {
        let mut model = self.model.borrow_mut();
        model
            .offered
            .insert(package.name.clone(), "1.1.0".to_owned());
        true
    }
}

#[test]
fn every_case_of_the_contract_holds() {
    for (name, case) in contract::CASES {
        let fixture = MiseFixture::new();
        eprintln!("case {name}");
        case(&fixture);
    }
}
