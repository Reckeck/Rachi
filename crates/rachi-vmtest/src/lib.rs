//! Host side of the VM test harness: builds the QEMU command line, drives the
//! machine over QMP and talks to the guest agent.

pub mod agent;
pub mod disk_prompt;
pub mod error;
pub mod keys;
pub mod machine;
pub mod protocol;
pub mod qemu;
pub mod qemu_machine;
pub mod qmp;
pub mod transport;
pub mod virtualbox;
pub mod vm;

pub use agent::{AgentClient, ExecOutput, ExecRequest};
pub use error::{Result, VmError};
pub use machine::{Agent, FirmwareKind, Hypervisor, Machine, MachineSpec, QemuHost, machine};
pub use qemu::{Accel, Boot, Firmware, Graphics, MachineConfig};
pub use qmp::Qmp;
pub use vm::Vm;
