//! `packages.toml`: reading by shape, editing in place, one test per finding.

use std::collections::BTreeMap;
use std::path::Path;

use proptest::prelude::*;
use rachi_host::FakeHost;
use rachi_paths::UserPaths;
use rachi_pkg_core::manifest::{Applied, Finding, Manifest, Shape};
use rachi_pkg_core::types::{BackendId, PkgRef};
use serde_json::json;

fn id(text: &str) -> BackendId {
    BackendId::new(text).unwrap()
}

fn pkg(backend: &str, name: &str) -> PkgRef {
    PkgRef::new(id(backend), name)
}

fn parse(text: &str) -> Manifest {
    Manifest::from_bytes(Path::new("packages.toml"), text.as_bytes()).unwrap()
}

fn findings(text: &str) -> Vec<Finding> {
    Manifest::from_bytes(Path::new("packages.toml"), text.as_bytes()).unwrap_err()
}

fn only_finding(bytes: &[u8]) -> Finding {
    let mut found = Manifest::from_bytes(Path::new("packages.toml"), bytes).unwrap_err();
    assert_eq!(found.len(), 1, "{found:?}");
    found.remove(0)
}

const SPEC_EXAMPLE: &str = r#"[pacman]
packages = ["neovim", "ripgrep"]

[aur]
packages = ["visual-studio-code-bin"]

[flatpak]
remote = "flathub"
packages = ["org.telegram.desktop"]

[[box]]
name = "ubuntu"
image = "docker.io/library/ubuntu:24.04"
packages = ["build-essential"]
export = ["code"]

[mise]
tools = { rust = "stable", node = "lts" }

[[oci]]
name = "postgres"
image = "docker.io/library/postgres:17"
quadlet = true
"#;

#[test]
fn the_example_of_the_specification_is_read_by_shape() {
    let manifest = parse(SPEC_EXAMPLE);
    let shapes: Vec<(String, Shape)> = manifest
        .sections()
        .into_iter()
        .map(|section| (section.backend.to_string(), section.shape))
        .collect();
    assert_eq!(
        shapes,
        [
            ("pacman".to_owned(), Shape::Packages),
            ("aur".to_owned(), Shape::Packages),
            ("flatpak".to_owned(), Shape::Packages),
            ("box".to_owned(), Shape::Tables),
            ("mise".to_owned(), Shape::Tools),
            ("oci".to_owned(), Shape::Tables),
        ]
    );
    assert_eq!(
        manifest.wanted(&id("pacman")),
        [pkg("pacman", "neovim"), pkg("pacman", "ripgrep")]
    );
    assert_eq!(
        manifest.wanted(&id("flatpak")),
        [pkg("flatpak", "org.telegram.desktop").with_setting("remote", "flathub")]
    );
    assert_eq!(
        manifest.wanted(&id("box")),
        [pkg("box", "ubuntu")
            .at("docker.io/library/ubuntu:24.04")
            .with_setting("packages", json!(["build-essential"]))
            .with_setting("export", json!(["code"]))]
    );
    assert_eq!(
        manifest.wanted(&id("mise")),
        [
            pkg("mise", "rust").at("stable"),
            pkg("mise", "node").at("lts")
        ]
    );
    assert_eq!(
        manifest.wanted(&id("oci")),
        [pkg("oci", "postgres")
            .at("docker.io/library/postgres:17")
            .with_setting("quadlet", true)]
    );
    assert!(manifest.wanted(&id("snap")).is_empty());
}

#[test]
fn the_shape_decides_not_the_id() {
    let manifest = parse("[whatever]\npackages = [\"a\"]\n[other]\ntools = { x = \"1\" }\n");
    assert_eq!(manifest.wanted(&id("whatever")), [pkg("whatever", "a")]);
    assert_eq!(manifest.wanted(&id("other")), [pkg("other", "x").at("1")]);
}

