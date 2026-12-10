use std::path::{Path, PathBuf};

use rachi_agent::{AgentError, ids};
use rachi_boot::{BootImage, BootLayout, limine};
use rachi_host::HostError;
use rachi_snap::btrfs::boot::embedded_command_line;
use rachi_state::{InstalledBoot, installed_boot};

use crate::{CHECK_FAILED, Check, CheckError, Context, Finding, Fix, Severity};

pub const LOADER_CONFIG: &str = "boot.loader_config";
pub const FALLBACK_CONFIG: &str = "boot.fallback_config";
pub const RESUME_OFFSET: &str = "boot.resume_offset";
pub const SIDE_FILES: &str = "boot.side_files";

const CHECK: &str = "boot";
/// How the configuration of the boot loader names the partition it was
/// read from.
const BOOT_VOLUME: &str = "boot():/";
const CHECKSUM_MARK: char = '#';
const CHECKSUM: [&str; 2] = ["b2sum", "--"];
const SWAP_OFFSET: [&str; 4] = ["btrfs", "inspect-internal", "map-swapfile", "-r"];
const SWAP_IN_A_FILE: &str = "file";
const OFFSET_ARGUMENT: &str = "resume_offset=";

/// What the boot loader is told to start, whether that is there, and
/// whether the system would find its way back from hibernation.
///
/// The layout comes from `rachi-state`: a machine RachiOS's installer did
/// not set up is not looked at. Everything is read from the boot partition,
/// which is closed to a normal user: for them the whole check is one
/// refusal, never a finding about what was not seen.
pub struct BootPartition;

/// A reading call on the boot partition; a refusal for want of rights is
/// told as that.
fn closed<Answer>(read: Result<Answer, HostError>) -> Result<Answer, CheckError> {
    read.map_err(|cause| {
        if cause.is_denied() {
            needs_root("reading the boot partition").into()
        } else {
            cause.into()
        }
    })
}

fn needs_root(action: &str) -> AgentError {
    AgentError::new(ids::AUTH_REQUIRED, format!("{action} needs root")).detail("action", action)
}

fn critical(evidence: String) -> Finding {
    Finding {
        id: LOADER_CONFIG,
        severity: Severity::Critical,
        evidence,
        fix: Some(Fix {
            hint: "The machine may not start again. Before a restart, write the configuration of \
                   the boot loader again or put the missing file back, from the installer's \
                   medium if need be"
                .to_owned(),
            command: None,
            auto: false,
        }),
    }
}

fn could_not_look(reason: impl std::fmt::Display) -> Finding {
    Finding {
        id: CHECK_FAILED,
        severity: Severity::Warning,
        evidence: format!("{CHECK}: {reason}"),
        fix: None,
    }
}

/// One file an entry names, when it lies on the boot partition itself.
struct Named {
    below: String,
    checksum: Option<String>,
}

fn named_on_partition(path: &str, checksum: Option<&str>) -> Option<Named> {
    let below = path.strip_prefix(BOOT_VOLUME)?;
    Some(Named {
        below: below.to_owned(),
        checksum: checksum.map(str::to_ascii_lowercase),
    })
}

fn files_of(boot: &limine::EntryBoot) -> Vec<Named> {
    let of = |file: &limine::FileRef| named_on_partition(&file.path, file.blake2b.as_deref());
    match boot {
        limine::EntryBoot::Efi { path } => {
            let named = match path.rsplit_once(CHECKSUM_MARK) {
                Some((path, checksum)) => named_on_partition(path, Some(checksum)),
                None => named_on_partition(path, None),
            };
            named.into_iter().collect()
        }
        limine::EntryBoot::Linux {
            kernel, initramfs, ..
        } => [of(kernel), of(initramfs)].into_iter().flatten().collect(),
    }
}

fn offset_in(command_line: &str) -> Option<&str> {
    command_line
        .split_whitespace()
        .find_map(|argument| argument.strip_prefix(OFFSET_ARGUMENT))
}

struct Looked<'context, 'system> {
    context: &'context mut Context<'system>,
    layout: BootLayout,
    mount: PathBuf,
    findings: Vec<Finding>,
}

impl Looked<'_, '_> {
    fn text(&mut self, path: &Path) -> Result<Option<String>, CheckError> {
        let content = closed(self.context.host.read(path))?;
        Ok(content.map(|content| String::from_utf8_lossy(&content).into_owned()))
    }

