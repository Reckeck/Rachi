use std::collections::BTreeSet;
use std::path::Path;

use crate::config::{InstallConfig, Mode, Scenario, Source};
use crate::issue::Issue;

/// The modules a value of `storage.fs` or `session.wm` may name: the ones
/// this build installs, and the ones that exist but are put off to a later
/// release. Anything else is a typo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Modules {
    pub fs: Vec<String>,
    pub fs_deferred: Vec<String>,
    pub wm: Vec<String>,
    pub wm_deferred: Vec<String>,
}

impl Modules {
    /// What the 1.0 line registers.
    pub fn v1() -> Self {
        let list = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
        Self {
            fs: list(&["btrfs"]),
            fs_deferred: list(&["lvm-thin"]),
            wm: list(&["niri"]),
            wm_deferred: list(&["hyprland"]),
        }
    }
}

const HOSTNAME_MAX: usize = 63;
const USER_NAME_MAX: usize = 32;

fn is_hostname(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= HOSTNAME_MAX
        && !value.starts_with('-')
        && !value.ends_with('-')
        && value
            .chars()
            .all(|symbol| symbol.is_ascii_lowercase() || symbol.is_ascii_digit() || symbol == '-')
}

fn is_user_name(value: &str) -> bool {
    let mut symbols = value.chars();
    let Some(first) = symbols.next() else {
        return false;
    };
    value.len() <= USER_NAME_MAX
        && (first.is_ascii_lowercase() || first == '_')
        && symbols.all(|symbol| {
            symbol.is_ascii_lowercase() || symbol.is_ascii_digit() || symbol == '_' || symbol == '-'
        })
}

/// `ru_RU.UTF-8`: language, territory, and the only encoding installed.
fn is_locale(value: &str) -> bool {
    let Some(name) = value.strip_suffix(".UTF-8") else {
        return false;
    };
    let Some((language, territory)) = name.split_once('_') else {
        return false;
    };
    (2..=3).contains(&language.len())
        && language.chars().all(|symbol| symbol.is_ascii_lowercase())
        && territory.len() == 2
        && territory.chars().all(|symbol| symbol.is_ascii_uppercase())
}

/// `Europe/Moscow` or `UTC`: path-like, with no way out of the zone directory.
fn is_timezone(value: &str) -> bool {
    !value.is_empty()
        && value.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .chars()
                    .all(|symbol| symbol.is_ascii_alphanumeric() || "_+-".contains(symbol))
        })
}

fn is_keymap(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|symbol| symbol.is_ascii_alphanumeric() || "_-".contains(symbol))
}