#[test]
fn a_tool_with_a_table_has_a_version_and_settings() {
    let manifest = parse(
        "[mise]\n[mise.tools]\nrust = \"stable\"\n[mise.tools.other]\nversion = \"1\"\nurl = \"u\"\nchecksum = \"c\"\n[mise.tools.bare]\nurl = \"v\"\n",
    );
    assert_eq!(
        manifest.wanted(&id("mise")),
        [
            pkg("mise", "rust").at("stable"),
            pkg("mise", "other")
                .at("1")
                .with_setting("url", "u")
                .with_setting("checksum", "c"),
            pkg("mise", "bare").with_setting("url", "v"),
        ]
    );
}

#[test]
fn a_missing_file_is_an_empty_manifest() {
    let mut host = FakeHost::new();
    let manifest =
        Manifest::read(&mut host, Path::new("/home/u/.config/rachi/packages.toml")).unwrap();
    assert!(manifest.sections().is_empty());
}

#[test]
fn the_file_is_read_and_written_where_the_paths_say() {
    let user = UserPaths::from_lookup(|name| (name == "HOME").then(|| "/home/u".into())).unwrap();
    let host = FakeHost::new();
    let mut manifest = Manifest::read(&mut host.clone(), &user.packages_manifest()).unwrap();
    manifest.add(&pkg("pacman", "neovim"), Shape::default());
    manifest.write(&mut host.clone()).unwrap();
    assert_eq!(
        host.file("/home/u/.config/rachi/packages.toml").unwrap(),
        b"[pacman]\npackages = [\"neovim\"]\n"
    );
    let again = Manifest::read(&mut host.clone(), &user.packages_manifest()).unwrap();
    assert_eq!(again.wanted(&id("pacman")), [pkg("pacman", "neovim")]);

    let mut applied = Applied::read(&mut host.clone(), &user.packages_applied()).unwrap();
    applied.record(&pkg("pacman", "neovim"));
    applied.write(&mut host.clone()).unwrap();
    assert!(
        host.file("/home/u/.local/state/rachi/packages.applied.toml")
            .is_some()
    );
}

#[test]
fn bad_utf8_is_a_finding() {
    let finding = only_finding(b"[pacman]\npackages = [\"\xff\"]\n");
    assert_eq!(
        (finding.key.as_str(), finding.message.as_str()),
        ("<file>", "not UTF-8")
    );
}

#[test]
fn bad_toml_is_a_finding() {
    let finding = only_finding(b"[pacman\npackages = []\n");
    assert_eq!(finding.key, "<file>");
}

#[test]
fn a_section_that_is_no_backend_id_is_a_finding() {
    let finding = only_finding(b"[Not_An_Id]\npackages = []\n");
    assert_eq!(finding.key, "Not_An_Id");
}

#[test]
fn a_section_of_no_known_shape_is_a_finding() {
    let finding = only_finding(b"[pacman]\nremote = \"x\"\n");
    assert_eq!(finding.key, "pacman");
    assert!(finding.message.contains("neither"));
}

#[test]
fn a_section_of_two_shapes_is_a_finding() {
    let finding = only_finding(b"[pacman]\npackages = []\ntools = {}\n");
    assert_eq!(finding.key, "pacman");
    assert!(finding.message.contains("both"));
}

#[test]
fn a_section_of_a_wrong_type_is_a_finding() {
    let finding = only_finding(b"pacman = 3\n");
    assert_eq!(finding.key, "pacman");
}

#[test]
fn packages_that_are_no_list_are_a_finding() {
    let finding = only_finding(b"[pacman]\npackages = \"a\"\n");
    assert_eq!(finding.key, "pacman.packages");
}

#[test]
fn a_package_that_is_no_string_is_a_finding() {
    let finding = only_finding(b"[pacman]\npackages = [\"a\", 2]\n");
    assert_eq!(finding.key, "pacman.packages[1]");
}

#[test]
fn an_empty_name_is_a_finding() {
    let finding = only_finding(b"[pacman]\npackages = [\"\"]\n");
    assert_eq!(finding.key, "pacman.packages[0]");
}