    fn checksum_of(&mut self, file: &Path) -> Result<String, CheckError> {
        let file_text = file.to_string_lossy();
        let argv = [CHECKSUM[0], CHECKSUM[1], &file_text];
        let output = closed(self.context.host.query(&argv))?.checked(&argv)?;
        let printed = output.stdout_text();
        let digits = printed.split_whitespace().next().unwrap_or_default();
        Ok(digits.to_ascii_lowercase())
    }

    /// The main configuration, and what is wrong with it and with the
    /// files it names. `None` when it cannot be judged entry by entry.
    fn main_config(
        &mut self,
        path: &Path,
        text: Option<&str>,
    ) -> Result<Option<limine::Config>, CheckError> {
        let Some(text) = text else {
            self.findings.push(critical(format!(
                "{} is not there: the boot loader has no configuration",
                path.display()
            )));
            return Ok(None);
        };
        let config = match limine::parse(text) {
            Ok(config) => config,
            Err(limine::ParseError::UnknownProtocol { .. }) => return Ok(None),
            Err(error) => {
                self.findings.push(critical(format!(
                    "{} cannot be read as a configuration of the boot loader: {error}",
                    path.display()
                )));
                return Ok(None);
            }
        };
        if config.entries.is_empty() {
            self.findings.push(critical(format!(
                "{} has no entry: the boot loader is told to start nothing",
                path.display()
            )));
            return Ok(None);
        }
        for entry in &config.entries {
            for named in files_of(&entry.boot) {
                let file = self.mount.join(&named.below);
                if !closed(self.context.host.exists(&file))? {
                    self.findings.push(critical(format!(
                        "the entry `{}` of {} names {}, which is not there",
                        entry.name,
                        path.display(),
                        file.display()
                    )));
                    continue;
                }
                let Some(expected) = named.checksum else {
                    continue;
                };
                let found = self.checksum_of(&file)?;
                if found != expected {
                    self.findings.push(critical(format!(
                        "the entry `{}` of {} names {} with a checksum that is not the file's: \
                         the boot loader refuses it",
                        entry.name,
                        path.display(),
                        file.display()
                    )));
                }
            }
        }
        Ok(Some(config))
    }

    fn spare_config(&mut self, main: Option<&str>) -> Result<(), CheckError> {
        let Some(spare) = self.layout.fallback_config.clone() else {
            return Ok(());
        };
        let path = self.mount.join(spare);
        let problem = match (self.text(&path)?, main) {
            (None, _) => "is not there",
            (Some(spare), Some(main)) if spare != main => "differs from the main configuration",
            _ => return Ok(()),
        };
        self.findings.push(Finding {
            id: FALLBACK_CONFIG,
            severity: Severity::Warning,
            evidence: format!(
                "{} {problem}: it is what the boot loader reads when the main configuration is lost",
                path.display()
            ),
            fix: Some(Fix {
                hint: "Copy the main configuration of the boot loader over it".to_owned(),
                command: None,
                auto: false,
            }),
        });
        Ok(())
    }

    /// The command lines the kernel is started with next time: the one a
    /// unified image carries, or those of the entries.
    fn command_lines(
        &mut self,
        config: Option<&limine::Config>,
    ) -> Result<Vec<String>, CheckError> {
        if let BootImage::Uki(image) = &self.layout.image {
            let image = closed(self.context.host.read(&self.mount.join(image)))?;
            let carried = image.as_deref().and_then(embedded_command_line);
            return Ok(carried.into_iter().collect());
        }
        let entries = config.map(|config| &config.entries[..]).unwrap_or_default();
        let lines = entries.iter().filter_map(|entry| match &entry.boot {
            limine::EntryBoot::Linux { cmdline, .. } => Some(cmdline.clone()),
            limine::EntryBoot::Efi { .. } => None,
        });
        Ok(lines.collect())
    }

    fn swap_files(&mut self) -> Result<Vec<String>, CheckError> {
        let table = self.context.paths.swap_table();
        let Some(content) = self.context.host.read(&table)? else {
            return Ok(Vec::new());
        };
        let text = String::from_utf8_lossy(&content);
        let files = text.lines().skip(1).filter_map(|line| {
            let mut columns = line.split_whitespace();
            let (name, kind) = (columns.next()?, columns.next()?);
            (kind == SWAP_IN_A_FILE).then(|| name.to_owned())
        });
        Ok(files.collect())
    }

