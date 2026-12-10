use install_model::DiskLayout;
use install_plan::{
    FirmwareAccess, FstabEntry, FstabSource, InstallPlan, Luks, MountSpec, PlannedUser, Step,
};
use install_sys::{LivePaths, LuksParams, Result, Secret, SysError, TargetPaths};
use rachi_boot::{BootLayout, BootScheme};
use rachi_caps::boot;

use crate::job::{Context, Job};

const LOGIN_SHELL: &str = "/bin/bash";
const ADMIN_GROUP: &str = "wheel";
const GREETER_USER: &str = "greeter";
/// What the snapshot tool gives the directory of snapshots it makes itself.
const SNAPSHOTS_MODE: &str = "750";
const MIB: u64 = 1 << 20;
/// How a finished public key file ends.
const PUBLIC_KEY_END: &str = "-----END PUBLIC KEY-----";
const SECURE_BOOT_SKIPPED: &str =
    "Secure Boot is not set up: the firmware holds a platform key, so it is not in Setup Mode";
const NO_SECURE_BOOT: &str = "this machine starts without Secure Boot: its firmware has none";
const SCHEME_NOT_CARRIED_OUT: &str =
    "this version installs systems that start from a unified kernel image only";
const SECURE_BOOT_HINT: &str = "Secure Boot was not set up: the firmware is not in Setup Mode, so it takes no new keys. \
     To set it up, open the firmware setup, find the Secure Boot keys and delete them (\"reset to \
     Setup Mode\", \"clear all Secure Boot keys\" or \"delete the platform key\", depending on the \
     maker), then install again. The system installed now starts without Secure Boot.";

/// Turns a plan into the steps that carry it out, in the plan's order.
pub fn jobs(plan: &InstallPlan) -> Vec<Box<dyn Job>> {
    plan.jobs
        .iter()
        .cloned()
        .map(|step| Box::new(StepJob { step }) as Box<dyn Job>)
        .collect()
}

/// One step of the plan with its parameters.
struct StepJob {
    step: Step,
}

fn failure(step: &Step, message: impl Into<String>) -> SysError {
    SysError::new(format!("step {}", step.id()), message)
}

fn luks_params(luks: &Luks) -> LuksParams {
    LuksParams {
        pbkdf: luks.pbkdf.clone(),
        allow_discards: luks.allow_discards,
    }
}

fn passphrase<'a>(context: &Context<'a>, step: &Step) -> Result<&'a Secret> {
    context
        .secrets
        .disk_passphrase
        .as_ref()
        .ok_or_else(|| failure(step, "the disk passphrase was not given"))
}

/// The partition's device, or `None` while the disk has no such partition.
fn partition_if_any(context: &mut Context<'_>, disk: &str, number: u32) -> Option<String> {
    context.system.partition(disk, number).ok()
}

fn mount_options(spec: &MountSpec) -> String {
    match &spec.subvolume {
        Some(subvolume) => format!("subvol={subvolume},{}", spec.options),
        None => spec.options.clone(),
    }
}

fn file_is(context: &mut Context<'_>, path: &str, content: &str) -> Result<bool> {
    Ok(context
        .system
        .read(path)?
        .is_some_and(|found| found == content.as_bytes()))
}

fn fstab_text(context: &mut Context<'_>, step: &Step) -> Result<String> {
    let Step::Fstab {
        disk,
        boot_partition,
        luks_name,
        entries,
    } = step
    else {
        unreachable!("called for fstab only")
    };
    let mapped = context
        .system
        .luks_opened(luks_name)?
        .ok_or_else(|| failure(step, "the root container is not open"))?;
    let root = context.system.block_info(&mapped)?.uuid;
    let boot_device = context.system.partition(disk, *boot_partition)?;
    let boot = context.system.block_info(&boot_device)?.uuid;
    let mut text = String::from("# Written by the installer.\n");
    for FstabEntry {
        source,
        target,
        kind,
        options,
        pass,
    } in entries
    {
        let uuid = match source {
            FstabSource::Root => &root,
            FstabSource::Boot => &boot,
            FstabSource::File(path) => {
                text.push_str(&format!("{path}\t{target}\t{kind}\t{options}\t0\t{pass}\n"));
                continue;
            }
        };
        let uuid = uuid
            .as_ref()
            .ok_or_else(|| failure(step, format!("no file system identifier for {target}")))?;
        text.push_str(&format!(
            "UUID={uuid}\t{target}\t{kind}\t{options}\t0\t{pass}\n"
        ));
    }
    Ok(text)
}

