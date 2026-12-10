use rachi_boot::{BootImage, BootLayout};

/// Where things are in the system being installed. The steps name files
/// through this, so the layout of the distribution stays in the platform
/// crate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetPaths {
    root: String,
}

impl TargetPaths {
    /// `root` is where the target is mounted in the live system.
    pub fn new(root: &str) -> Self {
        Self {
            root: root.trim_end_matches('/').to_owned(),
        }
    }

    /// A path of the installed system as the live system sees it. An empty
    /// `inside` is the root itself.
    pub fn at(&self, inside: &str) -> String {
        match inside.trim_start_matches('/') {
            "" => self.root.clone(),
            relative => format!("{}/{relative}", self.root),
        }
    }

    pub fn fstab(&self) -> String {
        self.at("etc/fstab")
    }

    /// The table of containers the initramfs opens before the root is mounted.
    pub fn crypttab_initramfs(&self) -> String {
        self.at("etc/crypttab.initramfs")
    }

    pub fn hostname(&self) -> String {
        self.at("etc/hostname")
    }

    pub fn locale_gen(&self) -> String {
        self.at("etc/locale.gen")
    }

    pub fn locale_conf(&self) -> String {
        self.at("etc/locale.conf")
    }

    pub fn localtime(&self) -> String {
        self.at("etc/localtime")
    }

    /// What `localtime` links to, as seen from inside the installed system.
    pub fn zone_link_target(timezone: &str) -> String {
        format!("/usr/share/zoneinfo/{timezone}")
    }

    pub fn console_keymap(&self) -> String {
        self.at("etc/vconsole.conf")
    }

    /// The system-wide keyboard layouts, which compositors ask the locale service for.
    pub fn keyboard_layouts(&self) -> String {
        self.at("etc/X11/xorg.conf.d/00-keyboard.conf")
    }

    pub fn passwd(&self) -> String {
        self.at("etc/passwd")
    }

    pub fn admin_rule(&self) -> String {
        self.at("etc/sudoers.d/10-wheel")
    }

    pub fn greeter_config(&self) -> String {
        self.at("etc/greetd/config.toml")
    }

    /// A file of the boot partition, given relative to the partition.
    fn on_boot_partition(&self, layout: &BootLayout, file: &str) -> String {
        self.at(&format!("{}/{file}", layout.mount))
    }

    /// The configuration the boot loader reads.
    pub fn loader_config(&self, layout: &BootLayout) -> String {
        self.on_boot_partition(layout, &layout.loader_config)
    }

    /// The configuration the boot loader reads when the first one is not
    /// there, where the layout keeps one.
    pub fn fallback_loader_config(&self, layout: &BootLayout) -> Option<String> {
        layout
            .fallback_config
            .as_ref()
            .map(|config| self.on_boot_partition(layout, config))
    }

    /// The files the boot loader starts the system from.
    pub fn boot_files(&self, layout: &BootLayout) -> Vec<String> {
        layout
            .image
            .files()
            .into_iter()
            .map(|file| self.on_boot_partition(layout, file))
            .collect()
    }

    pub fn initramfs_config(&self) -> String {
        self.at("etc/mkinitcpio.conf.d/rachios.conf")
    }

    /// The command line built into the unified kernel image.
    pub fn kernel_command_line(&self) -> String {
        self.at("etc/kernel/cmdline")
    }

    pub fn kernel_preset(&self) -> String {
        self.at("etc/mkinitcpio.d/linux.preset")
    }

    /// The preset that builds `image`, given as paths inside the installed
    /// system: a unified kernel image, or the initramfs alone beside the
    /// kernel the package put there. `BootLayout::from_preset` tells the
    /// two apart again.
    pub fn kernel_preset_text(image: &BootImage) -> String {
        match image {
            BootImage::Uki(image) => format!(
                "ALL_kver=\"/boot/vmlinuz-linux\"\nPRESETS=('default')\ndefault_image=\"/boot/initramfs-linux.img\"\ndefault_uki=\"{image}\"\n"
            ),
            BootImage::Pair { kernel, initramfs } => format!(
                "ALL_kver=\"{kernel}\"\nPRESETS=('default')\ndefault_image=\"{initramfs}\"\n"
            ),
        }
    }