    fn resume_offset(&mut self, config: Option<&limine::Config>) -> Result<(), CheckError> {
        let lines = self.command_lines(config)?;
        let asked: Vec<&str> = lines.iter().filter_map(|line| offset_in(line)).collect();
        if asked.is_empty() {
            return Ok(());
        }
        let files = self.swap_files()?;
        if files.is_empty() {
            return Ok(());
        }
        if self.context.host.effective_uid() != 0 {
            let refusal = needs_root("computing the offset of the swap file");
            self.findings.push(could_not_look(refusal));
            return Ok(());
        }
        let mut offsets = Vec::new();
        for file in &files {
            let mut argv = SWAP_OFFSET.to_vec();
            argv.push(file);
            let answer = self.context.host.query(&argv);
            match answer.and_then(|output| output.checked(&argv)) {
                Ok(output) => offsets.push(output.stdout_text().trim().to_owned()),
                Err(cause) => {
                    self.findings.push(could_not_look(cause));
                    return Ok(());
                }
            }
        }
        for offset in asked {
            if offsets.iter().any(|found| found == offset) {
                continue;
            }
            self.findings.push(Finding {
                id: RESUME_OFFSET,
                severity: Severity::Warning,
                evidence: format!(
                    "the kernel is started with {OFFSET_ARGUMENT}{offset}, and the swap in use \
                     ({}) begins at {}: the system would not come back from hibernation",
                    files.join(", "),
                    offsets.join(", ")
                ),
                fix: Some(Fix {
                    hint: "Put the offset of the swap file into the kernel command line and \
                           build the kernel image again; do not hibernate before"
                        .to_owned(),
                    command: None,
                    auto: false,
                }),
            });
        }
        Ok(())
    }

    /// Files a rollback puts beside a pair, while no rollback is half done.
    /// The side image of a unified image is the snapshot layer's to name.
    fn side_files(&mut self) -> Result<(), CheckError> {
        let BootImage::Pair { .. } = self.layout.image else {
            return Ok(());
        };
        if self.context.fs.unsettled().unwrap_or(true) {
            return Ok(());
        }
        let beside = self.layout.side("");
        let mut prefixes: Vec<String> = beside
            .image
            .files()
            .into_iter()
            .map(str::to_owned)
            .collect();
        prefixes.push(beside.loader_config);
        let mut found = Vec::new();
        for prefix in prefixes {
            let prefix = self.mount.join(prefix);
            let (Some(directory), Some(start)) = (
                prefix.parent(),
                prefix.file_name().and_then(|name| name.to_str()),
            ) else {
                continue;
            };
            let names = closed(self.context.host.list(directory))?.unwrap_or_default();
            found.extend(names.iter().filter_map(|name| {
                let id = name.strip_prefix(start)?;
                let ours = !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit());
                ours.then(|| directory.join(name))
            }));
        }
        found.sort();
        self.findings.extend(found.into_iter().map(|file| Finding {
            id: SIDE_FILES,
            severity: Severity::Info,
            evidence: format!(
                "{} was left by a rollback of the root; no rollback is under way and nothing \
                 starts from it",
                file.display()
            ),
            fix: Some(Fix {
                hint: "It only takes room on the boot partition and can be removed".to_owned(),
                command: None,
                auto: false,
            }),
        }));
        Ok(())
    }
}

impl Check for BootPartition {
    fn id(&self) -> &'static str {
        CHECK
    }

    fn run(&self, context: &mut Context) -> Result<Vec<Finding>, CheckError> {
        let layout = match installed_boot(&mut *context.host, context.paths) {
            InstalledBoot::Known(layout) => layout,
            InstalledBoot::NotOurs => return Ok(Vec::new()),
            InstalledBoot::Unclear(reason) => return Err(CheckError::new(reason)),
        };
        let mount = context.paths.root().join(layout.mount);
        let path = mount.join(&layout.loader_config);
        let mut looked = Looked {
            context,
            layout,
            mount,
            findings: Vec::new(),
        };
        let text = looked.text(&path)?;
        let config = looked.main_config(&path, text.as_deref())?;
        looked.spare_config(text.as_deref())?;
        looked.resume_offset(config.as_ref())?;
        looked.side_files()?;
        Ok(looked.findings)
    }
}