#[test]
fn a_name_twice_is_a_finding() {
    let finding = only_finding(b"[pacman]\npackages = [\"a\", \"b\", \"a\"]\n");
    assert_eq!(finding.key, "pacman.packages[2]");
    assert!(finding.message.contains("twice"));
}

#[test]
fn a_tool_of_a_wrong_type_is_a_finding() {
    let finding = only_finding(b"[mise]\ntools = { rust = 1 }\n");
    assert_eq!(finding.key, "mise.tools.rust");
}

#[test]
fn tools_that_are_no_table_are_a_finding() {
    let finding = only_finding(b"[mise]\ntools = [\"rust\"]\n");
    assert_eq!(finding.key, "mise.tools");
}

#[test]
fn a_tool_version_that_is_no_string_is_a_finding() {
    let finding = only_finding(b"[mise]\ntools = { rust = { version = 1 } }\n");
    assert_eq!(finding.key, "mise.tools.rust.version");
}

#[test]
fn an_entry_without_a_name_is_a_finding() {
    let finding = only_finding(b"[[box]]\nimage = \"i\"\n");
    assert_eq!(finding.key, "box[0].name");
}

#[test]
fn an_image_that_is_no_string_is_a_finding() {
    let finding = only_finding(b"[[box]]\nname = \"a\"\nimage = 4\n");
    assert_eq!(finding.key, "box[0].image");
}

#[test]
fn an_entry_name_twice_is_a_finding() {
    let finding =
        only_finding(b"[[box]]\nname = \"a\"\n[[box]]\nname = \"b\"\n[[box]]\nname = \"a\"\n");
    assert_eq!(finding.key, "box[2].name");
}

#[test]
fn every_finding_is_listed_not_only_the_first() {
    let found = findings("[pacman]\npackages = [1]\n[mise]\ntools = 3\n");
    assert_eq!(found.len(), 2);
}

#[test]
fn an_invalid_file_is_an_error_that_leaves_it_alone() {
    let path = Path::new("/home/u/.config/rachi/packages.toml");
    let host = FakeHost::new().with_file(path, "[pacman]\npackages = 3\n");
    let error = Manifest::read(&mut host.clone(), path).unwrap_err();
    assert_eq!(error.id(), "pkg.manifest_invalid");
    assert_eq!(error.code().as_u8(), 4);
    assert_eq!(error.details()["path"], path.display().to_string());
    assert!(
        error.details()["reason"]
            .as_str()
            .unwrap()
            .contains("pacman.packages")
    );
    assert_eq!(error.details()["findings"][0]["key"], "pacman.packages");
    assert!(error.missing_details().is_empty());
    assert_eq!(host.file(path).unwrap(), b"[pacman]\npackages = 3\n");
    assert!(host.transcript().is_empty());
}

const WITH_COMMENTS: &str = r#"# my machine
[pacman]
# the editor
packages = ["neovim", "ripgrep"] # tools

[flatpak]
remote = "flathub" # the only remote
packages = [
    "org.telegram.desktop",
    "org.mozilla.firefox",
]

[mise]
tools = { rust = "stable", node = "lts" } # runtimes

[[box]]
name = "ubuntu"
image = "ubuntu:24.04"
export = ["code"]

[x-unknown]
whatever = 1
"#;

#[test]
fn an_unknown_section_is_a_finding_but_unknown_keys_are_not() {
    assert!(Manifest::from_bytes(Path::new("p"), WITH_COMMENTS.as_bytes()).is_err());
    let text = WITH_COMMENTS.replace("[x-unknown]\nwhatever = 1\n", "");
    let text = text.replace(
        "export = [\"code\"]\n",
        "export = [\"code\"]\nunknown_key = 1\n",
    );
    assert!(Manifest::from_bytes(Path::new("p"), text.as_bytes()).is_ok());
}

fn commented() -> Manifest {
    parse(&WITH_COMMENTS.replace(
        "[x-unknown]\nwhatever = 1\n",
        "[x-unknown]\npackages = []\n",
    ))
}

