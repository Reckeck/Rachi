//! The contract of exit codes: every subcommand, every code it can give, and
//! one `error` object whenever it refuses.
//!
//! The subcommands are read from the binary's own help, so one added later
//! has no row here and fails `the_table_has_every_subcommand_and_no_other`.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::process::{Command, Output};

use common::daemon::World;
use common::{ROOT_UID, Sandbox, USER_UID, catalog};
use rachi_agent::ExitCode;
use rachi_agent::testing::{assert_json_error, assert_json_ok};

#[derive(Clone, Copy)]
enum Answer {
    /// The command's own document: it worked, with or without findings.
    Data,
    /// The envelope with this error id.
    Refused(&'static str),
}

#[derive(Clone, Copy)]
struct Row {
    command: &'static str,
    code: u8,
    answer: Answer,
    arguments: &'static [&'static str],
    uid: &'static str,
    system: fn(&Sandbox),
    home_known: bool,
    packages: fn(&World),
}

impl Row {
    const fn with(mut self, arguments: &'static [&'static str]) -> Self {
        self.arguments = arguments;
        self
    }

    const fn on(mut self, system: fn(&Sandbox)) -> Self {
        self.system = system;
        self
    }

    /// What the backends and the manifest of a `pkg` command are like.
    const fn with_packages(mut self, packages: fn(&World)) -> Self {
        self.packages = packages;
        self
    }

    const fn as_user(mut self) -> Self {
        self.uid = USER_UID;
        self
    }

    const fn without_home(mut self) -> Self {
        self.home_known = false;
        self
    }

    fn run(&self, sandbox: &Sandbox) -> Output {
        let mut arguments: Vec<&str> = self.command.split(' ').collect();
        arguments.extend(self.arguments);
        if arguments[0] == "pkg" {
            let world = World::new();
            (self.packages)(&world);
            return world.rachi(&arguments[1..]);
        }
        let mut command = sandbox.command(self.uid, &arguments);
        if !self.home_known {
            command.env_remove("HOME").env_remove("XDG_CONFIG_HOME");
        }
        command.arg("--json").output().expect("rachi starts")
    }
}

const fn row(command: &'static str, code: u8, answer: Answer) -> Row {
    Row {
        command,
        code,
        answer,
        arguments: &[],
        uid: ROOT_UID,
        system: untouched,
        home_known: true,
        packages: |_| {},
    }
}

const fn gives(command: &'static str, code: u8) -> Row {
    row(command, code, Answer::Data)
}

const fn refuses(command: &'static str, code: u8, id: &'static str) -> Row {
    row(command, code, Answer::Refused(id))
}

fn untouched(_sandbox: &Sandbox) {}

fn the_manifest_is_broken(world: &World) {
    world.write_manifest("[pacman");
}

/// One package is there at an older version, another one is wanted.
fn a_package_is_installed(world: &World) {
    world.pacman.put("viewer", "1.0");
    world.write_manifest("[pacman]\npackages = [\"editor\"]\n");
}

fn the_next_change_fails(world: &World) {
    a_package_is_installed(world);
    world.pacman.fail_after(0);
}

fn a_change_needs_a_person(world: &World) {
    a_package_is_installed(world);
    world.need_confirmation();
}

fn a_module_is_installed(sandbox: &Sandbox) {
    sandbox.put(
        "usr/share/rachi/modules/pkg/flatpak.toml",
        "id = \"flatpak\"\nkind = \"pkg\"\ncontract = 1\n",
    );
}

fn a_system_module_is_installed(sandbox: &Sandbox) {
    sandbox.put(
        "usr/share/rachi/modules/shell/fish.toml",
        "id = \"fish\"\nkind = \"shell\"\ncontract = 1\n",
    );
}

fn a_user_module_is_enabled(sandbox: &Sandbox) {
    a_module_is_installed(sandbox);
    sandbox.write_user_modules("schema = 1\nenabled = [\"pkg.flatpak\"]\n");
}