    /// The boot loader's program on the boot file system, relative to where
    /// that is mounted: the one place the firmware looks without being told.
    pub const LOADER_FILE: &str = "EFI/BOOT/BOOTX64.EFI";

    /// The stage of the boot loader that BIOS firmware cannot start itself:
    /// a file the earlier stages look for on the boot file system.
    pub const BIOS_LOADER_FILE: &str = "limine-bios.sys";

    /// The boot loader's program as a path inside the installed system.
    pub fn loader_file(boot: &str) -> String {
        format!("/{}/{}", boot.trim_matches('/'), Self::LOADER_FILE)
    }

    /// Where systemd looks for the key pair a kernel image's measurements
    /// are signed with, as paths inside the installed system. The private
    /// key is for root only and never leaves the machine.
    pub const POLICY_PRIVATE_KEY: &str = "/etc/systemd/tpm2-pcr-private-key.pem";
    pub const POLICY_PUBLIC_KEY: &str = "/etc/systemd/tpm2-pcr-public-key.pem";

    /// What the tool that assembles the kernel image is told besides the
    /// preset.
    pub fn image_config(&self) -> String {
        self.at("etc/kernel/uki.conf")
    }

    /// Makes every image carry the signed measurements a disk key can be
    /// bound to, so that a new kernel needs no new binding.
    pub fn image_config_text() -> String {
        format!(
            "[PCRSignature:rachios]\nPCRPrivateKey={}\nPCRPublicKey={}\n",
            Self::POLICY_PRIVATE_KEY,
            Self::POLICY_PUBLIC_KEY
        )
    }

    /// The settings of the snapshot configuration `name`.
    pub fn snapshot_config(&self, name: &str) -> String {
        self.at(&format!("etc/snapper/configs/{name}"))
    }

    /// The list of snapshot configurations the snapshot tool knows.
    pub fn snapshot_config_list(&self) -> String {
        self.at("etc/conf.d/snapper")
    }

    pub fn snapshot_config_list_text(name: &str) -> String {
        format!("SNAPPER_CONFIGS=\"{name}\"\n")
    }

    /// What the snapshot tool writes about the first snapshot it takes into
    /// the subvolume mounted at `snapshots`, a path inside the installed system.
    pub fn first_snapshot_record(&self, snapshots: &str) -> String {
        self.at(&format!("{snapshots}/1/info.xml"))
    }

    /// The keyring the package manager checks signatures with.
    pub fn package_keyring(&self) -> String {
        self.at("etc/pacman.d/gnupg")
    }

    /// Held by a running package manager; a killed one leaves it behind.
    pub fn package_lock(&self) -> String {
        self.at("var/lib/pacman/db.lck")
    }

    /// Where the package installer mounts the kernel's file systems while
    /// it works, outermost first.
    pub fn installer_mounts(&self) -> Vec<String> {
        ["tmp", "run", "dev", "sys", "proc"]
            .into_iter()
            .map(|name| self.at(name))
            .collect()
    }

    /// The installer's log, kept with the system it installed.
    pub fn install_log(&self) -> String {
        self.at("var/log/rachi-install.jsonl")
    }

    pub fn install_record(&self) -> String {
        self.at("etc/rachi/install.toml")
    }

    /// Left by a step that ran programs in the target: its parameters, so a
    /// changed plan runs the step again.
    pub fn step_marker(&self, step: &str) -> String {
        self.at(&format!("var/lib/rachi/install/steps/{step}"))
    }
}

/// Where the installer keeps its own things in the live system.
#[derive(Clone, Copy, Debug)]
pub struct LivePaths;