#[test]
fn adding_to_one_section_leaves_the_rest_byte_for_byte() {
    let mut manifest = commented();
    let before = manifest.text();
    assert!(manifest.add(&pkg("pacman", "fd"), Shape::default()));
    assert_eq!(
        manifest.text(),
        before.replace(
            "packages = [\"neovim\", \"ripgrep\"] # tools",
            "packages = [\"neovim\", \"ripgrep\", \"fd\"] # tools"
        )
    );
}

#[test]
fn a_list_written_over_lines_gets_the_new_name_on_its_own_line() {
    let mut manifest = commented();
    let before = manifest.text();
    manifest.add(&pkg("flatpak", "org.gimp.GIMP"), Shape::default());
    assert_eq!(
        manifest.text(),
        before.replace(
            "    \"org.mozilla.firefox\",\n",
            "    \"org.mozilla.firefox\",\n    \"org.gimp.GIMP\",\n"
        )
    );
}

#[test]
fn adding_what_is_there_changes_nothing() {
    let mut manifest = commented();
    let before = manifest.text();
    assert!(!manifest.add(&pkg("pacman", "neovim"), Shape::default()));
    assert!(!manifest.remove(&pkg("pacman", "absent")));
    assert!(!manifest.remove(&pkg("nothing", "absent")));
    assert_eq!(manifest.text(), before);
}

#[test]
fn another_version_replaces_the_version_and_keeps_the_comment() {
    let mut manifest = commented();
    let before = manifest.text();
    manifest.add(&pkg("mise", "node").at("22"), Shape::Tools);
    assert_eq!(
        manifest.text(),
        before.replace("node = \"lts\"", "node = \"22\"")
    );
    assert_eq!(
        manifest.wanted(&id("mise"))[1].version.as_deref(),
        Some("22")
    );
    manifest.add(&pkg("box", "ubuntu").at("ubuntu:26.04"), Shape::Tables);
    assert!(manifest.text().contains("image = \"ubuntu:26.04\"\nexport"));
}

#[test]
fn settings_are_merged_into_a_tool_and_an_entry() {
    let mut manifest = commented();
    manifest.add(&pkg("mise", "rust").with_setting("url", "u"), Shape::Tools);
    let wanted = manifest.wanted(&id("mise"));
    let rust = wanted
        .iter()
        .find(|package| package.name == "rust")
        .unwrap();
    assert_eq!(rust.version.as_deref(), Some("stable"));
    assert_eq!(rust.settings["url"], "u");
    manifest.add(
        &pkg("box", "ubuntu").with_setting("export", json!(["code", "ls"])),
        Shape::Tables,
    );
    assert_eq!(
        manifest.wanted(&id("box"))[0].settings["export"],
        json!(["code", "ls"])
    );
}

#[test]
fn removing_leaves_the_rest_byte_for_byte() {
    let mut manifest = commented();
    let before = manifest.text();
    assert!(manifest.remove(&pkg("pacman", "ripgrep")));
    assert_eq!(
        manifest.text(),
        before.replace("[\"neovim\", \"ripgrep\"]", "[\"neovim\"]")
    );
    assert!(manifest.remove(&pkg("pacman", "neovim")));
    assert!(manifest.text().contains("packages = [] # tools"));
    assert!(manifest.remove(&pkg("mise", "node")));
    assert!(
        manifest
            .text()
            .contains("tools = { rust = \"stable\" } # runtimes")
    );
    assert!(manifest.remove(&pkg("box", "ubuntu")));
    assert!(!manifest.text().contains("ubuntu"));
    assert!(manifest.text().contains("[x-unknown]"));
}

#[test]
fn removing_the_first_name_keeps_the_spacing_of_the_list() {
    let mut manifest = commented();
    manifest.remove(&pkg("pacman", "neovim"));
    assert!(manifest.text().contains("packages = [\"ripgrep\"] # tools"));
}