/// Checks a parsed answer file. An empty result means it can be planned.
/// Nothing is read from the system: whether the disk or the secret files
/// exist is the pre-flight checks' business.
pub fn validate(config: &InstallConfig, modules: &Modules) -> Vec<Issue> {
    let mut issues = Vec::new();

    if config.schema == 0 {
        issues.push(Issue::invalid("schema", "the schema version starts at 1"));
    }
    match config.mode {
        Mode::Live => issues.push(Issue::invalid(
            "mode",
            "`live` installs nothing and has no place in an answer file",
        )),
        Mode::UsbFull | Mode::UsbPersist => {
            issues.push(Issue::deferred(
                "mode",
                "installing to a USB stick is not available in this version",
            ));
        }
        Mode::Disk => {}
    }
    if !is_locale(&config.locale) {
        issues.push(Issue::invalid(
            "locale",
            "expected a UTF-8 locale such as `en_US.UTF-8`",
        ));
    }
    if config.keymap.is_empty() {
        issues.push(Issue::invalid(
            "keymap",
            "at least one keyboard layout is needed",
        ));
    }
    if config.keymap.iter().any(|layout| !is_keymap(layout)) {
        issues.push(Issue::invalid(
            "keymap",
            "a layout name holds letters, digits, `-` and `_` only",
        ));
    }
    if !is_timezone(&config.timezone) {
        issues.push(Issue::invalid(
            "timezone",
            "expected a zone name such as `Europe/Moscow`",
        ));
    }
    if !is_hostname(&config.hostname) {
        issues.push(Issue::invalid(
            "hostname",
            "a host name holds up to 63 lowercase letters, digits and `-`, and does not start or end with `-`",
        ));
    }
    match (config.source, &config.release) {
        (Source::Offline, Some(_)) => {
            issues.push(Issue::invalid(
                "release",
                "a pinned release makes sense only with `source = \"online\"`",
            ));
        }
        (Source::Online, _) => {
            issues.push(Issue::deferred(
                "source",
                "the online source is not available in this version",
            ));
        }
        (Source::Offline, None) => {}
    }

    if !config.disk.target.starts_with('/') {
        issues.push(Issue::invalid(
            "disk.target",
            "expected an absolute device path",
        ));
    }
    if config.disk.scenario != Scenario::Erase {
        issues.push(Issue::deferred(
            "disk.scenario",
            "only `erase` is available in this version",
        ));
    }
    if !Path::new(&config.disk.encryption.password_file).is_absolute() {
        issues.push(Issue::invalid(
            "disk.encryption.password_file",
            "expected an absolute path",
        ));
    }

    if config.users.is_empty() {
        issues.push(Issue::invalid("users", "at least one user is needed"));
    } else if !config.users.iter().any(|user| user.admin) {
        issues.push(Issue::invalid(
            "users",
            "at least one user must be an administrator",
        ));
    }
    let mut seen = BTreeSet::new();
    for user in &config.users {
        if !is_user_name(&user.name) {
            issues.push(Issue::invalid(
                "users.name",
                format!(
                    "`{}` is not a user name: lowercase letters, digits, `_`, `-`, up to 32",
                    user.name
                ),
            ));
        }
        if user.name == "root" {
            issues.push(Issue::invalid(
                "users.name",
                "`root` is not a user to create",
            ));
        }
        if !seen.insert(user.name.as_str()) {
            issues.push(Issue::invalid(
                "users.name",
                format!("`{}` is listed twice", user.name),
            ));
        }
        if !user.password_hash_file.is_absolute() {
            issues.push(Issue::invalid(
                "users.password_hash_file",
                "expected an absolute path",
            ));
        }
    }

    let fs = config.storage.fs.as_str();
    if modules.fs_deferred.iter().any(|id| id == fs) {
        issues.push(Issue::deferred(
            "storage.fs",
            format!("the `{fs}` module is not available in this version"),
        ));
        if config.mode != Mode::Disk {
            issues.push(Issue::invalid(
                "storage.fs",
                format!("`{fs}` exists only for `mode = \"disk\"`"),
            ));
        }
        if config.storage.fs_inner.is_none() {
            issues.push(Issue::invalid(
                "storage.fs_inner",
                format!("`{fs}` needs the inner file system named"),
            ));
        }
    } else if modules.fs.iter().any(|id| id == fs) {
        if config.storage.fs_inner.is_some() {
            issues.push(Issue::invalid(
                "storage.fs_inner",
                format!("`{fs}` has no inner file system"),
            ));
        }
    } else {
        issues.push(Issue::invalid(
            "storage.fs",
            format!("`{fs}` is not a known `fs` module"),
        ));
    }

    if config.session.wm.is_empty() {
        issues.push(Issue::invalid(
            "session.wm",
            "at least one compositor is needed",
        ));
    }
    for wm in &config.session.wm {
        if modules.wm_deferred.contains(wm) {
            issues.push(Issue::deferred(
                "session.wm",
                format!("the `{wm}` module is not available in this version"),
            ));
        } else if !modules.wm.contains(wm) {
            issues.push(Issue::invalid(
                "session.wm",
                format!("`{wm}` is not a known `wm` module"),
            ));
        }
    }

    if config.sizes.user_data_gib == Some(0) {
        issues.push(Issue::invalid(
            "sizes.user_data_gib",
            "leave it out to take the default, zero is not a size",
        ));
    }
    if let Some(default) = &config.browsers.default
        && !config.browsers.install.contains(default)
    {
        issues.push(Issue::invalid(
            "browsers.default",
            format!("`{default}` is not among the browsers to install"),
        ));
    }

    issues
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::issue::IssueKind;

    const MINIMAL: &str = r#"
schema = 1
mode = "disk"
locale = "en_US.UTF-8"
keymap = ["us"]
timezone = "UTC"
hostname = "rachi"

[disk]
target = "/dev/disk/by-id/virtio-target"
scenario = "erase"
[disk.encryption]
password_file = "/run/credentials/install/luks"

[[users]]
name = "user"
password_hash_file = "/run/credentials/install/user"
admin = true
"#;

    fn minimal() -> InstallConfig {
        InstallConfig::from_toml(MINIMAL).unwrap()
    }

    fn fields(config: &InstallConfig) -> Vec<(IssueKind, String)> {
        validate(config, &Modules::v1())
            .into_iter()
            .map(|issue| (issue.kind, issue.field))
            .collect()
    }

    #[test]
    fn minimal_answer_file_is_valid_and_takes_the_defaults() {
        let config = minimal();
        assert_eq!(fields(&config), vec![]);
        assert_eq!(config.storage.fs, "btrfs");
        assert_eq!(config.session.wm, vec!["niri"]);
        assert_eq!(config.source, Source::Offline);
    }

    #[test]
    fn deferred_modules_are_told_apart_from_typos() {
        let mut config = minimal();
        config.session.wm = vec!["hyprland".into(), "sway".into()];
        assert_eq!(
            fields(&config),
            vec![
                (IssueKind::Deferred, "session.wm".into()),
                (IssueKind::Invalid, "session.wm".into())
            ]
        );
    }

    #[test]
    fn lvm_thin_is_deferred_and_needs_its_inner_file_system() {
        let mut config = minimal();
        config.storage.fs = "lvm-thin".into();
        assert_eq!(
            fields(&config),
            vec![
                (IssueKind::Deferred, "storage.fs".into()),
                (IssueKind::Invalid, "storage.fs_inner".into())
            ]
        );
    }

    #[test]
    fn inner_file_system_without_lvm_thin_is_invalid() {
        let mut config = minimal();
        config.storage.fs_inner = Some(crate::FsInner::Ext4);
        assert_eq!(
            fields(&config),
            vec![(IssueKind::Invalid, "storage.fs_inner".into())]
        );
    }

    #[test]
    fn live_mode_and_an_empty_compositor_list_are_invalid() {
        let mut config = minimal();
        config.mode = Mode::Live;
        config.session.wm.clear();
        assert_eq!(
            fields(&config),
            vec![
                (IssueKind::Invalid, "mode".into()),
                (IssueKind::Invalid, "session.wm".into())
            ]
        );
    }

    #[test]
    fn users_need_an_administrator_unique_names_and_no_root() {
        let mut config = minimal();
        config.users[0].admin = false;
        assert_eq!(fields(&config), vec![(IssueKind::Invalid, "users".into())]);

        let mut config = minimal();
        let mut twin = config.users[0].clone();
        twin.admin = false;
        config.users.push(twin);
        config.users.push(crate::User {
            name: "root".into(),
            ..config.users[0].clone()
        });
        config.users.push(crate::User {
            name: "Bad Name".into(),
            ..config.users[0].clone()
        });
        assert_eq!(fields(&config).len(), 3);
    }

    #[test]
    fn free_text_fields_are_checked_for_shape() {
        let mut config = minimal();
        config.locale = "en_US".into();
        config.timezone = "../etc/passwd".into();
        config.hostname = "-bad".into();
        config.keymap = vec!["us;rm".into()];
        config.disk.target = "sda".into();
        let found: Vec<String> = fields(&config)
            .into_iter()
            .map(|(_, field)| field)
            .collect();
        assert_eq!(
            found,
            ["locale", "keymap", "timezone", "hostname", "disk.target"]
        );
    }

    #[test]
    fn scenarios_and_sources_of_later_milestones_are_deferred() {
        let mut config = minimal();
        config.disk.scenario = Scenario::Alongside;
        config.source = Source::Online;
        assert_eq!(
            fields(&config),
            vec![
                (IssueKind::Deferred, "source".into()),
                (IssueKind::Deferred, "disk.scenario".into())
            ]
        );
    }

    #[test]
    fn a_newer_schema_is_refused_before_anything_else() {
        let text = MINIMAL.replace("schema = 1", "schema = 2\nsomething_new = true");
        assert_eq!(
            InstallConfig::from_toml(&text),
            Err(crate::ConfigError::SchemaTooNew { found: 2, known: 1 })
        );
    }

    #[test]
    fn unknown_fields_and_values_do_not_parse() {
        assert!(matches!(
            InstallConfig::from_toml(&MINIMAL.replace("hostname", "hostnam")),
            Err(crate::ConfigError::Syntax(_))
        ));
        assert!(matches!(
            InstallConfig::from_toml(&MINIMAL.replace("\"erase\"", "\"wipe\"")),
            Err(crate::ConfigError::Syntax(_))
        ));
    }

    #[test]
    fn answer_file_round_trips_through_toml() {
        let config = minimal();
        assert_eq!(InstallConfig::from_toml(&config.to_toml()).unwrap(), config);
    }
}