fn the_filesystem_module_is_enabled(sandbox: &Sandbox) {
    sandbox.put(
        "usr/share/rachi/modules/fs/btrfs.toml",
        "id = \"btrfs\"\nkind = \"fs\"\ncontract = 1\n",
    );
    sandbox.put(
        "etc/rachi/modules.toml",
        "schema = 1\nenabled = [\"fs.btrfs\"]\n",
    );
}

fn a_system_module_is_installed_and_enabled(sandbox: &Sandbox) {
    a_system_module_is_installed(sandbox);
    sandbox.put(
        "etc/rachi/modules.toml",
        "schema = 1\nenabled = [\"shell.fish\"]\n",
    );
}

fn a_modules_list_nobody_can_read(sandbox: &Sandbox) {
    sandbox.put("etc/rachi/modules.toml", "enabled = 3\n");
}

fn open_transaction(sandbox: &Sandbox) {
    assert_json_ok(&sandbox.rachi(&["tx", "begin"]), ExitCode::Ok);
}

fn booted_from_a_snapshot(sandbox: &Sandbox) {
    sandbox.put("run/rachi/snapboot", "");
}

fn user_layer_refused_by_the_schema(sandbox: &Sandbox) {
    sandbox.write_user_config("[snapboot]\nhome = \"sometimes\"\n");
}

fn user_layer_differs_from_the_defaults(sandbox: &Sandbox) {
    sandbox.write_user_config("[snapboot]\nhome = \"overlay\"\n");
}

fn open_transaction_and_refused_user_layer(sandbox: &Sandbox) {
    open_transaction(sandbox);
    user_layer_refused_by_the_schema(sandbox);
}

fn home_named_by_the_user_database(sandbox: &Sandbox) {
    sandbox.name_home_in_user_database();
}

fn open_transaction_and_home_in_the_user_database(sandbox: &Sandbox) {
    open_transaction(sandbox);
    sandbox.name_home_in_user_database();
}

fn refused_user_layer_and_home_in_the_user_database(sandbox: &Sandbox) {
    user_layer_refused_by_the_schema(sandbox);
    sandbox.name_home_in_user_database();
}

fn rolled_back_and_not_restarted(sandbox: &Sandbox) {
    sandbox.put("run/rachi/reboot-pending", "");
}

fn transaction_left_by_another_boot(sandbox: &Sandbox) {
    open_transaction(sandbox);
    sandbox.reboot();
}

fn unreadable_snapshots(sandbox: &Sandbox) {
    sandbox.put("sandbox/snapshots.json", "not a store");
}

const HOME_KEY: &str = "snapshots.snapboot.home";