#[test]
fn a_new_section_is_made_in_the_shape_asked() {
    let mut manifest = Manifest::empty(Path::new("p"));
    manifest.add(&pkg("pacman", "neovim"), Shape::default());
    manifest.add(&pkg("mise", "node").at("lts"), Shape::Tools);
    manifest.add(
        &pkg("box", "ubuntu")
            .at("ubuntu:24.04")
            .with_setting("export", json!(["code"])),
        Shape::Tables,
    );
    manifest.add(
        &pkg("flatpak", "a").with_setting("remote", "flathub"),
        Shape::Packages,
    );
    assert_eq!(
        manifest.text(),
        "[pacman]\npackages = [\"neovim\"]\n\n[mise]\ntools = { node = \"lts\" }\n\n[[box]]\nname = \"ubuntu\"\nimage = \"ubuntu:24.04\"\nexport = [\"code\"]\n\n[flatpak]\nremote = \"flathub\"\npackages = [\"a\"]\n"
    );
    let again = parse(&manifest.text());
    assert_eq!(again.sections().len(), 4);
}

#[test]
fn a_tool_without_a_version_is_the_latest() {
    let mut manifest = Manifest::empty(Path::new("p"));
    manifest.add(&pkg("mise", "node"), Shape::Tools);
    assert_eq!(
        manifest.wanted(&id("mise"))[0].version.as_deref(),
        Some("latest")
    );
}

#[test]
fn an_existing_section_keeps_its_shape() {
    let mut manifest = commented();
    manifest.add(&pkg("pacman", "fd").at("1"), Shape::Tools);
    assert_eq!(manifest.wanted(&id("pacman")).len(), 3);
    assert!(
        manifest
            .wanted(&id("pacman"))
            .iter()
            .all(|package| package.version.is_none())
    );
}

fn names() -> impl Strategy<Value = String> {
    "[a-z][a-z0-9._-]{0,8}"
}

fn settings() -> impl Strategy<Value = BTreeMap<String, serde_json::Value>> {
    proptest::collection::btree_map(
        prop::sample::select(vec!["remote", "url", "checksum", "export", "quadlet"])
            .prop_map(str::to_owned),
        prop_oneof![
            "[a-z0-9:/.]{0,12}".prop_map(|text| json!(text)),
            any::<bool>().prop_map(|flag| json!(flag)),
            (-1000_i64..1000).prop_map(|number| json!(number)),
            proptest::collection::vec("[a-z]{1,5}", 0..3).prop_map(|list| json!(list)),
        ],
        0..3,
    )
}

fn version() -> impl Strategy<Value = String> {
    "[a-z0-9][a-z0-9:/._-]{0,12}"
}

/// One section the way a person could have written it, with what must be read back.
fn section(backend: &'static str) -> impl Strategy<Value = (Shape, Vec<PkgRef>)> {
    let entries = |with_version: BoxedStrategy<Option<String>>, with_settings: bool| {
        proptest::collection::btree_map(
            names(),
            (
                with_version,
                if with_settings {
                    settings().boxed()
                } else {
                    Just(BTreeMap::new()).boxed()
                },
            ),
            0..5,
        )
        .prop_map(move |map| {
            map.into_iter()
                .map(|(name, (version, settings))| {
                    let mut package = pkg(backend, &name);
                    package.version = version;
                    package.settings = settings.into_iter().collect();
                    package
                })
                .collect::<Vec<_>>()
        })
    };
    let shared = (proptest::collection::btree_set(names(), 1..5), settings()).prop_map(
        move |(names, settings)| {
            let packages = names
                .into_iter()
                .map(|name| {
                    let mut package = pkg(backend, &name);
                    package.settings = settings.clone().into_iter().collect();
                    package
                })
                .collect();
            (Shape::Packages, packages)
        },
    );
    let tools =
        entries(version().prop_map(Some).boxed(), true).prop_map(|list| (Shape::Tools, list));
    let tables = entries(proptest::option::of(version()).boxed(), true)
        .prop_map(|list| (Shape::Tables, list));
    prop_oneof![shared, tools, tables]
}

