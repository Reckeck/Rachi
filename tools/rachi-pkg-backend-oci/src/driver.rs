//! The two tools the backend drives, `podman` and `systemctl --user`, and
//! nothing else: every command line is built here.
//!
//! Every line starts with `env LC_ALL=C`; nothing asks a question
//! (`--no-ask-password`, no stdin). What the recordings of E4 have is
//! marked in the methods; `systemctl` and `podman pull` were not run.

use rachi_host::{Host, Output, Watch};

use crate::failure::Problem;
use crate::images;

pub type Outcome<T> = Result<T, Problem>;

struct Stop<'call>(&'call dyn Fn() -> bool);

impl Watch for Stop<'_> {
    fn line(&mut self, _line: &str) {}

    fn cancelled(&self) -> bool {
        (self.0)()
    }
}

fn podman(arguments: &[&str]) -> Vec<String> {
    let mut line = vec!["env".to_owned(), "LC_ALL=C".to_owned(), "podman".to_owned()];
    line.extend(arguments.iter().map(|argument| (*argument).to_owned()));
    line
}

fn systemctl(arguments: &[&str]) -> Vec<String> {
    let mut line = [
        "env",
        "LC_ALL=C",
        "systemctl",
        "--user",
        "--no-ask-password",
        "--no-pager",
    ]
    .map(str::to_owned)
    .to_vec();
    line.extend(arguments.iter().map(|argument| (*argument).to_owned()));
    line
}

fn refs(line: &[String]) -> Vec<&str> {
    line.iter().map(String::as_str).collect()
}

fn describe(line: &[String]) -> String {
    line.iter().skip(2).cloned().collect::<Vec<_>>().join(" ")
}

pub struct Driver<H: Host> {
    host: H,
}

impl<H: Host> Driver<H> {
    pub fn new(host: H) -> Self {
        Self { host }
    }

    pub fn host(&mut self) -> &mut H {
        &mut self.host
    }

    fn read(&mut self, line: &[String]) -> Outcome<Output> {
        Ok(self.host.query(&refs(line))?)
    }

    fn change(&mut self, line: &[String]) -> Outcome<Output> {
        let output = self.host.run(&refs(line), None)?;
        if output.success() {
            Ok(output)
        } else {
            Err(Problem::of_command(&describe(line), &output))
        }
    }

    fn change_watched(&mut self, line: &[String], cancelled: &dyn Fn() -> bool) -> Outcome<Output> {
        let output = self.host.follow(&refs(line), &mut Stop(cancelled))?;
        if cancelled() {
            return Err(Problem::cancelled());
        }
        if output.success() {
            Ok(output)
        } else {
            Err(Problem::of_command(&describe(line), &output))
        }
    }

    /// `podman image exists`: 0 present, 1 absent (recorded).
    pub fn image_present(&mut self, image: &str) -> Outcome<bool> {
        let line = podman(&["image", "exists", image]);
        let output = self.read(&line)?;
        match output.status {
            0 => Ok(true),
            1 => Ok(false),
            _ => Err(Problem::of_command(&describe(&line), &output)),
        }
    }

    /// `podman pull`; not recorded: the machine of E4 had no network.
    pub fn pull(&mut self, image: &str, cancelled: &dyn Fn() -> bool) -> Outcome<()> {
        self.change_watched(&podman(&["pull", image]), cancelled)
            .map(drop)
    }

    /// Asks the registry whether the image is there, changing nothing; not
    /// recorded.
    pub fn probe_registry(&mut self, image: &str) -> Outcome<()> {
        let line = podman(&["manifest", "inspect", &format!("docker://{image}")]);
        let output = self.read(&line)?;
        if output.success() {
            Ok(())
        } else {
            Err(Problem::of_command(&describe(&line), &output))
        }
    }

    /// The id of the stored image `image` names, from `image ls --format json`
    /// (recorded).
    pub fn image_id(&mut self, image: &str) -> Outcome<Option<String>> {
        let line = podman(&["image", "ls", "--format", "json"]);
        let output = self.read(&line)?;
        if !output.success() {
            return Err(Problem::of_command(&describe(&line), &output));
        }
        images::id_of(&output.stdout_text(), image).map_err(Problem::other)
    }

    /// The JSON of what the image declares as volumes: `null` or `{}` for
    /// none. `.Config.Volumes` is the field of the OCI image configuration;
    /// not run on a real podman.
    pub fn image_volumes(&mut self, image: &str) -> Outcome<String> {
        let line = podman(&[
            "image",
            "inspect",
            "--format",
            "{{json .Config.Volumes}}",
            image,
        ]);
        let output = self.read(&line)?;
        if output.success() {
            Ok(output.stdout_text())
        } else {
            Err(Problem::of_command(&describe(&line), &output))
        }
    }

    /// `podman rmi`: an absent image is exit 1 (recorded), so callers ask
    /// [`Driver::image_present`] first.
    pub fn remove_image(&mut self, image: &str) -> Outcome<()> {
        self.change(&podman(&["rmi", image])).map(drop)
    }

    pub fn reload(&mut self) -> Outcome<()> {
        self.change(&systemctl(&["daemon-reload"])).map(drop)
    }

    /// `loaded` when systemd knows the unit, `not-found` when it does not.
    pub fn load_state(&mut self, unit: &str) -> Outcome<String> {
        let line = systemctl(&["show", "--property=LoadState", "--value", unit]);
        let output = self.read(&line)?;
        if output.success() {
            Ok(output.stdout_text().trim().to_owned())
        } else {
            Err(Problem::of_command(&describe(&line), &output))
        }
    }

    /// Whether the unit is `active`; any other state, with any exit code, is
    /// no.
    pub fn is_active(&mut self, unit: &str) -> Outcome<bool> {
        let output = self.read(&systemctl(&["is-active", unit]))?;
        Ok(output.stdout_text().trim() == "active")
    }

    pub fn start(&mut self, unit: &str, cancelled: &dyn Fn() -> bool) -> Outcome<()> {
        self.change_watched(&systemctl(&["start", unit]), cancelled)
            .map(drop)
    }

    pub fn restart(&mut self, unit: &str, cancelled: &dyn Fn() -> bool) -> Outcome<()> {
        self.change_watched(&systemctl(&["restart", unit]), cancelled)
            .map(drop)
    }

    pub fn stop(&mut self, unit: &str) -> Outcome<()> {
        self.change(&systemctl(&["stop", unit])).map(drop)
    }
}