fn crypttab_text(context: &mut Context<'_>, step: &Step) -> Result<String> {
    let Step::Crypttab {
        disk,
        root_partition,
        luks,
    } = step
    else {
        unreachable!("called for crypttab only")
    };
    let device = context.system.partition(disk, *root_partition)?;
    let uuid = context
        .system
        .block_info(&device)?
        .uuid
        .ok_or_else(|| failure(step, "the root container has no identifier"))?;
    let options = if luks.allow_discards {
        "luks,discard"
    } else {
        "luks"
    };
    Ok(format!(
        "# Written by the installer.\n{}\tUUID={uuid}\tnone\t{options}\n",
        luks.name
    ))
}

/// The command line built into the kernel image. `None` while the swap file
/// it has to name is not there: the line cannot be written yet.
fn command_line_text(context: &mut Context<'_>, step: &Step) -> Result<Option<String>> {
    let Step::Initramfs {
        disk,
        root_partition,
        luks,
        command_line,
        resume_from,
        ..
    } = step
    else {
        unreachable!("called for initramfs only")
    };
    let device = context.system.partition(disk, *root_partition)?;
    let container = context
        .system
        .block_info(&device)?
        .uuid
        .ok_or_else(|| failure(step, "the root container has no identifier"))?;
    let mut line = format!("rd.luks.name={container}={}", luks.name);
    if luks.allow_discards {
        line.push_str(" rd.luks.options=discard");
    }
    line.push(' ');
    line.push_str(command_line);
    if let Some(swapfile) = resume_from {
        let paths = TargetPaths::new(context.target);
        let Some(found) = context.system.swapfile(&paths.at(swapfile))? else {
            return Ok(None);
        };
        let mapped = context
            .system
            .luks_opened(&luks.name)?
            .ok_or_else(|| failure(step, "the root container is not open"))?;
        let holder = context
            .system
            .block_info(&mapped)?
            .uuid
            .ok_or_else(|| failure(step, "the root file system has no identifier"))?;
        line.push_str(&format!(
            " resume=UUID={holder} resume_offset={}",
            found.resume_offset
        ));
    }
    line.push('\n');
    Ok(Some(line))
}

/// The public key is written last, so a whole one means the pair is there.
fn policy_keys_ready(context: &mut Context<'_>) -> Result<bool> {
    let public = TargetPaths::new(context.target).at(TargetPaths::POLICY_PUBLIC_KEY);
    Ok(context
        .system
        .read(&public)?
        .is_some_and(|found| String::from_utf8_lossy(&found).contains(PUBLIC_KEY_END)))
}

fn keyboard_files(paths: &TargetPaths, layouts: &[String]) -> [(String, String); 2] {
    let console = layouts.first().map_or("us", String::as_str);
    [
        (paths.console_keymap(), format!("KEYMAP={console}\n")),
        (
            paths.keyboard_layouts(),
            format!(
                "Section \"InputClass\"\n    Identifier \"system-keyboard\"\n    MatchIsKeyboard \"on\"\n    \
                 Option \"XkbLayout\" \"{}\"\nEndSection\n",
                layouts.join(",")
            ),
        ),
    ]
}

fn greeter_text(session_command: &str, autologin: Option<&str>) -> String {
    let mut text = format!(
        "[terminal]\nvt = 1\n\n[default_session]\ncommand = \"tuigreet --cmd {session_command}\"\nuser = \"{GREETER_USER}\"\n"
    );
    if let Some(user) = autologin {
        text.push_str(&format!(
            "\n[initial_session]\ncommand = \"{session_command}\"\nuser = \"{user}\"\n"
        ));
    }
    text
}