const TABLE: &[Row] = &[
    gives("state", 0),
    refuses("state", 2, "input.invalid").with(&["everything"]),
    gives("doctor", 0),
    refuses("doctor", 2, "input.invalid").with(&["--fix=yes"]),
    refuses("doctor", 3, "auth.required")
        .with(&["--fix"])
        .as_user(),
    gives("doctor", 4).on(booted_from_a_snapshot),
    gives("tx begin", 0),
    refuses("tx begin", 1, "tx.busy").on(open_transaction),
    refuses("tx begin", 1, "system.reboot_pending").on(rolled_back_and_not_restarted),
    refuses("tx begin", 1, "tx.open").on(transaction_left_by_another_boot),
    refuses("tx begin", 2, "input.invalid").with(&["--who", "nobody"]),
    refuses("tx begin", 3, "auth.required").as_user(),
    refuses("tx begin", 5, "system.snapshot_boot").on(booted_from_a_snapshot),
    refuses("tx begin", 6, "module.unsupported").with(&["--home"]),
    gives("tx commit", 0).on(open_transaction),
    gives("tx commit", 0)
        .on(open_transaction_and_home_in_the_user_database)
        .without_home(),
    refuses("tx commit", 1, "internal.error")
        .on(open_transaction)
        .without_home(),
    refuses("tx commit", 1, "tx.none"),
    refuses("tx commit", 1, "system.reboot_pending").on(rolled_back_and_not_restarted),
    refuses("tx commit", 2, "input.invalid").with(&["now"]),
    refuses("tx commit", 3, "auth.required")
        .on(open_transaction)
        .as_user(),
    refuses("tx commit", 4, "config.invalid").on(open_transaction_and_refused_user_layer),
    refuses("tx commit", 5, "system.snapshot_boot").on(booted_from_a_snapshot),
    gives("tx rollback", 0).on(open_transaction),
    refuses("tx rollback", 1, "tx.none"),
    refuses("tx rollback", 1, "system.reboot_pending").on(rolled_back_and_not_restarted),
    refuses("tx rollback", 2, "tx.unknown").with(&["20260101-000000-0001"]),
    refuses("tx rollback", 2, "input.invalid").with(&["not an id"]),
    refuses("tx rollback", 3, "auth.required")
        .on(open_transaction)
        .as_user(),
    refuses("tx rollback", 5, "system.snapshot_boot").on(booted_from_a_snapshot),
    gives("tx list", 0),
    gives("tx list", 0).as_user(),
    refuses("tx list", 1, "internal.error").on(unreadable_snapshots),
    refuses("tx list", 2, "input.invalid").with(&["--all"]),
    gives("config get", 0).with(&[HOME_KEY]),
    refuses("config get", 1, "internal.error")
        .with(&[HOME_KEY])
        .without_home(),
    refuses("config get", 2, "config.unknown_key").with(&["snapshots.no.such"]),
    refuses("config get", 2, "input.invalid"),
    refuses("config get", 4, "config.invalid")
        .with(&[HOME_KEY])
        .on(user_layer_refused_by_the_schema),
    gives("config set", 0).with(&[HOME_KEY, "overlay"]),
    refuses("config set", 1, "internal.error")
        .with(&[HOME_KEY, "overlay"])
        .without_home(),
    refuses("config set", 2, "config.unknown_key").with(&["snapshots.no.such", "1"]),
    refuses("config set", 2, "input.invalid").with(&[HOME_KEY, "sometimes"]),
    gives("config validate", 0),
    gives("config validate", 0)
        .on(home_named_by_the_user_database)
        .without_home(),
    refuses("config validate", 1, "internal.error").without_home(),
    refuses("config validate", 2, "input.invalid").with(&["snapshots"]),
    gives("config validate", 4).on(user_layer_refused_by_the_schema),
    gives("config validate", 4)
        .on(refused_user_layer_and_home_in_the_user_database)
        .without_home(),
    gives("config diff", 0),
    refuses("config diff", 1, "internal.error").without_home(),
    refuses("config diff", 2, "input.invalid").with(&["snapshots"]),
    gives("config diff", 4).on(user_layer_differs_from_the_defaults),
    refuses("config diff", 4, "config.invalid").on(user_layer_refused_by_the_schema),
    gives("config reset", 0).on(user_layer_differs_from_the_defaults),
    refuses("config reset", 1, "internal.error").without_home(),
    refuses("config reset", 2, "config.unknown_key").with(&["snapshots.no.such"]),
    gives("pkg search", 0).with(&["editor"]),
    refuses("pkg search", 2, "input.invalid"),
    refuses("pkg search", 6, "module.unsupported").with(&["editor", "--via", "flatpak"]),
    gives("pkg info", 0).with(&["editor"]),
    refuses("pkg info", 2, "pkg.not_found").with(&["nobody"]),
    refuses("pkg info", 6, "module.unsupported").with(&["editor", "--via", "flatpak"]),
    gives("pkg list", 0),
    refuses("pkg list", 2, "input.invalid").with(&["--via", "nobody"]),
    refuses("pkg list", 6, "module.unsupported").with(&["--via", "flatpak"]),
    gives("pkg diff", 0),
    refuses("pkg diff", 2, "input.invalid").with(&["everything"]),
    refuses("pkg diff", 4, "pkg.manifest_invalid").with_packages(the_manifest_is_broken),
    gives("pkg install", 0).with(&["editor"]),
    refuses("pkg install", 1, "pkg.failed")
        .with(&["editor"])
        .with_packages(the_next_change_fails),
    refuses("pkg install", 2, "pkg.not_found").with(&["nobody"]),
    refuses("pkg install", 3, "auth.required")
        .with(&["editor"])
        .with_packages(World::need_confirmation),
    refuses("pkg install", 4, "pkg.manifest_invalid")
        .with(&["editor"])
        .with_packages(the_manifest_is_broken),
    refuses("pkg install", 6, "module.unsupported").with(&["editor", "--via", "flatpak"]),
    gives("pkg remove", 0)
        .with(&["viewer"])
        .with_packages(a_package_is_installed),
    refuses("pkg remove", 1, "pkg.failed")
        .with(&["viewer"])
        .with_packages(the_next_change_fails),
    refuses("pkg remove", 2, "input.invalid"),
    refuses("pkg remove", 3, "auth.required")
        .with(&["viewer"])
        .with_packages(a_change_needs_a_person),
    refuses("pkg remove", 4, "pkg.manifest_invalid")
        .with(&["viewer"])
        .with_packages(the_manifest_is_broken),
    refuses("pkg remove", 6, "module.unsupported").with(&["viewer", "--via", "flatpak"]),
    gives("pkg update", 0),
    refuses("pkg update", 1, "pkg.failed").with_packages(the_next_change_fails),
    refuses("pkg update", 2, "input.invalid").with(&["everything"]),
    refuses("pkg update", 3, "auth.required").with_packages(a_change_needs_a_person),
    refuses("pkg update", 4, "pkg.manifest_invalid").with_packages(the_manifest_is_broken),
    refuses("pkg update", 6, "module.unsupported").with(&["--via", "flatpak"]),
    gives("pkg sync", 0),
    refuses("pkg sync", 1, "pkg.failed").with_packages(the_next_change_fails),
    refuses("pkg sync", 2, "input.invalid").with(&["everything"]),
    refuses("pkg sync", 3, "auth.required").with_packages(a_change_needs_a_person),
    refuses("pkg sync", 4, "pkg.manifest_invalid").with_packages(the_manifest_is_broken),
    gives("module list", 0),
    gives("module list", 0).on(a_module_is_installed),
    refuses("module list", 2, "input.invalid").with(&["everything"]),
    refuses("module list", 4, "module.config_invalid").on(a_modules_list_nobody_can_read),
    gives("module info", 0)
        .with(&["pkg.flatpak"])
        .on(a_module_is_installed),
    refuses("module info", 2, "input.invalid"),
    refuses("module info", 4, "module.config_invalid")
        .with(&["pkg.flatpak"])
        .on(a_modules_list_nobody_can_read),
    refuses("module info", 2, "module.not_installed").with(&["pkg.flatpak"]),
    gives("module enable", 0)
        .with(&["pkg.flatpak"])
        .on(a_module_is_installed)
        .as_user(),
    refuses("module enable", 1, "internal.error")
        .with(&["pkg.flatpak"])
        .on(a_module_is_installed)
        .as_user()
        .without_home(),
    refuses("module enable", 2, "input.invalid"),
    refuses("module enable", 2, "module.not_installed")
        .with(&["pkg.flatpak"])
        .as_user(),
    refuses("module enable", 3, "auth.required")
        .with(&["shell.fish"])
        .on(a_system_module_is_installed)
        .as_user(),
    gives("module disable", 0)
        .with(&["pkg.flatpak"])
        .on(a_user_module_is_enabled)
        .as_user(),
    refuses("module disable", 1, "module.protected")
        .with(&["fs.btrfs"])
        .on(the_filesystem_module_is_enabled),
    refuses("module disable", 2, "input.invalid"),
    refuses("module disable", 2, "module.not_installed")
        .with(&["pkg.flatpak"])
        .as_user(),
    refuses("module disable", 3, "auth.required")
        .with(&["shell.fish"])
        .on(a_system_module_is_installed_and_enabled)
        .as_user(),
    gives("schema", 0).with(&["errors"]),
    refuses("schema", 2, "input.invalid").with(&["nothing"]),
];