impl LivePaths {
    /// The configuration and the plan of the installation in progress. Gone
    /// with the live session.
    pub fn state_file() -> &'static str {
        "/run/rachi-install/state.json"
    }

    pub fn log_file() -> &'static str {
        "/var/log/rachi-install.jsonl"
    }

    /// Where the system being installed is mounted.
    pub fn target() -> &'static str {
        "/run/rachi-install/target"
    }

    /// The package repository carried by the live medium.
    pub fn repository() -> &'static str {
        "/usr/share/rachios/repo"
    }
}

#[cfg(test)]
mod tests {
    use rachi_boot::BootScheme;

    use super::*;

    #[test]
    fn the_boot_partition_of_uefi_is_where_it_has_always_been() {
        let paths = TargetPaths::new("/mnt");
        let layout = BootLayout::of(BootScheme::Uefi);
        assert_eq!(paths.loader_config(&layout), "/mnt/efi/limine.conf");
        assert_eq!(paths.fallback_loader_config(&layout), None);
        assert_eq!(
            paths.boot_files(&layout),
            ["/mnt/efi/EFI/Linux/rachios.efi"]
        );
        assert_eq!(
            TargetPaths::kernel_preset_text(&layout.image_in_system()),
            "ALL_kver=\"/boot/vmlinuz-linux\"\nPRESETS=('default')\ndefault_image=\"/boot/initramfs-linux.img\"\ndefault_uki=\"/efi/EFI/Linux/rachios.efi\"\n"
        );
    }

    #[test]
    fn the_boot_partition_of_bios_holds_the_pair_and_two_configurations() {
        let paths = TargetPaths::new("/mnt");
        let layout = BootLayout::of(BootScheme::Bios);
        assert_eq!(paths.loader_config(&layout), "/mnt/boot/limine/limine.conf");
        assert_eq!(
            paths.fallback_loader_config(&layout).as_deref(),
            Some("/mnt/boot/limine.conf")
        );
        assert_eq!(
            paths.boot_files(&layout),
            ["/mnt/boot/vmlinuz-linux", "/mnt/boot/initramfs-linux.img"]
        );
        let preset = TargetPaths::kernel_preset_text(&layout.image_in_system());
        assert_eq!(
            preset,
            "ALL_kver=\"/boot/vmlinuz-linux\"\nPRESETS=('default')\ndefault_image=\"/boot/initramfs-linux.img\"\n"
        );
        assert_eq!(BootLayout::from_preset(&preset), Some(layout));
    }

    #[test]
    fn the_preset_tells_the_layout_it_was_written_for() {
        for scheme in [BootScheme::Uefi, BootScheme::Bios] {
            let layout = BootLayout::of(scheme);
            let preset = TargetPaths::kernel_preset_text(&layout.image_in_system());
            assert_eq!(BootLayout::from_preset(&preset), Some(layout));
        }
    }

    #[test]
    fn the_side_generation_lies_beside_the_first() {
        let paths = TargetPaths::new("/");
        let side = BootLayout::of(BootScheme::Bios).side("6b1a2f3b");
        assert_eq!(
            paths.loader_config(&side),
            "/boot/limine/limine.conf.rollback-6b1a2f3b"
        );
        assert_eq!(paths.fallback_loader_config(&side), None);
    }

    #[test]
    fn paths_are_joined_under_the_mount_point() {
        let paths = TargetPaths::new("/mnt/");
        assert_eq!(paths.at(""), "/mnt");
        assert_eq!(paths.at("/home"), "/mnt/home");
        assert_eq!(paths.fstab(), "/mnt/etc/fstab");
        assert_eq!(
            paths.step_marker("unpack"),
            "/mnt/var/lib/rachi/install/steps/unpack"
        );
        assert_eq!(
            paths.first_snapshot_record("/.snapshots"),
            "/mnt/.snapshots/1/info.xml"
        );
        assert_eq!(
            TargetPaths::zone_link_target("Europe/Moscow"),
            "/usr/share/zoneinfo/Europe/Moscow"
        );
        assert_eq!(TargetPaths::loader_file("efi"), "/efi/EFI/BOOT/BOOTX64.EFI");
    }
}