/// How the machine the step is for starts, for the steps that depend on it.
fn scheme_of(step: &Step) -> Option<BootScheme> {
    match step {
        Step::Bootloader { scheme, .. } | Step::Initramfs { scheme, .. } => Some(*scheme),
        _ => None,
    }
}

impl StepJob {
    /// The steps here write what a machine with a unified kernel image
    /// starts from. A plan for another kind of machine is refused before
    /// its first such step changes anything.
    fn carried_out(&self) -> bool {
        scheme_of(&self.step).is_none_or(|scheme| BootLayout::of(scheme).caps().has(boot::UKI))
    }

    /// What a finished step that ran programs in the target leaves behind:
    /// its own parameters, so a changed plan runs it again.
    fn marker(&self) -> String {
        serde_json::to_string(&self.step).expect("a step is plain data")
    }

    fn marker_path(&self, context: &Context<'_>) -> String {
        TargetPaths::new(context.target).step_marker(self.step.id())
    }

    fn marked(&self, context: &mut Context<'_>) -> Result<bool> {
        let path = self.marker_path(context);
        file_is(context, &path, &self.marker())
    }

    fn mark(&self, context: &mut Context<'_>) -> Result<()> {
        let path = self.marker_path(context);
        context.system.write(&path, self.marker().as_bytes(), 0o644)
    }

    /// Signs what the machine boots with its own keys and gives the keys to
    /// the firmware. The firmware gets them last: from then on it refuses
    /// what is not signed, so everything is signed by then.
    fn set_up_secure_boot(&self, context: &mut Context<'_>, boot: &str, image: &str) -> Result<()> {
        let paths = TargetPaths::new(context.target);
        let (target, boot_at) = (context.target, paths.at(boot));
        let enrolled = context.system.keys_enrolled(target)?;
        // Keys the firmware holds are never made again: nothing else it
        // would accept could be signed.
        if !enrolled && !context.system.signing_keys_exist(target)? {
            context.system.create_signing_keys(target)?;
        }

        // The loader and its configuration are one unit: the checksum goes
        // into a loader without a signature, the signature comes after it.
        let loader = TargetPaths::loader_file(boot);
        let loader_done = context.system.loader_config_pinned(&boot_at)?
            && context.system.signed(target, &loader)?;
        if !loader_done {
            if context.system.signed(target, &loader)? {
                context.system.install_uefi(&boot_at)?;
            }
            context.system.pin_loader_config(&boot_at)?;
            context.system.sign(target, &loader)?;
        }
        if !context.system.signed(target, image)? {
            context.system.sign(target, image)?;
        }

        if enrolled {
            return Ok(());
        }
        if !context.system.firmware_keys()?.setup_mode {
            return Err(failure(
                &self.step,
                "the firmware left Setup Mode with keys that are not this installation's; \
                 put it back into Setup Mode in the firmware setup and resume",
            ));
        }
        context.system.enroll_keys(target)
    }

    fn create_users(&self, context: &mut Context<'_>, users: &[PlannedUser]) -> Result<()> {
        let paths = TargetPaths::new(context.target);
        for user in users {
            let hash = context
                .secrets
                .password_hashes
                .get(&user.name)
                .ok_or_else(|| {
                    failure(
                        &self.step,
                        format!("no password hash was given for {}", user.name),
                    )
                })?;
            let known = context.system.read(&paths.passwd())?.unwrap_or_default();
            let exists = String::from_utf8_lossy(&known)
                .lines()
                .any(|line| line.split(':').next() == Some(&user.name));
            if !exists {
                let mut argv = vec!["useradd", "--create-home", "--shell", LOGIN_SHELL];
                if user.admin {
                    argv.extend(["--groups", ADMIN_GROUP]);
                }
                argv.push(&user.name);
                context.system.run_in(context.target, &argv, None)?;
            }
            let line = Secret::new(format!("{}:{}\n", user.name, hash.expose().trim()));
            context
                .system
                .run_in(context.target, &["chpasswd", "--encrypted"], Some(&line))?;
        }
        context.system.write(
            &paths.admin_rule(),
            format!("%{ADMIN_GROUP} ALL=(ALL:ALL) ALL\n").as_bytes(),
            0o440,
        )
    }
}