fn rachi(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rachi"))
        .args(arguments)
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .output()
        .expect("rachi starts")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("the output is UTF-8")
}

fn words(path: &str) -> Vec<&str> {
    path.split(' ').filter(|word| !word.is_empty()).collect()
}

/// The names under `Commands:` in the help of `path`, clap's own `help` left out.
fn children(path: &str) -> Vec<String> {
    let mut arguments = words(path);
    arguments.push("--help");
    let help = text(&rachi(&arguments).stdout);
    help.lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| *name != "help")
        .map(|name| format!("{path} {name}").trim().to_owned())
        .collect()
}

struct Commands {
    /// What is run: `tx begin`.
    leaves: BTreeSet<String>,
    /// What only holds other commands: the binary itself, `tx`.
    groups: BTreeSet<String>,
}

fn commands() -> Commands {
    let mut found = Commands {
        leaves: BTreeSet::new(),
        groups: BTreeSet::new(),
    };
    let mut waiting = vec![String::new()];
    while let Some(path) = waiting.pop() {
        let below = children(&path);
        if below.is_empty() {
            found.leaves.insert(path);
        } else {
            found.groups.insert(path);
            waiting.extend(below);
        }
    }
    assert!(
        found.leaves.contains("state") && found.groups.contains(""),
        "the help of rachi no longer lists its commands the way this test reads them"
    );
    found
}

