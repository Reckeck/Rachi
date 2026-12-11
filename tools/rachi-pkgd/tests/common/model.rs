//! A package manager in memory behind a `FakeHost`: what the commands of
//! `pacman::{query, change}` do to a set of packages.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use rachi_host::{FakeHost, Output};

use crate::common::typed;

const PREFIX: [&str; 3] = ["env", "LC_ALL=C", "pacman"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub version: String,
    pub explicit: bool,
}

/// How the next changing command fails.
#[derive(Clone, Debug)]
pub struct Break {
    /// After this many packages.
    pub after: usize,
    pub output: Output,
}

#[derive(Default)]
pub struct Packages {
    pub installed: BTreeMap<String, Installed>,
    /// Name to version and dependencies.
    pub offered: BTreeMap<String, (String, Vec<String>)>,
    pub breaks: Option<Break>,
}

impl Packages {
    pub fn offer(&mut self, name: &str, version: &str, needs: &[&str]) {
        let needs = needs.iter().map(|need| (*need).to_owned()).collect();
        self.offered
            .insert(name.to_owned(), (version.to_owned(), needs));
    }

    pub fn put(&mut self, name: &str, version: &str, explicit: bool) {
        let version = version.to_owned();
        self.installed
            .insert(name.to_owned(), Installed { version, explicit });
    }

    fn with_dependencies(&self, name: &str, found: &mut Vec<String>) -> Result<(), Output> {
        let Some((_, needs)) = self.offered.get(name) else {
            return Err(typed(1, "", &format!("error: target not found: {name}\n")));
        };
        for need in needs {
            if !self.installed.contains_key(need) {
                self.with_dependencies(need, found)?;
            }
        }
        if !found.iter().any(|known| known == name) {
            found.push(name.to_owned());
        }
        Ok(())
    }

    fn targets(&self, names: &[&str]) -> Result<Vec<String>, Output> {
        let mut found = Vec::new();
        for name in names {
            self.with_dependencies(name, &mut found)?;
        }
        Ok(found)
    }

    fn outdated(&self) -> Vec<String> {
        self.installed
            .iter()
            .filter(|(name, installed)| {
                self.offered
                    .get(*name)
                    .is_some_and(|(version, _)| *version != installed.version)
            })
            .map(|(name, _)| name.clone())
            .collect()
    }

    fn print(&self, names: &[String]) -> Output {
        let lines: String = names
            .iter()
            .map(|name| format!("{name} {} model 10\n", self.offered[name].0))
            .collect();
        Output::ok(lines)
    }

    /// Takes the packages one by one until the break, if there is one.
    fn carry_out(&mut self, names: Vec<String>, step: impl Fn(&mut Self, &str)) -> Output {
        let broken = self.breaks.take();
        let reach = broken.as_ref().map_or(names.len(), |broken| broken.after);
        for name in names.iter().take(reach) {
            step(self, name);
        }
        broken.map_or_else(|| Output::ok(""), |broken| broken.output)
    }

    fn install(&mut self, names: Vec<String>, asked: &[&str]) -> Output {
        let asked: Vec<String> = asked.iter().map(|name| (*name).to_owned()).collect();
        self.carry_out(names, move |packages, name| {
            let version = packages.offered[name].0.clone();
            let explicit = match packages.installed.get(name) {
                Some(known) if known.version == version => return,
                Some(known) => known.explicit,
                None => asked.iter().any(|wanted| wanted == name),
            };
            packages.put(name, &version, explicit);
        })
    }

    fn users_of(&self, name: &str, leaving: &[&str]) -> Vec<String> {
        self.installed
            .keys()
            .filter(|user| !leaving.contains(&user.as_str()))
            .filter(|user| {
                self.offered
                    .get(*user)
                    .is_some_and(|(_, needs)| needs.iter().any(|need| need == name))
            })
            .cloned()
            .collect()
    }

    fn removal(&self, names: &[&str]) -> Result<Vec<String>, Output> {
        for name in names {
            if !self.installed.contains_key(*name) {
                return Err(typed(1, "", &format!("error: target not found: {name}\n")));
            }
            if let Some(user) = self.users_of(name, names).first() {
                let text = format!(
                    "error: failed to prepare transaction (could not satisfy dependencies)\n\
                     :: removing {name} breaks dependency '{name}' required by {user}\n"
                );
                return Err(typed(1, "", &text));
            }
        }
        Ok(names.iter().map(|name| (*name).to_owned()).collect())
    }

