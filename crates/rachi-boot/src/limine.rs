//! The configuration file of the Limine boot loader, as much of it as the
//! system writes: global options and menu entries that start an EFI program
//! or a Linux kernel.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What Limine waits when the file does not say.
const DEFAULT_TIMEOUT: u32 = 5;
const INDENT: &str = "    ";
const HASH_MARK: char = '#';

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Config {
    /// Seconds the menu waits before it starts the first entry.
    pub timeout: u32,
    /// The loader talks to the serial port too. BIOS only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub serial: bool,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Entry {
    pub name: String,
    pub boot: EntryBoot,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "protocol", rename_all = "kebab-case")]
pub enum EntryBoot {
    Efi {
        path: String,
    },
    Linux {
        kernel: FileRef,
        initramfs: FileRef,
        /// Empty until it is known: such an entry has no command line.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        cmdline: String,
    },
}

/// A file as the loader is told to find it, with the checksum it has to
/// have when one is given: the loader refuses a file with another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileRef {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blake2b: Option<String>,
}

impl FileRef {
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            blake2b: None,
        }
    }

    pub fn with_blake2b(mut self, checksum: impl Into<String>) -> Self {
        self.blake2b = Some(checksum.into());
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// A line that is neither an entry, an option nor a comment.
    NotAnOption { line: usize },
    /// An option the system writes, with a value it never writes.
    BadValue { line: usize, option: String },
    /// An entry that does not say what it needs to start anything.
    MissingOption { entry: String, option: &'static str },
    /// An entry of a kind the system does not write.
    UnknownProtocol { entry: String, protocol: String },
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAnOption { line } => write!(formatter, "line {line} is not an option"),
            Self::BadValue { line, option } => {
                write!(
                    formatter,
                    "line {line}: `{option}` has a value that cannot be read"
                )
            }
            Self::MissingOption { entry, option } => {
                write!(formatter, "the entry `{entry}` has no `{option}`")
            }
            Self::UnknownProtocol { entry, protocol } => {
                write!(
                    formatter,
                    "the entry `{entry}` uses the protocol `{protocol}`"
                )
            }
        }
    }
}

impl std::error::Error for ParseError {}

impl fmt::Display for FileRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.path)?;
        match &self.blake2b {
            Some(checksum) => write!(formatter, "{HASH_MARK}{checksum}"),
            None => Ok(()),
        }
    }
}

fn file_ref(value: &str) -> FileRef {
    match value.rsplit_once(HASH_MARK) {
        Some((path, checksum)) => FileRef::new(path).with_blake2b(checksum),
        None => FileRef::new(value),
    }
}

/// The text of the file. What `parse` reads back is the same configuration.
pub fn render(config: &Config) -> String {
    let mut text = format!("timeout: {}\n", config.timeout);
    if config.serial {
        text.push_str("serial: yes\n");
    }
    for entry in &config.entries {
        text.push_str(&format!("\n/{}\n", entry.name));
        let options: Vec<(&str, String)> = match &entry.boot {
            EntryBoot::Efi { path } => vec![("protocol", "efi".to_owned()), ("path", path.clone())],
            EntryBoot::Linux {
                kernel,
                initramfs,
                cmdline,
            } => vec![
                ("protocol", "linux".to_owned()),
                ("path", kernel.to_string()),
                ("module_path", initramfs.to_string()),
                ("cmdline", cmdline.clone()),
            ],
        };
        for (option, value) in options {
            if !value.is_empty() {
                text.push_str(&format!("{INDENT}{option}: {value}\n"));
            }
        }
    }
    text
}

/// An entry while its options are being read.
#[derive(Default)]
struct Pending {
    name: String,
    depth: usize,
    protocol: Option<String>,
    path: Option<String>,
    module_path: Option<String>,
    cmdline: String,
}

impl Pending {
    fn finish(self) -> Result<Entry, ParseError> {
        let missing = |option: &'static str| ParseError::MissingOption {
            entry: self.name.clone(),
            option,
        };
        let protocol = self.protocol.clone().ok_or_else(|| missing("protocol"))?;
        let path = self.path.clone().ok_or_else(|| missing("path"))?;
        let boot = match protocol.as_str() {
            "efi" => EntryBoot::Efi { path },
            "linux" => EntryBoot::Linux {
                kernel: file_ref(&path),
                initramfs: file_ref(
                    self.module_path
                        .as_deref()
                        .ok_or_else(|| missing("module_path"))?,
                ),
                cmdline: self.cmdline,
            },
            _ => {
                return Err(ParseError::UnknownProtocol {
                    entry: self.name,
                    protocol,
                });
            }
        };
        Ok(Entry {
            name: self.name,
            boot,
        })
    }
}