impl Job for StepJob {
    fn id(&self) -> &'static str {
        self.step.id()
    }

    fn describe(&self) -> String {
        match &self.step {
            Step::Partition { disk, .. } => {
                format!("write a new partition table to {disk}; everything on it is lost")
            }
            Step::Format { .. } => "create the boot file system and the encrypted root".to_owned(),
            Step::Mount { .. } => "open the encrypted root and mount the new system".to_owned(),
            Step::Unpack { packages, .. } => {
                format!("install {} packages from the live medium", packages.len())
            }
            Step::Fstab { .. } => "write the table of file systems".to_owned(),
            Step::Crypttab { .. } => "write the table of encrypted devices".to_owned(),
            Step::Locale {
                locale,
                timezone,
                hostname,
            } => {
                format!(
                    "set the language to {locale}, the time zone to {timezone}, the host name to {hostname}"
                )
            }
            Step::Keyboard { layouts } => {
                format!("set the keyboard layouts: {}", layouts.join(", "))
            }
            Step::Users { users } => {
                let names: Vec<&str> = users.iter().map(|user| user.name.as_str()).collect();
                format!("create the users: {}", names.join(", "))
            }
            Step::Session { .. } => "set up the login screen and the session".to_owned(),
            Step::Services { enable } => format!("enable the services: {}", enable.join(", ")),
            Step::Finish { .. } => "write the install record".to_owned(),
            Step::Bootloader { .. } => "install the boot loader".to_owned(),
            Step::Initramfs { .. } => "build the kernel image the machine boots".to_owned(),
            Step::Snapper { .. } => {
                "set up snapshots and take the first one of the new system".to_owned()
            }
            Step::Hwdrivers { packages, .. } if packages.is_empty() => {
                "no packages needed for this machine's hardware".to_owned()
            }
            Step::Hwdrivers { packages, .. } => {
                format!("install the hardware packages: {}", packages.join(", "))
            }
            Step::Swapfile { bytes, .. } => {
                format!(
                    "make a swap file of {} MiB for hibernation",
                    bytes.div_ceil(MIB)
                )
            }
            Step::Secureboot {
                firmware: FirmwareAccess::SetupMode,
                ..
            } => "create the machine's Secure Boot keys, sign the boot loader and the kernel \
                  image, enrol the keys in the firmware"
                .to_owned(),
            Step::Secureboot {
                firmware: FirmwareAccess::Closed,
                ..
            } => SECURE_BOOT_SKIPPED.to_owned(),
            Step::Secureboot {
                firmware: FirmwareAccess::Absent,
                ..
            } => NO_SECURE_BOOT.to_owned(),
            Step::Persist | Step::Browser => "nothing to do in this version".to_owned(),
        }
    }

    fn check(&self, context: &mut Context<'_>) -> Result<bool> {
        if !self.carried_out() {
            return Ok(false);
        }
        let paths = TargetPaths::new(context.target);
        match &self.step {
            Step::Partition { disk, script } => {
                let Some(found) = context.system.table(disk)? else {
                    return Ok(false);
                };
                let geometry =
                    |text: &str| DiskLayout::from_sfdisk(text, 0).map(|layout| layout.geometry());
                Ok(geometry(&found).is_ok_and(|found| Ok(found) == geometry(script)))
            }
            Step::Format {
                disk,
                boot_partition,
                boot_label,
                root_partition,
                luks,
                ..
            } => {
                let (Some(boot), Some(root)) = (
                    partition_if_any(context, disk, *boot_partition),
                    partition_if_any(context, disk, *root_partition),
                ) else {
                    return Ok(false);
                };
                let boot = context.system.block_info(&boot)?;
                let root = context.system.block_info(&root)?;
                // The container gets its label last, so the label means "all of it is done".
                Ok(boot.kind.as_deref() == Some("vfat")
                    && boot.label.as_deref() == Some(boot_label)
                    && root.kind.as_deref() == Some("crypto_LUKS")
                    && root.label.as_deref() == Some(&luks.label))
            }
            Step::Mount { mounts, boot, .. } => {
                let found = context.system.mounts_under(context.target)?;
                Ok(mounts.iter().chain([boot]).all(|spec| {
                    found
                        .iter()
                        .any(|mount| mount.target == paths.at(&spec.target))
                }))
            }
            Step::Fstab { .. } => {
                let text = fstab_text(context, &self.step)?;
                file_is(context, &paths.fstab(), &text)
            }
            Step::Crypttab { .. } => {
                let text = crypttab_text(context, &self.step)?;
                file_is(context, &paths.crypttab_initramfs(), &text)
            }
            Step::Keyboard { layouts } => {
                for (path, content) in keyboard_files(&paths, layouts) {
                    if !file_is(context, &path, &content)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Step::Session {
                session_command,
                autologin,
            } => file_is(
                context,
                &paths.greeter_config(),
                &greeter_text(session_command, autologin.as_deref()),
            ),
            Step::Finish { record } => file_is(context, &paths.install_record(), record),
            Step::Bootloader {
                scheme,
                boot,
                config,
                ..
            } => {
                let layout = BootLayout::of(*scheme);
                let installed = context.system.uefi_installed(&paths.at(boot))?;
                Ok(installed && file_is(context, &paths.loader_config(&layout), config)?)
            }
            Step::Swapfile { path, bytes } => Ok(context
                .system
                .swapfile(&paths.at(path))?
                .is_some_and(|found| found.bytes == *bytes)),
            // The image is done when it was built from the command line the
            // disk asks for now: a swap file made again starts elsewhere.
            Step::Initramfs { .. } => {
                let Some(line) = command_line_text(context, &self.step)? else {
                    return Ok(false);
                };
                Ok(self.marked(context)?
                    && file_is(context, &paths.kernel_command_line(), &line)?
                    && file_is(
                        context,
                        &paths.image_config(),
                        &TargetPaths::image_config_text(),
                    )?
                    && policy_keys_ready(context)?)
            }
            // Asked of the disk and the firmware, not of a record: an image
            // built again has lost its signature, whatever was done before.
            Step::Secureboot {
                firmware: FirmwareAccess::SetupMode,
                boot,
                image,
            } => {
                let Some(image) = image.uki() else {
                    return Ok(false);
                };
                let loader = TargetPaths::loader_file(boot);
                Ok(context.system.signing_keys_exist(context.target)?
                    && context.system.loader_config_pinned(&paths.at(boot))?
                    && context.system.signed(context.target, &loader)?
                    && context.system.signed(context.target, image)?
                    && context.system.keys_enrolled(context.target)?)
            }
            Step::Secureboot {
                firmware: FirmwareAccess::Closed | FirmwareAccess::Absent,
                ..
            } => Ok(true),
            Step::Snapper { .. } => self.marked(context),
            // A lock nobody holds means a package manager was killed in the
            // target, in this step or in a later one that installs packages:
            // the target is not trusted, so the packages are not there.
            Step::Unpack { .. } => {
                let paths = TargetPaths::new(context.target);
                let interrupted = context.system.read(&paths.package_lock())?.is_some();
                Ok(!interrupted && self.marked(context)?)
            }
            Step::Locale { .. } | Step::Users { .. } | Step::Services { .. } => {
                self.marked(context)
            }
            Step::Hwdrivers { packages, .. } => Ok(packages.is_empty() || self.marked(context)?),
            Step::Persist | Step::Browser => Ok(true),
        }
    }

    fn run(&self, context: &mut Context<'_>) -> Result<()> {
        if !self.carried_out() {
            return Err(failure(&self.step, SCHEME_NOT_CARRIED_OUT));
        }
        let paths = TargetPaths::new(context.target);
        match &self.step {
            Step::Partition { disk, script } => context.system.write_table(disk, script),
            Step::Format {
                disk,
                boot_partition,
                boot_label,
                root_partition,
                luks,
                fs_label,
                subvolumes,
            } => {
                let secret = passphrase(context, &self.step)?;
                let boot = context.system.partition(disk, *boot_partition)?;
                let root = context.system.partition(disk, *root_partition)?;
                // Left open by a run that died half-way: start over from a closed device.
                if context.system.luks_opened(&luks.name)?.is_some() {
                    context.system.luks_close(&luks.name)?;
                }
                context.system.mkfs_fat32(&boot, boot_label)?;
                context
                    .system
                    .luks_format(&root, secret, &luks_params(luks))?;
                let mapped =
                    context
                        .system
                        .luks_open(&root, &luks.name, secret, &luks_params(luks))?;
                context.system.mkfs_btrfs(&mapped, fs_label)?;
                context.system.create_subvolumes(&mapped, subvolumes)?;
                context.system.luks_close(&luks.name)?;
                context.system.luks_set_label(&root, &luks.label)
            }
            Step::Mount {
                disk,
                boot_partition,
                root_partition,
                luks,
                mounts,
                boot,
            } => {
                let mapped = match context.system.luks_opened(&luks.name)? {
                    Some(mapped) => mapped,
                    None => {
                        let secret = passphrase(context, &self.step)?;
                        let root = context.system.partition(disk, *root_partition)?;
                        context
                            .system
                            .luks_open(&root, &luks.name, secret, &luks_params(luks))?
                    }
                };
                let boot_device = context.system.partition(disk, *boot_partition)?;
                let wanted = mounts
                    .iter()
                    .map(|spec| (&mapped, spec))
                    .chain([(&boot_device, boot)]);
                for (device, spec) in wanted {
                    let target = paths.at(&spec.target);
                    let present = context
                        .system
                        .mounts_under(context.target)?
                        .iter()
                        .any(|mount| mount.target == target);
                    if !present {
                        context
                            .system
                            .mount(device, &target, &mount_options(spec))?;
                    }
                }
                Ok(())
            }
            Step::Unpack {
                repository,
                packages,
            } => {
                // A lock nobody holds is what a package manager killed in
                // the middle leaves. Neither its record nor the files are the
                // whole truth then: a record may be half-written, a package
                // recorded before its install script ran, a file cut short.
                // Nothing but the packages is in the target at this step, so
                // nothing of it is kept and the packages go into an empty one.
                if context.system.read(&paths.package_lock())?.is_some() {
                    context.system.discard(context.target)?;
                }
                context
                    .system
                    .install(context.target, repository, packages)?;
                self.mark(context)
            }
            Step::Fstab { .. } => {
                let text = fstab_text(context, &self.step)?;
                context.system.write(&paths.fstab(), text.as_bytes(), 0o644)
            }
            Step::Crypttab { .. } => {
                let text = crypttab_text(context, &self.step)?;
                context
                    .system
                    .write(&paths.crypttab_initramfs(), text.as_bytes(), 0o600)
            }
            Step::Locale {
                locale,
                timezone,
                hostname,
            } => {
                let mut generated = format!("{locale} UTF-8\n");
                if locale != "en_US.UTF-8" {
                    generated.push_str("en_US.UTF-8 UTF-8\n");
                }
                context
                    .system
                    .write(&paths.locale_gen(), generated.as_bytes(), 0o644)?;
                context.system.write(
                    &paths.locale_conf(),
                    format!("LANG={locale}\n").as_bytes(),
                    0o644,
                )?;
                context.system.write(
                    &paths.hostname(),
                    format!("{hostname}\n").as_bytes(),
                    0o644,
                )?;
                context
                    .system
                    .symlink(&TargetPaths::zone_link_target(timezone), &paths.localtime())?;
                context
                    .system
                    .run_in(context.target, &["locale-gen"], None)?;
                self.mark(context)
            }
            Step::Keyboard { layouts } => {
                for (path, content) in keyboard_files(&paths, layouts) {
                    context.system.write(&path, content.as_bytes(), 0o644)?;
                }
                Ok(())
            }
            Step::Users { users } => {
                self.create_users(context, users)?;
                self.mark(context)
            }
            Step::Session {
                session_command,
                autologin,
            } => {
                let text = greeter_text(session_command, autologin.as_deref());
                context
                    .system
                    .write(&paths.greeter_config(), text.as_bytes(), 0o644)
            }
            Step::Services { enable } => {
                let mut argv = vec!["systemctl", "enable"];
                argv.extend(enable.iter().map(String::as_str));
                context.system.run_in(context.target, &argv, None)?;
                self.mark(context)
            }
            Step::Bootloader {
                scheme,
                boot,
                config,
                ..
            } => {
                let layout = BootLayout::of(*scheme);
                context.system.install_uefi(&paths.at(boot))?;
                context
                    .system
                    .write(&paths.loader_config(&layout), config.as_bytes(), 0o644)
            }
            Step::Swapfile { path, bytes } => context.system.make_swapfile(&paths.at(path), *bytes),
            Step::Initramfs { hooks, image, .. } => {
                let line = command_line_text(context, &self.step)?.ok_or_else(|| {
                    failure(&self.step, "the swap file to resume from is not there")
                })?;
                // A pair that is there stays: a disk key may be bound to it.
                if !policy_keys_ready(context)? {
                    context.system.create_policy_keys(
                        context.target,
                        TargetPaths::POLICY_PRIVATE_KEY,
                        TargetPaths::POLICY_PUBLIC_KEY,
                    )?;
                }
                context.system.write(
                    &paths.image_config(),
                    TargetPaths::image_config_text().as_bytes(),
                    0o644,
                )?;
                let hooks = format!("HOOKS=({})\n", hooks.join(" "));
                context
                    .system
                    .write(&paths.initramfs_config(), hooks.as_bytes(), 0o644)?;
                context
                    .system
                    .write(&paths.kernel_command_line(), line.as_bytes(), 0o644)?;
                let preset = TargetPaths::kernel_preset_text(image);
                context
                    .system
                    .write(&paths.kernel_preset(), preset.as_bytes(), 0o644)?;
                // The image's directory is not made by the tool that writes the image.
                if let Some((directory, _)) = image.uki().and_then(|file| file.rsplit_once('/')) {
                    context.system.run_in(
                        context.target,
                        &["install", "--directory", directory],
                        None,
                    )?;
                }
                context
                    .system
                    .run_in(context.target, &["mkinitcpio", "--allpresets"], None)?;
                self.mark(context)
            }
            Step::Finish { record } => {
                // The log goes with the system it describes; the record is
                // written last, being what marks this step as done.
                if let Some(log) = context.system.read(LivePaths::log_file())? {
                    context.system.write(&paths.install_log(), &log, 0o644)?;
                }
                context
                    .system
                    .write(&paths.install_record(), record.as_bytes(), 0o644)
            }
            Step::Snapper {
                config,
                settings,
                snapshots,
                first_snapshot,
            } => {
                context
                    .system
                    .write(&paths.snapshot_config(config), settings.as_bytes(), 0o640)?;
                context.system.write(
                    &paths.snapshot_config_list(),
                    TargetPaths::snapshot_config_list_text(config).as_bytes(),
                    0o644,
                )?;
                context.system.run_in(
                    context.target,
                    &["chmod", SNAPSHOTS_MODE, snapshots],
                    None,
                )?;
                // A run that died after the snapshot and before the marker must not take a second one.
                let record = paths.first_snapshot_record(snapshots);
                if context.system.read(&record)?.is_none() {
                    context.system.run_in(
                        context.target,
                        &[
                            "snapper",
                            "--no-dbus",
                            "-c",
                            config,
                            "create",
                            "--description",
                            first_snapshot,
                        ],
                        None,
                    )?;
                }
                self.mark(context)
            }
            Step::Hwdrivers { packages, .. } if packages.is_empty() => Ok(()),
            Step::Hwdrivers {
                repository,
                packages,
            } => {
                context
                    .system
                    .install(context.target, repository, packages)?;
                self.mark(context)
            }
            Step::Secureboot {
                firmware: FirmwareAccess::SetupMode,
                boot,
                image,
            } => {
                let image = image.uki().ok_or_else(|| {
                    failure(&self.step, "only a unified kernel image can be signed")
                })?;
                self.set_up_secure_boot(context, boot, image)
            }
            Step::Secureboot {
                firmware: FirmwareAccess::Closed | FirmwareAccess::Absent,
                ..
            }
            | Step::Persist
            | Step::Browser => Ok(()),
        }
    }

    fn note(&self) -> Option<String> {
        matches!(
            self.step,
            Step::Secureboot {
                firmware: FirmwareAccess::Closed,
                ..
            }
        )
        .then(|| SECURE_BOOT_HINT.to_owned())
    }

    fn cleanup(&self, context: &mut Context<'_>) -> Result<()> {
        let Step::Mount { luks, .. } = &self.step else {
            return Ok(());
        };
        context.system.unmount_under(context.target)?;
        if context.system.luks_opened(&luks.name)?.is_some() {
            context.system.luks_close(&luks.name)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use install_sys::{Fake, FakeDisk, FirmwareKind};
    use rachi_boot::BootImage;

    use super::*;
    use crate::job::Secrets;

    const DISK: &str = "/dev/disk/by-id/fake";

    #[test]
    fn a_plan_for_a_machine_without_a_unified_image_is_refused_before_it_changes_anything() {
        let layout = BootLayout::of(BootScheme::Bios);
        let plan = InstallPlan {
            jobs: vec![
                Step::Bootloader {
                    scheme: layout.scheme,
                    disk: Some(DISK.to_owned()),
                    boot: layout.mount.to_owned(),
                    config: String::new(),
                },
                Step::Secureboot {
                    firmware: FirmwareAccess::Absent,
                    boot: layout.mount.to_owned(),
                    image: layout.image_in_system(),
                },
            ],
        };
        let mut fake =
            Fake::new(FirmwareKind::Bios, 8 << 30).with_disk(DISK, FakeDisk::new(64 << 30));
        let secrets = Secrets::default();
        let mut context = Context {
            system: &mut fake,
            secrets: &secrets,
            target: "/mnt",
        };
        let steps = jobs(&plan);
        assert_eq!(steps[0].check(&mut context), Ok(false));
        let refused = steps[0].run(&mut context).unwrap_err();
        assert_eq!(refused.operation, "step bootloader");
        assert_eq!(refused.message, SCHEME_NOT_CARRIED_OUT);

        assert_eq!(steps[1].check(&mut context), Ok(true));
        assert_eq!(steps[1].run(&mut context), Ok(()));
        assert_eq!(steps[1].note(), None);
        assert_eq!(steps[1].describe(), NO_SECURE_BOOT);
        assert!(fake.transcript().is_empty());
    }

    #[test]
    fn only_a_unified_image_is_signed() {
        let layout = BootLayout::of(BootScheme::Bios);
        let pair = layout.image_in_system();
        assert!(matches!(pair, BootImage::Pair { .. }));
        let plan = InstallPlan {
            jobs: vec![Step::Secureboot {
                firmware: FirmwareAccess::SetupMode,
                boot: layout.mount.to_owned(),
                image: pair,
            }],
        };
        let mut fake = Fake::new(FirmwareKind::Uefi, 8 << 30);
        let secrets = Secrets::default();
        let mut context = Context {
            system: &mut fake,
            secrets: &secrets,
            target: "/mnt",
        };
        let steps = jobs(&plan);
        assert_eq!(steps[0].check(&mut context), Ok(false));
        assert!(steps[0].run(&mut context).is_err());
        assert!(fake.transcript().is_empty());
    }
}