    fn describe(&self, names: &[&str], installed: bool) -> Output {
        let mut text = String::new();
        for name in names {
            let known = if installed {
                self.installed.get(*name).map(|known| {
                    let reason = if known.explicit {
                        "Explicitly installed"
                    } else {
                        "Installed as a dependency for another package"
                    };
                    (
                        known.version.clone(),
                        format!("Install Reason  : {reason}\n"),
                    )
                })
            } else {
                self.offered
                    .get(*name)
                    .map(|(version, _)| (version.clone(), "Repository      : model\n".to_owned()))
            };
            let Some((version, extra)) = known else {
                return typed(1, "", &format!("error: package '{name}' was not found\n"));
            };
            text.push_str(&format!(
                "Name            : {name}\nVersion         : {version}\n\
                 Description     : the package {name}\nInstalled Size  : 1.00 KiB\n{extra}\n"
            ));
        }
        Output::ok(text)
    }

    pub fn answer(&mut self, words: &[&str]) -> Output {
        let names: Vec<&str> = words
            .iter()
            .position(|word| *word == "--")
            .map_or_else(Vec::new, |at| words[at + 1..].to_vec());
        let prints = words.contains(&"--print");
        match words[0] {
            "-Q" => Output::ok(
                self.installed
                    .iter()
                    .map(|(name, installed)| format!("{name} {}\n", installed.version))
                    .collect::<String>(),
            ),
            "-Qqe" => Output::ok(
                self.installed
                    .iter()
                    .filter(|(_, installed)| installed.explicit)
                    .map(|(name, _)| format!("{name}\n"))
                    .collect::<String>(),
            ),
            "-Qqm" => listing(
                self.installed
                    .keys()
                    .filter(|name| !self.offered.contains_key(*name))
                    .map(|name| format!("{name}\n")),
            ),
            "-Qi" => self.describe(&names, true),
            "-Si" => self.describe(&names, false),
            "-Ss" => listing(
                self.offered
                    .iter()
                    .filter(|(name, _)| name.contains(names[0]))
                    .map(|(name, (version, _))| {
                        let mark = if self.installed.contains_key(name) {
                            " [installed]"
                        } else {
                            ""
                        };
                        format!("model/{name} {version}{mark}\n    the package {name}\n")
                    }),
            ),
            "-Qu" => {
                assert!(words.contains(&"--dbpath"), "-Qu reads a private database");
                listing(self.outdated().into_iter().map(|name| {
                    format!(
                        "{name} {} -> {}\n",
                        self.installed[&name].version, self.offered[&name].0
                    )
                }))
            }
            "-Dk" => Output::ok("No database errors have been found!\n"),
            "-D" => {
                for name in names {
                    if let Some(installed) = self.installed.get_mut(name) {
                        installed.explicit = true;
                    }
                }
                Output::ok("")
            }
            "-S" => match self.targets(&names) {
                Err(refusal) => refusal,
                Ok(targets) if prints => self.print(&targets),
                Ok(targets) => self.install(targets, &names),
            },
            "-Su" => self.print(&self.outdated()),
            "-Syu" => {
                let outdated = self.outdated();
                self.install(outdated, &[])
            }
            "-Rs" => match self.removal(&names) {
                Err(refusal) => refusal,
                Ok(targets) if prints => Output::ok(
                    targets
                        .iter()
                        .map(|name| format!("{name} {}\n", self.installed[name].version))
                        .collect::<String>(),
                ),
                Ok(targets) => self.carry_out(targets, |packages, name| {
                    packages.installed.remove(name);
                }),
            },
            other => panic!("the model has no `pacman {other}`"),
        }
    }
}

/// `host` answers the package manager's commands from the packages given.
pub fn attach(host: &FakeHost) -> Rc<RefCell<Packages>> {
    let packages = Rc::new(RefCell::new(Packages::default()));
    let answering = Rc::clone(&packages);
    host.handle(Box::new(move |_, argv, _| {
        argv.strip_prefix(&PREFIX)
            .map(|words| answering.borrow_mut().answer(words))
    }));
    packages
}

/// An empty list is exit code 1 and nothing printed, as pacman does it.
fn listing(lines: impl Iterator<Item = String>) -> Output {
    let text: String = lines.collect();
    if text.is_empty() {
        Output::failed(1, "")
    } else {
        Output::ok(text)
    }
}
