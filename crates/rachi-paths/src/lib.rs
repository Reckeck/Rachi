//! Platform paths of RachiOS.
//!
//! This is the only crate where a literal system path may appear. Everything
//! else asks here, so a second host distribution or a test root changes one
//! place. `rachi-dev lint` enforces the rule.

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Overrides the system defaults directory (dev mode and tests).
pub const DEFAULTS_DIR_ENV: &str = "RACHI_DEFAULTS_DIR";

/// System-wide locations, all under one root so tests and the installer can
/// point them at a directory other than `/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemPaths {
    root: PathBuf,
}

impl Default for SystemPaths {
    fn default() -> Self {
        Self::new("/")
    }
}

impl SystemPaths {
    /// `root` is `/` on a running system and the target mount during install.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Machine configuration written by the installer and the administrator.
    pub fn config_dir(&self) -> PathBuf {
        self.root.join("etc/rachi")
    }

    /// How this machine was installed.
    pub fn install_record(&self) -> PathBuf {
        self.config_dir().join("install.toml")
    }

    /// Modules enabled system-wide.
    pub fn modules_config(&self) -> PathBuf {
        self.config_dir().join("modules.toml")
    }

    /// Read-only data shipped by packages.
    pub fn data_dir(&self) -> PathBuf {
        self.root.join("usr/share/rachi")
    }

    /// Shipped defaults of applications, the lowest configuration layer.
    pub fn defaults_dir(&self) -> PathBuf {
        self.data_dir().join("defaults")
    }

    /// Declarations of installed modules, one directory per kind.
    pub fn modules_dir(&self) -> PathBuf {
        self.data_dir().join("modules")
    }

    /// Plugins shipped by packages.
    pub fn plugins_dir(&self) -> PathBuf {
        self.data_dir().join("plugins")
    }

    /// Mutable state of system services.
    pub fn state_dir(&self) -> PathBuf {
        self.root.join("var/lib/rachi")
    }

    /// Volatile state, gone after a reboot.
    pub fn runtime_dir(&self) -> PathBuf {
        self.root.join("run/rachi")
    }

    /// The open transaction; no file means no transaction.
    pub fn tx_state_file(&self) -> PathBuf {
        self.state_dir().join("tx").join("current.json")
    }

    /// What the last rollback of the root did. It lies in the root that was
    /// rolled back to, so it also tells an interrupted rollback from a
    /// finished one.
    pub fn rollback_record(&self) -> PathBuf {
        self.state_dir().join("rollback.json")
    }

    /// Present while the system is booted from a snapshot: changes are refused.
    pub fn snapboot_flag(&self) -> PathBuf {
        self.runtime_dir().join("snapboot")
    }

    /// Present from a rollback of the root until the reboot that completes it.
    pub fn reboot_flag(&self) -> PathBuf {
        self.runtime_dir().join("reboot-pending")
    }

    /// Where the top level of the root file system is mounted while its
    /// subvolumes are rearranged.
    pub fn top_level_mount(&self) -> PathBuf {
        self.runtime_dir().join("top-level")
    }

    /// The boot partition, where the kernel images are.
    pub fn boot_dir(&self) -> PathBuf {
        self.root.join("boot")
    }

    /// Where the snapshots of the root are reachable.
    pub fn snapshots_dir(&self) -> PathBuf {
        self.root.join(".snapshots")
    }

    /// Name and version of the distribution.
    pub fn os_release(&self) -> PathBuf {
        self.root.join("etc/os-release")
    }

    /// The local user database: one line per user, the fields apart by `:`.
    pub fn user_database(&self) -> PathBuf {
        self.root.join("etc/passwd")
    }

    /// Held by the one rachi that is changing the system.
    pub fn lock_file(&self) -> PathBuf {
        self.runtime_dir().join("lock")
    }

    /// The release of the running kernel, as the kernel tells it.
    pub fn kernel_release(&self) -> PathBuf {
        self.root.join("proc/sys/kernel/osrelease")
    }

    /// The kernel's table of processors.
    pub fn cpu_table(&self) -> PathBuf {
        self.root.join("proc/cpuinfo")
    }