fn codes_of_the_table() -> BTreeMap<String, BTreeSet<u8>> {
    let mut codes: BTreeMap<String, BTreeSet<u8>> = BTreeMap::new();
    for row in TABLE {
        codes
            .entry(row.command.to_owned())
            .or_default()
            .insert(row.code);
    }
    codes
}

#[test]
fn the_table_has_every_subcommand_and_no_other() {
    let in_the_table: BTreeSet<String> = codes_of_the_table().into_keys().collect();
    assert_eq!(
        in_the_table,
        commands().leaves,
        "left: the commands of the table; right: the commands of the binary"
    );
}

#[test]
fn every_subcommand_has_a_row_for_success_and_one_for_invalid_input() {
    for (command, codes) in codes_of_the_table() {
        assert!(
            codes.contains(&0) && codes.contains(&2),
            "`{command}` has rows for {codes:?} only"
        );
    }
}

#[test]
fn every_row_exits_with_its_code_and_prints_one_document() {
    for row in TABLE {
        let sandbox = Sandbox::new();
        (row.system)(&sandbox);
        let output = row.run(&sandbox);
        let told = format!("`{}` {:?}", row.command, row.arguments);
        assert_eq!(
            output.status.code(),
            Some(i32::from(row.code)),
            "{told}; stdout: {}; stderr: {}",
            text(&output.stdout),
            text(&output.stderr)
        );
        match row.answer {
            Answer::Data => {
                let code = ExitCode::try_from(row.code).expect("a code of the contract");
                assert_json_ok(&output, code);
            }
            Answer::Refused(id) => {
                assert_json_error(&output, &catalog(), id);
            }
        }
    }
}

#[test]
fn every_code_of_the_contract_is_given_by_some_command() {
    let given: BTreeSet<u8> = TABLE.iter().map(|row| row.code).collect();
    let published: BTreeSet<u8> = ExitCode::ALL.iter().map(|code| code.as_u8()).collect();
    assert_eq!(given, published);
}

#[test]
fn an_unknown_value_is_code_2_and_a_known_one_the_system_lacks_is_code_6() {
    let sandbox = Sandbox::new();
    let unknown = assert_json_error(
        &sandbox.rachi(&["tx", "begin", "--who", "nobody"]),
        &catalog(),
        "input.invalid",
    );
    assert_eq!(unknown.error.code, ExitCode::InvalidInput);
    assert_eq!(unknown.error.details["value"], "nobody");
    assert_eq!(unknown.error.details["expected"], "user, agent, app");

    let lacking = assert_json_error(
        &sandbox.rachi(&["tx", "begin", "--home"]),
        &catalog(),
        "module.unsupported",
    );
    assert_eq!(lacking.error.code, ExitCode::Unsupported);
    assert_eq!(lacking.error.details["module"], "fs.mem");
}