/// Reads a configuration file. Comments and options the system does not
/// write are skipped, so what comes back is for reading: writing it out
/// again would lose them.
pub fn parse(text: &str) -> Result<Config, ParseError> {
    let mut config = Config {
        timeout: DEFAULT_TIMEOUT,
        serial: false,
        entries: Vec::new(),
    };
    let mut pending: Option<Pending> = None;
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('/') {
            let title = line.trim_start_matches('/');
            let depth = line.len() - title.len();
            // An entry that holds entries starts nothing itself.
            let holder = pending
                .as_ref()
                .is_some_and(|entry| entry.protocol.is_none() && depth > entry.depth);
            if let Some(entry) = pending.take()
                && !holder
            {
                config.entries.push(entry.finish()?);
            }
            pending = Some(Pending {
                name: title.trim_start_matches('+').to_owned(),
                depth,
                ..Pending::default()
            });
            continue;
        }
        let Some((option, value)) = line.split_once(':') else {
            return Err(ParseError::NotAnOption { line: index + 1 });
        };
        let (option, value) = (option.trim().to_ascii_lowercase(), value.trim());
        let bad_value = || ParseError::BadValue {
            line: index + 1,
            option: option.clone(),
        };
        match (&mut pending, option.as_str()) {
            (None, "timeout") => config.timeout = value.parse().map_err(|_| bad_value())?,
            (None, "serial") => {
                config.serial = match value {
                    "yes" => true,
                    "no" => false,
                    _ => return Err(bad_value()),
                }
            }
            (Some(entry), "protocol") => entry.protocol = Some(value.to_ascii_lowercase()),
            (Some(entry), "path" | "kernel_path") => entry.path = Some(value.to_owned()),
            (Some(entry), "module_path") => {
                if entry.module_path.replace(value.to_owned()).is_some() {
                    return Err(bad_value());
                }
            }
            (Some(entry), "cmdline" | "kernel_cmdline") => value.clone_into(&mut entry.cmdline),
            _ => {}
        }
    }
    if let Some(entry) = pending {
        config.entries.push(entry.finish()?);
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BootLayout, BootScheme};

    const COMMAND_LINE: &str = "rd.luks.name=0a1b=rachi-root root=/dev/mapper/rachi-root rootflags=subvol=@ rw resume=UUID=2c3d resume_offset=140544";
    const CHECKSUM: &str = "786a02f742015903c6c6fd852552d272912f4740e15847618a86e217f71f5419d25e1031afee585313896444934eb04b903a685b1448b755d56f701afe9be2ce";

    fn menu(scheme: BootScheme, command_line: &str) -> Config {
        Config {
            timeout: 3,
            serial: false,
            entries: vec![Entry {
                name: "RachiOS".to_owned(),
                boot: BootLayout::of(scheme).entry(command_line),
            }],
        }
    }

    #[test]
    fn the_uefi_configuration_is_the_text_the_installer_has_always_written() {
        assert_eq!(
            render(&menu(BootScheme::Uefi, COMMAND_LINE)),
            "timeout: 3\n\n/RachiOS\n    protocol: efi\n    path: boot():/EFI/Linux/rachios.efi\n"
        );
    }

    #[test]
    fn the_bios_configuration_is_the_one_the_experiment_booted() {
        let config = Config {
            timeout: 1,
            serial: true,
            ..menu(BootScheme::Bios, COMMAND_LINE)
        };
        insta::assert_snapshot!(render(&config), @r"
        timeout: 1
        serial: yes

        /RachiOS
            protocol: linux
            path: boot():/vmlinuz-linux
            module_path: boot():/initramfs-linux.img
            cmdline: rd.luks.name=0a1b=rachi-root root=/dev/mapper/rachi-root rootflags=subvol=@ rw resume=UUID=2c3d resume_offset=140544
        ");
    }

    #[test]
    fn what_is_rendered_reads_back_the_same() {
        let side = BootLayout::of(BootScheme::Bios).side("6b1a2f3b");
        let EntryBoot::Linux {
            kernel, initramfs, ..
        } = side.entry("")
        else {
            panic!("BIOS starts a kernel")
        };
        let configs = [
            menu(BootScheme::Uefi, ""),
            menu(BootScheme::Bios, COMMAND_LINE),
            menu(BootScheme::Bios, ""),
            Config {
                timeout: 0,
                serial: true,
                entries: Vec::new(),
            },
            Config {
                timeout: 5,
                serial: true,
                entries: vec![
                    Entry {
                        name: "RachiOS".to_owned(),
                        boot: EntryBoot::Linux {
                            kernel: kernel.with_blake2b(CHECKSUM),
                            initramfs: initramfs.with_blake2b(CHECKSUM),
                            cmdline: COMMAND_LINE.to_owned(),
                        },
                    },
                    Entry {
                        name: "Another system".to_owned(),
                        boot: EntryBoot::Efi {
                            path: "boot():/EFI/other/loader.efi".to_owned(),
                        },
                    },
                ],
            },
        ];
        for config in configs {
            assert_eq!(parse(&render(&config)), Ok(config));
        }
    }

    #[test]
    fn a_checksum_after_the_pound_sign_belongs_to_the_file() {
        let text = format!(
            "timeout: 1\n/RachiOS\n    protocol: linux\n    path: boot():/vmlinuz-linux.rollback-X#{CHECKSUM}\n    module_path: boot():/initramfs-linux.img.rollback-X#{CHECKSUM}\n    cmdline: rw\n"
        );
        let config = parse(&text).unwrap();
        let EntryBoot::Linux {
            kernel, initramfs, ..
        } = &config.entries[0].boot
        else {
            panic!("a kernel entry")
        };
        assert_eq!(kernel.path, "boot():/vmlinuz-linux.rollback-X");
        assert_eq!(kernel.blake2b.as_deref(), Some(CHECKSUM));
        assert_eq!(initramfs.path, "boot():/initramfs-linux.img.rollback-X");
        assert_eq!(initramfs.blake2b.as_deref(), Some(CHECKSUM));
        assert!(render(&config).contains(&format!("vmlinuz-linux.rollback-X#{CHECKSUM}\n")));
    }

    #[test]
    fn comments_unknown_options_and_keys_in_capitals_are_read_past() {
        let text = "# written by hand\nTIMEOUT: 7\ninterface_branding: mine\n\n/RachiOS\n    comment: the system\n    PROTOCOL: efi\n    # where it is\n    path: boot():/EFI/Linux/rachios.efi\n";
        assert_eq!(
            parse(text),
            Ok(Config {
                timeout: 7,
                serial: false,
                entries: vec![Entry {
                    name: "RachiOS".to_owned(),
                    boot: EntryBoot::Efi {
                        path: "boot():/EFI/Linux/rachios.efi".to_owned()
                    },
                }],
            })
        );
    }

    #[test]
    fn an_entry_that_only_holds_other_entries_is_not_an_entry() {
        let text = "/Snapshots\n    comment: older systems\n//+Yesterday\n    protocol: efi\n    path: boot():/EFI/Linux/yesterday.efi\n/RachiOS\n    protocol: efi\n    path: boot():/EFI/Linux/rachios.efi\n";
        let names: Vec<String> = parse(text)
            .unwrap()
            .entries
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names, ["Yesterday", "RachiOS"]);
    }

    #[test]
    fn a_second_module_is_more_than_the_system_writes() {
        assert_eq!(
            parse(
                "/RachiOS\n    protocol: linux\n    path: boot():/kernel\n    module_path: boot():/first\n    module_path: boot():/second\n"
            ),
            Err(ParseError::BadValue {
                line: 5,
                option: "module_path".to_owned()
            })
        );
    }

    #[test]
    fn a_file_without_a_timeout_waits_as_long_as_the_loader_does() {
        assert_eq!(
            parse(""),
            Ok(Config {
                timeout: 5,
                serial: false,
                entries: Vec::new()
            })
        );
    }

    #[test]
    fn a_file_of_zeroes_or_an_entry_that_starts_nothing_is_refused() {
        assert_eq!(parse("\0\0\0\0"), Err(ParseError::NotAnOption { line: 1 }));
        assert_eq!(
            parse("/RachiOS\n    protocol: linux\n    path: boot():/vmlinuz-linux\n"),
            Err(ParseError::MissingOption {
                entry: "RachiOS".to_owned(),
                option: "module_path"
            })
        );
        assert_eq!(
            parse("/RachiOS\n    path: boot():/vmlinuz-linux\n"),
            Err(ParseError::MissingOption {
                entry: "RachiOS".to_owned(),
                option: "protocol"
            })
        );
        assert_eq!(
            parse("/Other\n    protocol: multiboot2\n    path: boot():/kernel\n"),
            Err(ParseError::UnknownProtocol {
                entry: "Other".to_owned(),
                protocol: "multiboot2".to_owned()
            })
        );
        assert_eq!(
            parse("timeout: soon\n"),
            Err(ParseError::BadValue {
                line: 1,
                option: "timeout".to_owned()
            })
        );
    }
}