    /// The kernel's table of memory.
    pub fn memory_table(&self) -> PathBuf {
        self.root.join("proc/meminfo")
    }

    /// The kernel's table of the swap areas in use.
    pub fn swap_table(&self) -> PathBuf {
        self.root.join("proc/swaps")
    }

    /// What the initramfs builder makes for the kernel of the system, and
    /// where it puts it.
    pub fn kernel_preset(&self) -> PathBuf {
        self.root.join("etc/mkinitcpio.d/linux.preset")
    }

    /// Present when the machine was started through UEFI.
    pub fn efi_interface(&self) -> PathBuf {
        self.root.join("sys/firmware/efi")
    }

    /// The scripts the hooks of the package manager run.
    pub fn hooks_dir(&self) -> PathBuf {
        self.data_dir().join("hooks")
    }

    /// What the privileged package helper keeps for itself: its own copy
    /// of the package databases, refreshed without touching the system's.
    pub fn pkg_state_dir(&self) -> PathBuf {
        self.state_dir().join("pkg")
    }

    /// Where the package manager looks for the hooks the system ships.
    pub fn package_hooks_dir(&self) -> PathBuf {
        self.root.join("usr/share/libalpm/hooks")
    }

    /// The hook that makes the package manager refuse to run while the
    /// system waits for a restart.
    pub fn package_guard_hook(&self) -> PathBuf {
        self.package_hooks_dir().join("00-rachi-guard.hook")
    }

    /// The script that hook runs.
    pub fn package_guard_script(&self) -> PathBuf {
        self.hooks_dir().join("pacman-guard")
    }

    /// The directory of the package database; it holds the lock.
    pub fn package_db_dir(&self) -> PathBuf {
        self.root.join("var/lib/pacman")
    }

    /// Present while the package manager changes its database, and left
    /// behind when it was killed.
    pub fn package_db_lock(&self) -> PathBuf {
        self.package_db_dir().join("db.lck")
    }
}

/// The home directory the text of the local user database
/// ([`SystemPaths::user_database`]) names for `uid`: the sixth field of the
/// first line whose third field is the uid, when it is an absolute path. A
/// user the database does not list (one of systemd-homed, of a directory
/// service, a dynamic user of a service) has no answer here.
pub fn home_in_database(database: &str, uid: u32) -> Option<PathBuf> {
    let wanted = uid.to_string();
    database.lines().find_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        let (listed, home) = (fields.get(2)?, fields.get(5)?);
        let home = Path::new(home);
        (*listed == wanted && home.is_absolute()).then(|| home.to_path_buf())
    })
}

/// Per-user locations, resolved from the XDG variables with the standard
/// fallbacks under the home directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserPaths {
    config_home: PathBuf,
    state_home: PathBuf,
    data_home: PathBuf,
    cache_home: PathBuf,
    runtime_dir: Option<PathBuf>,
    defaults_override: Option<PathBuf>,
}

impl UserPaths {
    /// Reads the process environment. `None` when neither `HOME` nor the XDG
    /// variables say where the user's files live.
    pub fn from_env() -> Option<Self> {
        Self::from_lookup(|name| env::var_os(name))
    }

