# rachi-install

The RachiOS installer without a user interface: it installs from an answer file. The same
engine and steps will sit behind the graphical installer.

It **erases the target disk**. Nothing is written without `--yes`.

## Use

```
rachi-install --answers answers.toml --dry-run    # the plan and every call it would make; writes nothing
sudo rachi-install --answers answers.toml --yes   # install
sudo rachi-install --resume --yes                 # go on after a failure, in the same live session
rachi-install schema answers                      # JSON Schema of the answer file
```

| Flag | Does |
|---|---|
| `--answers <file>` | the answer file (TOML). Passphrases and password hashes are not in it: it names the files that hold them |
| `--dry-run` | runs the steps against a model of this machine and prints what they would do |
| `--yes` | confirms that the disk is erased |
| `--resume` | walks the plan of the interrupted installation again; steps that are done are skipped |
| `--repository <dir>` | package repository to install from, instead of the one on the live medium |
| `--kernel-arg <arg>` | an extra kernel argument of the installed system (repeatable), such as `console=ttyS0` on a test machine |
| `--json` | machine-readable output; errors follow the agent contract of `rachi-agent` |

`packages` lists what an installation may put on the disk: the packages of every machine and
those only some hardware gets (microcode, graphics drivers). The live medium's package repository
is built from that list. `schema <errors|answers|install|state>` prints the schema of the error ids, the answer file,
the output and the state file.

## UEFI and BIOS

The installer installs for the firmware the live medium was started with; `firmware` in the
answer file may name it and is refused when it names the other one. `--dry-run` shows the plan
of this machine's firmware.

| | UEFI | BIOS |
|---|---|---|
| disk | boot partition, root | BIOS boot partition, boot partition, root |
| boot partition | `/efi`, holds the loader and one unified kernel image | `/boot`, holds the loader's last stage, the kernel, the initramfs and the loader's menu with its spare |
| command line | built into the image | in the menu (`/boot/limine/limine.conf`, spare `/boot/limine.conf`) |
| Secure Boot | see below | none; the step is reported as skipped, without a note |
| `/etc/rachi/install.toml` | `firmware` as the answers gave it | `firmware = "bios"` |

On BIOS the kernel package's own script puts the kernel on the boot partition while the
packages are installed, and the `initramfs` step builds the initramfs beside it and writes the
menu last, each file replaced in one step. After the installation, an update of the kernel
through the package manager goes the same way: its hook copies the new kernel to
`/boot/vmlinuz-linux` and builds `/boot/initramfs-linux.img`, both in place under the names
the menu already has, so the menu is not touched. That needs `/boot` mounted, and it is not
safe against a power cut in the middle of the copy; neither was run in a VM yet.

## Secure Boot

| Firmware when the installation starts | What happens |
|---|---|
| Setup Mode | the machine gets its own keys, the boot loader and the kernel image are signed, the keys are enrolled last; Secure Boot is on from the next start |
| a platform key, Secure Boot off | installed without Secure Boot; the step is reported as skipped, and the report ends with a note on how to reach Setup Mode (`notes` in the JSON output) |
| Secure Boot on under keys of others | refused with `install.secure_boot_foreign_keys` before anything is written: the installed system would not be allowed to start |

The disk key is not bound to the TPM by the installer. The private keys stay in files of the
installed system that only root reads; they are in no output, log or state file.

## Resuming

The configuration and the plan are saved before the first step, in the live session's runtime
directory; they are gone after a reboot. What is already done is not recorded anywhere: each
step looks at the machine. `--resume` with an answer file that differs from the saved one is
refused (`install.state_mismatch`). The saved plan says which firmware it was made for; on a
machine started with the other one `--resume` is refused before anything is written
(`install.state_other_firmware`).

Every event of a run is appended to the installer's log as one JSON line. The last step copies
the log into the installed system, to the same path. Ctrl-C (or SIGTERM) stops the installation
at the next step, releases what is mounted and reports `install.cancelled`; `--resume` goes on.

## Check

```
cargo test -p rachi-install
```

The tests run whole installations against the fake machine of `install-sys`. Against real
disks the installer is run only in a VM scenario.