#[test]
fn a_flag_nobody_knows_is_the_envelope_under_json_and_usage_without_it() {
    let found = commands();
    for path in found.leaves.iter().chain(&found.groups) {
        let mut arguments = words(path);
        arguments.push("--no-such-flag");

        let plain = rachi(&arguments);
        assert_eq!(plain.status.code(), Some(2), "`{path}`");
        assert_eq!(text(&plain.stdout), "", "`{path}`");
        let complaint = text(&plain.stderr);
        assert!(
            complaint.contains("--no-such-flag") && complaint.contains("Usage:"),
            "`{path}` told a person: {complaint}"
        );

        arguments.push("--json");
        let json = rachi(&arguments);
        let refusal = assert_json_error(&json, &catalog(), "input.invalid");
        assert_eq!(refusal.error.details["argument"], "--no-such-flag");
        assert_eq!(text(&json.stderr), "", "`{path}`");
    }
}

#[test]
fn a_group_without_its_subcommand_is_invalid_input() {
    for path in commands().groups {
        let mut arguments = words(&path);
        let plain = rachi(&arguments);
        assert_eq!(plain.status.code(), Some(2), "`{path}`");
        assert_eq!(text(&plain.stdout), "", "`{path}`");
        assert!(text(&plain.stderr).contains("Usage:"), "`{path}`");

        arguments.push("--json");
        let refusal = assert_json_error(&rachi(&arguments), &catalog(), "input.invalid");
        assert!(
            refusal.error.message.contains("subcommand"),
            "`{path}`: {}",
            refusal.error.message
        );
    }
}

#[test]
fn help_and_version_are_code_0_with_and_without_json() {
    let found = commands();
    let mut asked: Vec<Vec<&str>> = vec![vec!["--version"], vec!["help"]];
    for path in found.leaves.iter().chain(&found.groups) {
        let mut arguments = words(path);
        arguments.push("--help");
        asked.push(arguments);
    }
    for mut arguments in asked {
        for json in [false, true] {
            if json {
                arguments.insert(0, "--json");
            }
            let output = rachi(&arguments);
            assert_eq!(output.status.code(), Some(0), "{arguments:?}");
            assert!(!output.stdout.is_empty(), "{arguments:?}");
            assert_eq!(text(&output.stderr), "", "{arguments:?}");
        }
    }
}

#[test]
fn every_schema_is_one_document() {
    let help = text(&rachi(&["schema", "--help"]).stdout);
    let (_, listed) = help
        .split_once("[possible values: ")
        .expect("the help of `schema` lists its names");
    let (listed, _) = listed.split_once(']').expect("the list ends");
    let names: Vec<&str> = listed.split(", ").collect();
    assert!(names.contains(&"errors"), "{names:?}");
    for name in names {
        for arguments in [&["schema", name][..], &["schema", name, "--json"]] {
            assert_json_ok(&rachi(arguments), ExitCode::Ok);
        }
    }
}

/// The command a row of the README's table is about and the codes it lists.
fn readme_row(line: &str, known: &BTreeSet<String>) -> Option<(String, BTreeSet<u8>)> {
    let mut cells = line.strip_prefix("| `rachi ")?.split(" | ");
    let usage = cells.next()?;
    let command = known
        .iter()
        .filter(|command| usage.starts_with(command.as_str()))
        .max_by_key(|command| command.len())?;
    let codes = cells
        .nth(1)?
        .split(", ")
        .map(|code| code.trim().parse().expect("a code in the README"))
        .collect();
    Some((command.clone(), codes))
}

#[test]
fn the_readme_lists_the_codes_of_the_table() {
    let readme = include_str!("../README.md");
    let known = commands().leaves;
    let mut listed: BTreeMap<String, BTreeSet<u8>> = BTreeMap::new();
    for (command, codes) in readme.lines().filter_map(|line| readme_row(line, &known)) {
        let earlier = listed.insert(command.clone(), codes);
        assert!(earlier.is_none(), "`{command}` has two rows in the README");
    }
    assert_eq!(
        listed,
        codes_of_the_table(),
        "left: README.md; right: the table of this test"
    );
}