    /// [`UserPaths::from_env`] with an explicit variable source.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> Option<Self> {
        let absolute = |name: &str| {
            lookup(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let home = absolute("HOME");
        let under_home = |variable: &str, fallback: &str| {
            absolute(variable).or_else(|| home.as_ref().map(|home| home.join(fallback)))
        };
        Some(Self {
            config_home: under_home("XDG_CONFIG_HOME", ".config")?,
            state_home: under_home("XDG_STATE_HOME", ".local/state")?,
            data_home: under_home("XDG_DATA_HOME", ".local/share")?,
            cache_home: under_home("XDG_CACHE_HOME", ".cache")?,
            runtime_dir: absolute("XDG_RUNTIME_DIR"),
            defaults_override: absolute(DEFAULTS_DIR_ENV),
        })
    }

    /// [`UserPaths::from_env`] for a process that may have no `HOME`, as a
    /// system service has none: what the environment says wins, and only
    /// when it does not say enough is `home` asked for the home directory.
    pub fn from_env_or_home(home: impl FnOnce() -> Option<PathBuf>) -> Option<Self> {
        Self::from_lookup_or_home(|name| env::var_os(name), home)
    }

    /// [`UserPaths::from_env_or_home`] with an explicit variable source.
    pub fn from_lookup_or_home(
        lookup: impl Fn(&str) -> Option<OsString>,
        home: impl FnOnce() -> Option<PathBuf>,
    ) -> Option<Self> {
        Self::from_lookup(&lookup).or_else(|| {
            let home = home()?.into_os_string();
            Self::from_lookup(|name| match name {
                "HOME" => Some(home.clone()),
                other => lookup(other),
            })
        })
    }

    /// The user's configuration layer.
    pub fn config_dir(&self) -> PathBuf {
        self.config_home.join("rachi")
    }

    /// One of rachi's own configuration files in the user's layer, by its
    /// name without the extension: `snapshots` is `snapshots.toml`.
    pub fn config_file(&self, name: &str) -> PathBuf {
        self.config_dir().join(format!("{name}.toml"))
    }

    /// The link to the shipped defaults inside the user's configuration.
    pub fn defaults_link(&self) -> PathBuf {
        self.config_dir().join("defaults")
    }

    /// Where the defaults link points: the override when set, else the system
    /// defaults directory.
    pub fn defaults_target(&self, system: &SystemPaths) -> PathBuf {
        self.defaults_override
            .clone()
            .unwrap_or_else(|| system.defaults_dir())
    }

    /// Generated and remembered state that is not configuration.
    pub fn state_dir(&self) -> PathBuf {
        self.state_home.join("rachi")
    }

    /// Data installed by the user (themes, plugins).
    pub fn data_dir(&self) -> PathBuf {
        self.data_home.join("rachi")
    }

    /// What can be made again at any time.
    pub fn cache_dir(&self) -> PathBuf {
        self.cache_home.join("rachi")
    }

    /// The packages the user wants, by source.
    pub fn packages_manifest(&self) -> PathBuf {
        self.config_file("packages")
    }

    /// What was installed from the manifest: tells a package dropped from
    /// the manifest from one that was never rachi's.
    pub fn packages_applied(&self) -> PathBuf {
        self.state_dir().join("packages.applied.toml")
    }

    /// The modules this user enabled; the kinds that need no root.
    pub fn modules_config(&self) -> PathBuf {
        self.config_file("modules")
    }

    /// Where the package daemon builds packages from source. The privileged
    /// helper installs a package file only from here.
    pub fn pkg_build_dir(&self) -> PathBuf {
        self.cache_dir().join("pkg").join("build")
    }

    /// The private package databases the list of updates is read from:
    /// refreshed without root, so the system's own stay as they are.
    pub fn pkg_database_dir(&self) -> PathBuf {
        self.cache_dir().join("pkg/db")
    }

    /// Socket of a user daemon; `None` outside a session.
    pub fn socket(&self, service: &str) -> Option<PathBuf> {
        self.runtime_dir
            .as_ref()
            .map(|runtime| runtime.join("rachi").join(format!("{service}.sock")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup<'a>(variables: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            variables
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn system_paths_follow_the_root() {
        let target = SystemPaths::new("/mnt/target");
        assert_eq!(
            target.install_record(),
            Path::new("/mnt/target/etc/rachi/install.toml")
        );
        assert_eq!(
            SystemPaths::default().defaults_dir(),
            Path::new("/usr/share/rachi/defaults")
        );
    }

    #[test]
    fn transaction_and_rollback_files_follow_the_root() {
        let root = env::temp_dir().join("rachi-paths-test-root");
        let system = SystemPaths::new(&root);
        assert_eq!(
            system.tx_state_file(),
            root.join("var/lib/rachi/tx/current.json")
        );
        assert_eq!(
            system.rollback_record(),
            root.join("var/lib/rachi/rollback.json")
        );
        assert_eq!(system.snapboot_flag(), root.join("run/rachi/snapboot"));
        assert_eq!(system.reboot_flag(), root.join("run/rachi/reboot-pending"));
        assert_eq!(system.top_level_mount(), root.join("run/rachi/top-level"));
        assert_eq!(system.boot_dir(), root.join("boot"));
        assert_eq!(system.snapshots_dir(), root.join(".snapshots"));
        assert_eq!(system.os_release(), root.join("etc/os-release"));
        assert_eq!(system.lock_file(), root.join("run/rachi/lock"));
    }

    #[test]
    fn the_tables_of_the_kernel_follow_the_root() {
        let root = env::temp_dir().join("rachi-paths-test-root");
        let system = SystemPaths::new(&root);
        assert_eq!(
            system.kernel_release(),
            root.join("proc/sys/kernel/osrelease")
        );
        assert_eq!(system.cpu_table(), root.join("proc/cpuinfo"));
        assert_eq!(system.memory_table(), root.join("proc/meminfo"));
        assert_eq!(system.efi_interface(), root.join("sys/firmware/efi"));
        assert_eq!(system.swap_table(), root.join("proc/swaps"));
        assert_eq!(
            system.kernel_preset(),
            root.join("etc/mkinitcpio.d/linux.preset")
        );
    }

    #[test]
    fn the_running_system_has_the_documented_paths() {
        let system = SystemPaths::default();
        assert_eq!(
            system.tx_state_file(),
            Path::new("/var/lib/rachi/tx/current.json")
        );
        assert_eq!(system.snapboot_flag(), Path::new("/run/rachi/snapboot"));
        assert_eq!(system.snapshots_dir(), Path::new("/.snapshots"));
    }

    #[test]
    fn the_files_of_the_packages_follow_the_root() {
        let root = env::temp_dir().join("rachi-paths-test-root");
        let system = SystemPaths::new(&root);
        assert_eq!(system.hooks_dir(), root.join("usr/share/rachi/hooks"));
        assert_eq!(system.pkg_state_dir(), root.join("var/lib/rachi/pkg"));
        assert_eq!(system.package_db_lock(), root.join("var/lib/pacman/db.lck"));
        assert_eq!(system.package_db_dir(), root.join("var/lib/pacman"));
        assert_eq!(
            system.package_guard_hook(),
            root.join("usr/share/libalpm/hooks/00-rachi-guard.hook")
        );
        assert_eq!(
            system.package_guard_script(),
            root.join("usr/share/rachi/hooks/pacman-guard")
        );
        assert_eq!(system.modules_config(), root.join("etc/rachi/modules.toml"));
    }

    #[test]
    fn the_files_of_a_user_s_packages_follow_the_home() {
        let home = env::temp_dir().join("rachi-paths-test-home");
        let user = UserPaths::from_lookup(lookup(&[("HOME", home.to_str().unwrap())])).unwrap();
        assert_eq!(
            user.packages_manifest(),
            home.join(".config/rachi/packages.toml")
        );
        assert_eq!(
            user.packages_applied(),
            home.join(".local/state/rachi/packages.applied.toml")
        );
        assert_eq!(
            user.modules_config(),
            home.join(".config/rachi/modules.toml")
        );
        assert_eq!(user.cache_dir(), home.join(".cache/rachi"));
        assert_eq!(user.pkg_build_dir(), home.join(".cache/rachi/pkg/build"));
    }

    #[test]
    fn the_cache_follows_its_xdg_variable() {
        let user = UserPaths::from_lookup(lookup(&[
            ("HOME", "/home/test"),
            ("XDG_CACHE_HOME", "/fast/cache"),
            ("XDG_STATE_HOME", "/state"),
        ]))
        .unwrap();
        assert_eq!(
            user.pkg_build_dir(),
            Path::new("/fast/cache/rachi/pkg/build")
        );
        assert_eq!(
            user.packages_applied(),
            Path::new("/state/rachi/packages.applied.toml")
        );
    }

    #[test]
    fn a_user_configuration_file_is_named_after_its_subject() {
        let user = UserPaths::from_lookup(lookup(&[("HOME", "/home/test")])).unwrap();
        assert_eq!(
            user.config_file("snapshots"),
            Path::new("/home/test/.config/rachi/snapshots.toml")
        );
    }

    #[test]
    fn user_paths_fall_back_to_home() {
        let user = UserPaths::from_lookup(lookup(&[("HOME", "/home/test")])).unwrap();
        assert_eq!(user.config_dir(), Path::new("/home/test/.config/rachi"));
        assert_eq!(user.state_dir(), Path::new("/home/test/.local/state/rachi"));
        assert_eq!(user.data_dir(), Path::new("/home/test/.local/share/rachi"));
        assert_eq!(user.socket("wmd"), None);
    }

    #[test]
    fn xdg_variables_win_and_relative_ones_are_ignored() {
        let user = UserPaths::from_lookup(lookup(&[
            ("HOME", "/home/test"),
            ("XDG_CONFIG_HOME", "/cfg"),
            ("XDG_STATE_HOME", "relative/state"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ]))
        .unwrap();
        assert_eq!(user.config_dir(), Path::new("/cfg/rachi"));
        assert_eq!(user.state_dir(), Path::new("/home/test/.local/state/rachi"));
        assert_eq!(
            user.socket("wmd").unwrap(),
            Path::new("/run/user/1000/rachi/wmd.sock")
        );
    }

    #[test]
    fn defaults_override_replaces_the_system_directory() {
        let system = SystemPaths::default();
        let plain = UserPaths::from_lookup(lookup(&[("HOME", "/home/test")])).unwrap();
        assert_eq!(plain.defaults_target(&system), system.defaults_dir());
        let dev = UserPaths::from_lookup(lookup(&[
            ("HOME", "/home/test"),
            (DEFAULTS_DIR_ENV, "/work/defaults"),
        ]))
        .unwrap();
        assert_eq!(dev.defaults_target(&system), Path::new("/work/defaults"));
    }

    #[test]
    fn no_home_and_no_xdg_means_no_user_paths() {
        assert_eq!(UserPaths::from_lookup(lookup(&[])), None);
    }

    const DATABASE: &str = "root:x:0:0::/root:/usr/bin/bash\n\
        # a comment\n\
        short:x:7\n\
        relative:x:8:8::home/relative:/usr/bin/bash\n\
        tester:x:1000:1000:A Tester,,,:/home/tester:/usr/bin/bash\n\
        twin:x:1000:1000::/home/twin:/usr/bin/bash\n";

    #[test]
    fn the_user_database_names_the_home_of_a_uid() {
        assert_eq!(home_in_database(DATABASE, 0), Some("/root".into()));
        assert_eq!(
            home_in_database(DATABASE, 1000),
            Some("/home/tester".into())
        );
        assert_eq!(home_in_database(DATABASE, 7), None);
        assert_eq!(home_in_database(DATABASE, 8), None);
        assert_eq!(home_in_database(DATABASE, 4242), None);
        assert_eq!(
            SystemPaths::new("/sysroot").user_database(),
            Path::new("/sysroot/etc/passwd")
        );
    }

    #[test]
    fn without_home_the_user_database_says_where_the_home_is() {
        let from_database = || Some(PathBuf::from("/root"));
        let user = UserPaths::from_lookup_or_home(lookup(&[]), from_database).unwrap();
        assert_eq!(user.config_dir(), Path::new("/root/.config/rachi"));
        assert_eq!(user.state_dir(), Path::new("/root/.local/state/rachi"));

        let only_config = lookup(&[("XDG_CONFIG_HOME", "/cfg")]);
        let user = UserPaths::from_lookup_or_home(only_config, from_database).unwrap();
        assert_eq!(user.config_dir(), Path::new("/cfg/rachi"));
        assert_eq!(user.state_dir(), Path::new("/root/.local/state/rachi"));

        assert_eq!(UserPaths::from_lookup_or_home(lookup(&[]), || None), None);
    }

    #[test]
    fn the_environment_wins_over_the_user_database() {
        let asked = std::cell::Cell::new(false);
        let user = UserPaths::from_lookup_or_home(lookup(&[("HOME", "/home/test")]), || {
            asked.set(true);
            Some(PathBuf::from("/root"))
        });
        assert_eq!(
            user.unwrap().config_dir(),
            Path::new("/home/test/.config/rachi")
        );
        assert!(!asked.get(), "the database is not even read");
    }
}