proptest! {
    #[test]
    fn what_is_written_is_read_back(
        pacman in section("pacman"),
        flatpak in section("flatpak"),
        mise in section("mise"),
    ) {
        let mut manifest = Manifest::empty(Path::new("packages.toml"));
        for (shape, packages) in [&pacman, &flatpak, &mise] {
            for package in packages {
                manifest.add(package, *shape);
            }
        }
        let mut host = FakeHost::new();
        manifest.write(&mut host).unwrap();
        let read = Manifest::read(&mut host, Path::new("packages.toml")).unwrap();
        for (shape, packages) in [&pacman, &flatpak, &mise] {
            let mut expected = packages.clone();
            expected.sort_by(|left, right| left.name.cmp(&right.name));
            let mut found = read.wanted(&expected.first().map_or(id("pacman"), |first| first.backend.clone()));
            found.sort_by(|left, right| left.name.cmp(&right.name));
            if !packages.is_empty() {
                prop_assert_eq!(&found, &expected, "{:?}\n{}", shape, read.text());
            }
        }
        prop_assert_eq!(read.text(), manifest.text());
    }

    #[test]
    fn adding_a_name_and_removing_it_again_restores_the_text(name in "z[a-z0-9]{0,8}") {
        let mut manifest = commented();
        let before = manifest.text();
        for backend in ["pacman", "flatpak"] {
            let package = pkg(backend, &name);
            prop_assert!(manifest.add(&package, Shape::default()));
            prop_assert!(manifest.remove(&package));
            prop_assert_eq!(manifest.text(), before.clone());
        }
    }
}

fn applied_path() -> &'static Path {
    Path::new("/home/u/.local/state/rachi/packages.applied.toml")
}

#[test]
fn the_record_of_what_was_applied_is_read_back() {
    let mut host = FakeHost::new();
    let mut applied = Applied::read(&mut host, applied_path()).unwrap();
    assert!(applied.packages().is_empty());
    let node = pkg("mise", "node").at("lts");
    let telegram = pkg("flatpak", "org.telegram.desktop").with_setting("remote", "flathub");
    applied.record(&node);
    applied.record(&telegram);
    applied.record(&pkg("pacman", "neovim"));
    applied.write(&mut host).unwrap();
    let read = Applied::read(&mut host, applied_path()).unwrap();
    assert_eq!(read, applied);
    assert_eq!(read.get(&id("mise"), "node"), Some(node));
    assert_eq!(
        read.get(&id("flatpak"), "org.telegram.desktop"),
        Some(telegram.clone())
    );
    assert_eq!(read.packages().len(), 3);
    let mut read = read;
    assert!(read.forget(&telegram));
    assert!(!read.forget(&telegram));
    assert_eq!(read.get(&id("flatpak"), "org.telegram.desktop"), None);
}

#[test]
fn a_broken_record_is_an_error_that_says_deleting_it_is_safe() {
    let host = FakeHost::new().with_file(applied_path(), "[pacman]\nneovim = 3\n");
    let error = Applied::read(&mut host.clone(), applied_path()).unwrap_err();
    assert_eq!(error.id(), "pkg.applied_invalid");
    assert!(error.message().contains("deleting the file is safe"));
    assert!(error.message().contains("no longer recognised"));
    assert!(error.missing_details().is_empty());
    assert!(host.transcript().is_empty());
}

proptest! {
    #[test]
    fn the_record_reads_back_what_it_wrote(
        records in proptest::collection::vec(
            (prop::sample::select(vec!["pacman", "mise", "box"]), names(), proptest::option::of(version()), settings()),
            0..8,
        )
    ) {
        let mut applied = Applied::empty(applied_path());
        for (backend, name, version, settings) in records {
            let mut package = pkg(backend, &name);
            package.version = version;
            package.settings = settings.into_iter().collect();
            applied.record(&package);
        }
        let mut host = FakeHost::new();
        applied.write(&mut host).unwrap();
        prop_assert_eq!(Applied::read(&mut host, applied_path()).unwrap(), applied);
    }
}
